//! `archive import`, `archive reconcile`, `archive remove-batch`, `archive
//! remove` and `archive close-month`. This module lists the session records and renders the
//! result. The archive work is in `agent-memory`.

mod batch;
pub(crate) mod deleted;
mod last_turn;
mod reconcile;
mod remove;
pub(crate) mod transition;
mod without_role;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use agent_memory::ArchiveConfig;
use agent_memory::close::close_months;
use agent_memory::transcript_import::{
    Harness, ImportOptions, LastTurn, Owner, Owners, Report, Root, import_roots,
};
use clap::{Args as ClapArgs, Subcommand};
use nils_common::cli_contract::OutputFormat;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    AgentKind, CliContext, CliError, SessionRecord, conversation::archive::host,
    provider_history::agy, provider_prompt::history_root_for_record,
};

pub(crate) const IMPORT: &str = "archive-import";
pub(crate) const RECONCILE: &str = "archive-reconcile";
pub(crate) const REMOVE_BATCH: &str = "archive-remove-batch";
pub(crate) const REMOVE: &str = "archive-remove";
pub(crate) const CLOSE_MONTH: &str = "archive-close-month";

#[derive(Debug, ClapArgs)]
pub struct Args {
    #[command(subcommand)]
    pub command: Command,
}

const CODEX_HELP: &str = "Reads plain and compressed Codex rollouts (.jsonl.zst) in sessions/ and \
    archived_sessions/. Skips and counts each truncated or corrupt stream and each file \
    that exceeds 256 MiB after decompression.";

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Add the prompts and final answers of existing provider transcripts.
    #[command(after_help = CODEX_HELP)]
    Import(Import),
    /// Add the turns and spooled rows that live capture has not stored.
    #[command(after_help = CODEX_HELP)]
    Reconcile(reconcile::Args),
    /// Remove the rows that one import or reconcile run added.
    RemoveBatch(batch::Args),
    /// Remove the rows of sessions or of a speaker, and keep them out.
    Remove(remove::Args),
    /// Compress each month that ended at least seven days ago.
    CloseMonth(CloseMonth),
}

#[derive(Debug, ClapArgs)]
pub struct Import {
    /// First UTC date to import, as YYYY-MM-DD.
    #[arg(long, value_name = "DATE", value_parser = date)]
    pub since: String,
    /// Count what would be written without writing anything.
    #[arg(long)]
    pub dry_run: bool,
    /// Also store a prompt or answer when another role has the same text at
    /// another time.
    #[arg(long)]
    pub include_repeated_text: bool,
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Debug, ClapArgs)]
pub struct CloseMonth {
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

impl Args {
    pub(crate) fn name(&self) -> &'static str {
        match &self.command {
            Command::Import(_) => IMPORT,
            Command::Reconcile(_) => RECONCILE,
            Command::RemoveBatch(_) => REMOVE_BATCH,
            Command::Remove(_) => REMOVE,
            Command::CloseMonth(_) => CLOSE_MONTH,
        }
    }

    pub(crate) fn format(&self) -> OutputFormat {
        match &self.command {
            Command::Import(args) => args.format,
            Command::Reconcile(args) => args.format,
            Command::RemoveBatch(args) => args.format,
            Command::Remove(args) => args.format,
            Command::CloseMonth(args) => args.format,
        }
    }
}

fn date(value: &str) -> Result<String, String> {
    match value.parse::<jiff::civil::Date>() {
        Ok(date) if date.to_string() == value => Ok(date.to_string()),
        _ => Err("expected a calendar date as YYYY-MM-DD".into()),
    }
}

pub(crate) fn run(context: &CliContext, args: Args) -> i32 {
    let (name, format) = (args.name(), args.format());
    let result = match args.command {
        Command::Import(args) => import(context, args),
        Command::Reconcile(args) => reconcile::run(context, args),
        Command::RemoveBatch(args) => batch::run(args),
        Command::Remove(args) => remove::run(context, args),
        Command::CloseMonth(_) => close_month(),
    };
    match result {
        Ok(value) if name == IMPORT => {
            crate::render_single_success(name, format, &value, import_text)
        }
        Ok(value) if name == RECONCILE => {
            crate::render_single_success(name, format, &value, reconcile::text)
        }
        Ok(value) if name == REMOVE_BATCH => {
            crate::render_single_success(name, format, &value, batch::text)
        }
        Ok(value) if name == REMOVE => {
            crate::render_single_success(name, format, &value, remove::text)
        }
        Ok(value) => crate::render_single_success(name, format, &value, close_text),
        Err(error) => crate::render_error(name, format, error),
    }
}

fn close_month() -> Result<Value, CliError> {
    let now = jiff::Timestamp::now().as_second();
    let report = close_months(&ArchiveConfig::from_env(), &host(), now).map_err(|error| {
        CliError::runtime(
            "archive-close-failed",
            format!("a finished month was not closed: {error}"),
            None,
        )
    })?;
    Ok(json!({ "closed": report.closed }))
}

fn import(context: &CliContext, args: Import) -> Result<Value, CliError> {
    let mut failures = Vec::new();
    let mut notes = deleted::notes(context, &mut failures);
    let (owners, roots) = inventory(context, &mut notes, &mut failures);
    let batch = match args.dry_run {
        true => None,
        false => Some(batch::Run::start(context, "import")?),
    };
    let options = ImportOptions {
        batch: batch.as_ref().map(batch::Run::id),
        since: Some(args.since.clone()),
        dry_run: args.dry_run,
        repeated_text: args.include_repeated_text,
        ..options(owners, "import")
    };
    let view = |report: &Report, failed| {
        let mut value = view(report);
        value["batch"] = match &batch {
            Some(batch) => batch.finish(report, failed),
            None => Value::Null,
        };
        value["since"] = args.since.as_str().into();
        value["dry_run"] = args.dry_run.into();
        value
    };
    import_roots(&roots, &options, failures)
        .map(|report| view(&report, false))
        .map_err(|incomplete| {
            let mut details = view(&incomplete.report, true);
            details["failures"] = json!(incomplete.failures);
            CliError::runtime(
                "archive-import-incomplete",
                incomplete.to_string(),
                Some(details),
            )
        })
}

fn options(owners: Owners, capture: &'static str) -> ImportOptions {
    ImportOptions {
        config: ArchiveConfig::from_env(),
        host: host(),
        since: None,
        dry_run: false,
        notice: |text| {
            let notice = crate::notice::parse_notice(text)?;
            Some((
                notice.metadata.id().map(str::to_owned),
                notice.body.to_owned(),
            ))
        },
        owners,
        capture,
        batch: None,
        session: None,
        unchanged: None,
        repeated_text: false,
        held_texts: None,
    }
}

/// What a session record says about the transcripts of its session.
#[derive(Clone, Deserialize, Serialize)]
struct Session {
    #[serde(rename = "session_id")]
    id: String,
    role: String,
    created_at: String,
    agent: String,
    /// The directory that can hold the transcripts.
    root: Option<PathBuf>,
    current: Option<String>,
    earlier: Vec<String>,
}

impl Session {
    /// `None` if the harness has no transcripts that an import can read.
    fn of(context: &CliContext, record: &SessionRecord) -> Option<Self> {
        let (root, current) = match AgentKind::from_name(&record.agent)? {
            AgentKind::Agy => {
                let (id, home) = agy::binding(record)?;
                (Some(agy::conversations_root(home)), Some(id.to_owned()))
            }
            _ => {
                harness(&record.agent)?;
                let bound = record.provider_resume.as_ref();
                let bound = bound.filter(|resume| resume.provider == record.agent);
                let current = bound.map(|resume| resume.session_id.clone());
                (history_root_for_record(record), current)
            }
        };
        Some(Self {
            id: record.id.clone(),
            role: record.role.clone().unwrap_or_default(),
            created_at: record.created_at.clone(),
            agent: record.agent.clone(),
            root,
            current,
            earlier: crate::conversation::earlier_conversations(context, record),
        })
    }

    /// Whether the role of the session is on the configured list.
    fn is_archived(&self) -> bool {
        ArchiveConfig::from_env().archives(&self.role)
    }
}

fn harness(agent: &str) -> Option<Harness> {
    match AgentKind::from_name(agent)? {
        AgentKind::Claude => Some(Harness::Claude),
        AgentKind::Codex => Some(Harness::Codex),
        AgentKind::Agy => Some(Harness::Agy),
        _ => None,
    }
}

/// The owner of each provider conversation and the directories that can hold
/// its transcript, from the session records on this host and the `notes` of
/// deleted sessions.
fn inventory(
    context: &CliContext,
    notes: &mut [deleted::Note],
    failures: &mut Vec<String>,
) -> (Owners, Vec<Root>) {
    let sessions = context.state_dir.join("sessions");
    let mut records = Vec::new();
    for entry in fs::read_dir(&sessions).into_iter().flatten().flatten() {
        if entry.path().join("session.json").is_file()
            && let Some(id) = entry.file_name().to_str()
        {
            match crate::load_session_record(context, id) {
                Ok(record) => records.push(record),
                // Its transcripts count as unowned, so report the cause.
                Err(error) => failures.push(error.into_inner().message),
            }
        }
    }
    let tmux = last_turn::Running::snapshot();
    let mut sessions: Vec<_> = records
        .iter()
        .filter_map(|record| {
            let last_turn = tmux.last_turn(context, record);
            Some((Session::of(context, record)?, last_turn))
        })
        .collect();
    for note in notes {
        let same = |record: &&SessionRecord| {
            record.id == note.session.id && record.created_at == note.session.created_at
        };
        note.recorded = records.iter().any(|record| same(&record));
        // The record says more than the note of a delete that failed.
        if !note.recorded {
            sessions.push((note.session.clone(), LastTurn::Store));
        }
    }
    let created = |session: &Session| session.created_at.parse::<jiff::Timestamp>().ok();
    sessions.sort_by_cached_key(|(session, _)| (created(session), session.id.clone()));

    let mut owners = Owners::default();
    let mut roots = Vec::new();
    let private = context.state_dir.join("local-claude");
    let mut root = |harness, path: Option<PathBuf>| {
        if let Some(root) = path.map(|path| Root { harness, path })
            && !roots.contains(&root)
        {
            roots.push(root);
        }
    };
    for (session, last_turn) in sessions {
        let Some(harness) = harness(&session.agent) else {
            continue;
        };
        // Only the validated directory scan below admits private roots. A
        // stale record or deletion note may now point through a symlink.
        root(
            harness,
            session.root.filter(|path| !path.starts_with(&private)),
        );
        let owner = Owner {
            role: session.role,
            session_id: session.id,
            host: host(),
            // The record states the account of today, not of an earlier turn.
            account: None,
            last_turn,
        };
        if let Some(conversation) = session.current {
            owners.claim(harness, &conversation, &owner);
        }
        let ended = Owner {
            last_turn: LastTurn::Store,
            ..owner
        };
        for conversation in session.earlier {
            owners.claim(harness, &conversation, &ended);
        }
    }
    for ((harness, conversation), claims) in deleted_owners(context, failures) {
        match claims.as_slice() {
            [Some(owner)] => owners.claim(harness, &conversation, owner),
            [None] => {}
            _ => {
                for owner in claims.iter().flatten() {
                    owners.claim(harness, &conversation, owner);
                }
                owners.dispute(harness, &conversation);
            }
        }
    }
    root(Harness::Claude, crate::claude_projects_root());
    root(Harness::Codex, crate::codex_sessions_root());
    let home = std::env::var_os("HOME").map(PathBuf::from);
    root(
        Harness::Agy,
        home.map(|home| agy::conversations_root(&home)),
    );
    roots.extend(
        crate::session_config_dir::local_claude::project_roots(&context.state_dir).map(|path| {
            Root {
                harness: Harness::Claude,
                path,
            }
        }),
    );
    (owners, roots)
}

/// The sessions that history entries name as the last to run a conversation.
/// An entry outlives the record of its deleted session.
fn deleted_owners(
    context: &CliContext,
    failures: &mut Vec<String>,
) -> BTreeMap<(Harness, String), Vec<Option<Owner>>> {
    let mut owners: BTreeMap<_, Vec<Option<Owner>>> = BTreeMap::new();
    let root = crate::provider_history::archive_root(&context.state_dir);
    for entry in fs::read_dir(&root).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(id) = path
            .file_name()
            .and_then(|name| name.to_str()?.strip_suffix(".json"))
        else {
            continue;
        };
        // A hidden file is an unfinished write or the copy it replaces.
        if id.starts_with('.') {
            continue;
        }
        let Some(entry) = crate::provider_history::read_archive(&root, id) else {
            failures.push(format!("{}: unreadable history entry", path.display()));
            continue;
        };
        let Some(harness) = harness(&entry.provider) else {
            continue;
        };
        // An entry from before the session id was recorded names no owner, but
        // it still disputes the claim of another entry.
        let owner = entry.session_id.map(|session_id| Owner {
            role: entry.hierarchy.role().unwrap_or_default().to_owned(),
            session_id,
            host: host(),
            account: None,
            last_turn: LastTurn::Store,
        });
        let key = (harness, entry.provider_session_id);
        owners.entry(key).or_default().push(owner);
    }
    owners
}

fn view(report: &Report) -> Value {
    let owned = report
        .counts
        .iter()
        .map(|((role, harness, month), counts)| {
            json!({"role": role, "harness": harness, "month": month,
            "written": counts.written, "skipped": counts.skipped, "unowned": 0})
        });
    let unowned = report.unowned_rows.iter().map(|((harness, month), rows)| {
        json!({"role": null, "harness": harness, "month": month,
            "written": 0, "skipped": 0, "unowned": rows})
    });
    let claude = report.claude.iter().map(|(versions, counts)| {
        json!({"versions": versions.label(), "transcripts": counts.transcripts,
            "prompts": counts.prompts, "skipped_prompts": counts.skipped})
    });
    json!({
        "written": report.total_written(),
        "skipped": report.total_skipped(),
        "unowned": report.unowned_rows.values().sum::<usize>(),
        "unowned_transcripts": report.unowned,
        "conflicting_transcripts": report.conflicting,
        "without_role": without_role::view(&report.without_role),
        "unattributed": report.unattributed,
        "answers_without_prompt": report.answers_without_prompt,
        "compressed_rollouts": report.compressed_rollout_errors.total(),
        "compressed_rollout_errors": report.compressed_rollout_errors,
        "same_text_same_time": report.same_text_same_time,
        "same_text_other_time": report.same_text_other_time,
        "missing_before_since": report.missing_before_since,
        "removed": report.removed,
        "claude": claude.collect::<Vec<_>>(),
        "counts": owned.chain(unowned).collect::<Vec<_>>(),
    })
}

fn import_text(value: &Value) -> String {
    let written = if value["dry_run"] == true {
        "would write"
    } else {
        "written"
    };
    let line = |label: String, row: &Value| {
        format!(
            "{label}: {written} {}, skipped {}, unowned {}\n",
            row["written"], row["skipped"], row["unowned"]
        )
    };
    let field = |row: &Value, key: &str| row[key].as_str().unwrap_or("(unowned)").to_owned();
    let mut text = String::new();
    for row in value["counts"].as_array().into_iter().flatten() {
        let label = ["role", "harness", "month"].map(|key| field(row, key));
        text.push_str(&line(label.join(" "), row));
    }
    text.push_str(&line("total".into(), value));
    if let Some(batch) = value["batch"].as_str() {
        text.push_str(&format!("batch {batch}\n"));
    }
    text.push_str(&format!(
        "unowned transcripts {} (conflicting owners {}), unattributed rows {}, \
         answers without a prompt {}, compressed rollouts skipped {} \
         (truncated {}, corrupt {}, oversized {})\n",
        value["unowned_transcripts"],
        value["conflicting_transcripts"],
        value["unattributed"],
        value["answers_without_prompt"],
        value["compressed_rollouts"],
        value["compressed_rollout_errors"]["truncated"],
        value["compressed_rollout_errors"]["corrupt"],
        value["compressed_rollout_errors"]["oversized"]
    ));
    text.push_str(&without_role::text(&value["without_role"]));
    text.push_str(&format!(
        "held back because another role has the same text: same time {}, other time {}\n",
        value["same_text_same_time"], value["same_text_other_time"]
    ));
    if value["removed"] != 0 {
        text.push_str(&format!(
            "held back because they were removed: {}\n",
            value["removed"]
        ));
    }
    if value["since"].is_string() {
        text.push_str(&format!(
            "rows before {} that the archive does not have: {}\n",
            value["since"].as_str().unwrap_or_default(),
            value["missing_before_since"]
        ));
    }
    for row in value["claude"].as_array().into_iter().flatten() {
        let reasons = row["skipped_prompts"].as_object().into_iter().flatten();
        let skipped: Vec<_> = reasons
            .filter(|(_, count)| **count != 0)
            .map(|(reason, count)| format!("{reason} {count}"))
            .collect();
        text.push_str(&format!(
            "Claude Code {}: transcripts {}, prompts {}, skipped prompts: {}\n",
            row["versions"].as_str().unwrap_or_default(),
            row["transcripts"],
            row["prompts"],
            if skipped.is_empty() {
                "none".into()
            } else {
                skipped.join(", ")
            }
        ));
    }
    text
}

fn close_text(value: &Value) -> String {
    let closed: Vec<_> = value["closed"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    if closed.is_empty() {
        return "no month to close\n".into();
    }
    closed
        .iter()
        .map(|path| format!("closed {path}\n"))
        .collect()
}
