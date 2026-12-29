//! `archive remove`: the rows of sessions or of a speaker are removed, and no
//! later capture, import or reconcile run stores them again.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

use agent_memory::ArchiveConfig;
use agent_memory::removed::{Selection, Session, remove};
use agent_memory::row::sanitize_role;
use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use super::batch;
use crate::{CliContext, CliError};

#[derive(Debug, clap::Args)]
#[command(group = clap::ArgGroup::new("rows").required(true))]
pub struct Args {
    /// The role that the rows are stored under.
    #[arg(long)]
    pub role: String,
    /// Every row of this session. Its later rows are kept out as well. Can be
    /// repeated.
    #[arg(long = "session", value_name = "ID", group = "rows")]
    pub sessions: Vec<String>,
    /// The messages whose `who` is exactly this, and the answers to them. It does
    /// not match a message without a sender, such as one typed in a terminal.
    #[arg(long, value_name = "WHO", group = "rows")]
    pub speaker: Option<String>,
    /// Remove the rows and keep them out. Without this option they are only
    /// counted.
    #[arg(long)]
    pub execute: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: Args) -> Result<Value, CliError> {
    if sanitize_role(&args.role) != args.role {
        let message = "--role is not the name of a role";
        return Err(CliError::usage("invalid-role", message, None));
    }
    let mut failures = Vec::new();
    let mut related = Vec::new();
    let ids: BTreeSet<_> = args.sessions.into_iter().collect();
    let selection = match args.speaker {
        Some(speaker) => Selection::Speaker(speaker),
        None => {
            ids.iter().try_for_each(|id| crate::validate_id(id))?;
            let (sessions, others) = with_conversations(context, &ids, &mut failures);
            related = others;
            Selection::Sessions(sessions)
        }
    };

    let config = ArchiveConfig::from_env();
    let host = super::host();
    let removed = remove(&config, &host, &args.role, &selection, args.execute);
    let removed = removed.map_err(|error| {
        let message = format!("no row was removed: {error}");
        CliError::runtime("archive-remove-failed", message, None)
    })?;
    let months_done = removed.removal.failures.is_empty();
    failures.extend(removed.removal.failures);
    let (spool_done, spooled) = match removed.spooled {
        Ok(rows) => (true, rows),
        Err(error) => {
            failures.push(format!("the spool: {error}"));
            (false, 0)
        }
    };
    let (other_hosts, unfinished) = files(&config.dir, &host);
    let mut months = json!(removed.removal.months);
    let rows: usize = removed.removal.months.iter().map(|month| month.rows).sum();
    let copy = |copy: &str, covered: bool, note: &str| json!({ "copy": copy, "covered": covered, "note": note });
    let counted = |name: &str, count: usize, note: &str| {
        let mut value = copy(name, false, note);
        value["count"] = count.into();
        value
    };
    let copies = json!([
        copy(
            "months",
            months_done,
            "the open and closed months of this host under the role"
        ),
        copy(
            "spool",
            spool_done,
            "rows of this host that wait for their month"
        ),
        counted(
            "other-roles",
            removed.other_roles,
            "matching rows of this host under other roles; name each role"
        ),
        counted(
            "other-host-names",
            other_hosts,
            "months in this archive that another host name wrote"
        ),
        counted(
            "unfinished-files",
            unfinished,
            "temporary files that a stopped writer left in the archive or the spool"
        ),
        copy(
            "other-hosts",
            false,
            "run the same command on every host that archives the role"
        ),
        copy(
            "central-copy",
            false,
            "replace each listed month there; a collector that only appends keeps the rows"
        ),
        copy("backups", false, "of this host and of the central copy"),
        copy(
            "provider-transcripts",
            false,
            "the files of Claude, Codex and agy"
        ),
        copy(
            "session-state",
            false,
            "records, prompts and mail in the state directory of agent-session"
        ),
    ]);
    let mut value = json!({
        "role": args.role,
        "dry_run": !args.execute,
        "rows": rows,
        "months": months.take(),
        "spooled": spooled,
        "copies": copies,
    });
    match selection {
        Selection::Sessions(_) => {
            value["sessions"] = json!(ids);
            value["related_sessions"] = related.into();
        }
        Selection::Speaker(speaker) => {
            value["speaker"] = speaker.into();
            value["prompts_without_speaker"] = removed.no_speaker.into();
            value["prompts_that_can_return"] = removed.no_turn_id.into();
        }
    }
    if !failures.is_empty() {
        let message = format!(
            "{} records or months failed; the first is {}",
            failures.len(),
            failures[0]
        );
        value["failures"] = json!(failures);
        let code = "archive-remove-incomplete";
        return Err(CliError::runtime(code, message, Some(value)));
    }
    Ok(value)
}

/// The conversations of each session, and the other sessions that ran one of
/// them. Import stores the turns of a conversation under the first session that
/// ran it, so the rows of a removed session can name one of those.
fn with_conversations(
    context: &CliContext,
    ids: &BTreeSet<String>,
    failures: &mut Vec<String>,
) -> (Vec<Session>, Vec<Value>) {
    let mut notes = super::deleted::notes(context, failures);
    let (owners, _) = super::inventory(context, &mut notes, failures);
    let mut related: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    let mut sessions = Vec::new();
    for id in ids {
        let mut session = Session {
            id: id.clone(),
            ..Session::default()
        };
        for (harness, conversation, ran) in owners.conversations_of(id) {
            let conversation = (harness.name().to_owned(), conversation.to_owned());
            session.conversations.insert(conversation);
            for other in ran.iter().filter(|other| !ids.contains(*other)) {
                related.entry(other).or_default().insert(id);
            }
        }
        sessions.push(session);
    }
    let related = related
        .into_iter()
        .map(|(id, shares)| json!({ "session_id": id, "same_conversation_as": shares }))
        .collect();
    (sessions, related)
}

/// The months of other host names, and the files that a stopped writer left.
fn files(archive: &Path, host: &str) -> (usize, usize) {
    let mut spool = archive.as_os_str().to_owned();
    spool.push(".spool");
    let names = |dir: &Path| -> Vec<String> {
        let files = fs::read_dir(dir).into_iter().flatten().flatten();
        files
            .map(|file| file.file_name().to_string_lossy().into_owned())
            .collect()
    };
    let mut all = names(Path::new(&spool));
    for role in names(archive) {
        all.extend(names(&archive.join(role)));
    }
    let own = [format!(".{host}.jsonl"), format!(".{host}.jsonl.zst")];
    let month = |name: &&String| name.ends_with(".jsonl") || name.ends_with(".jsonl.zst");
    let other = all.iter().filter(month);
    let other = other.filter(|name| !own.iter().any(|own| name[7.min(name.len())..] == *own));
    let unfinished = all.iter().filter(|name| name.starts_with(".tmp"));
    (other.count(), unfinished.count())
}

pub(super) fn text(value: &Value) -> String {
    let mut text = batch::month_lines(value);
    text.push_str(&format!(
        "total: {} {}, and {} from the spool\n",
        batch::verb(value),
        value["rows"],
        value["spooled"]
    ));
    let list = |key: &str| value[key].as_array().into_iter().flatten();
    for related in list("related_sessions") {
        text.push_str(&format!(
            "{} ran a conversation of a named session. Its rows are not included.\n",
            related["session_id"].as_str().unwrap_or_default()
        ));
    }
    for (key, meaning) in [
        (
            "prompts_without_speaker",
            "prompts under the role name no speaker and were not matched",
        ),
        (
            "prompts_that_can_return",
            "matched prompts have no turn id, so an import can add them again",
        ),
    ] {
        if value[key].as_u64().is_some_and(|count| count != 0) {
            text.push_str(&format!("{} {meaning}\n", value[key]));
        }
    }
    for copy in list("copies") {
        let covered = if copy["covered"] == true {
            "covered"
        } else {
            "NOT covered"
        };
        let count = copy["count"].as_u64();
        let count = count.map_or(String::new(), |count| format!(" ({count})"));
        text.push_str(&format!(
            "{covered}: {}{count}: {}\n",
            copy["copy"].as_str().unwrap_or_default(),
            copy["note"].as_str().unwrap_or_default()
        ));
    }
    if value["dry_run"] == true {
        text.push_str("Nothing was changed. Use --execute to remove the rows.\n");
    }
    text
}
