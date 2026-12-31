//! `agent-session board` (`session-board-v1`, "CLI").
//!
//! Local mode builds an `agent-session.board-view.v1` object from this
//! machine's state directory: the same records as `GET /board/v1`, the closed
//! rows from the local ledger, and the query filters applied here.
//!
//! Relay mode is a managed session asking the aggregator through the
//! daemon's `GET /sessions/{id}/board/v1` (`relay.rs`); `select_mode` decides
//! between the two, and `data.mode` reports the choice.

use std::cmp::Ordering;
use std::collections::HashMap;

use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use super::relay::{self, Caller};
use crate::cli::BoardArgs;
use crate::{CliContext, CliError};

pub(crate) const VIEW_SCHEMA: &str = "agent-session.board-view.v1";
const COMMAND: &str = "board";
/// Local mode's source retention is the closed-ledger bound.
const LOCAL_RETENTION: &str = "7d";
const MAX_RECORDS: usize = 1024;
const TITLE_WIDTH: usize = 60;
const REPO_WIDTH: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StateFilter {
    Live,
    Stopped,
    Closed,
    All,
}

impl StateFilter {
    fn parse(raw: &str) -> Result<Self, CliError> {
        match raw {
            "live" => Ok(Self::Live),
            "stopped" => Ok(Self::Stopped),
            "closed" => Ok(Self::Closed),
            "all" => Ok(Self::All),
            _ => Err(query_invalid(
                "--state must be live, stopped, closed, or all",
            )),
        }
    }

    fn admits(self, state: &str) -> bool {
        match self {
            Self::Live => state == "live",
            Self::Stopped => state == "stopped",
            Self::Closed => state == "closed",
            Self::All => true,
        }
    }
}

struct Query {
    state: StateFilter,
    since_seconds: Option<i64>,
    repo: Option<String>,
    machine: Option<String>,
    root: Option<String>,
}

impl Query {
    fn includes_review_evidence(&self) -> bool {
        self.state == StateFilter::All
            && self.since_seconds.is_none()
            && self.repo.is_none()
            && self.machine.is_none()
            && self.root.is_none()
    }
}

pub(super) fn query_invalid(message: &str) -> CliError {
    CliError::usage("board-query-invalid", message, None)
}

/// `<n><unit>` with unit `m`, `h`, `d`, `w`, or `mo` (31 days); `n` >= 1.
fn parse_duration_seconds(raw: &str) -> Result<i64, CliError> {
    let invalid = || query_invalid("--since must be <n> with unit m, h, d, w, or mo");
    let digits = raw.bytes().take_while(u8::is_ascii_digit).count();
    let (number, unit) = raw.split_at(digits);
    let unit_seconds = match unit {
        "m" => 60,
        "h" => 60 * 60,
        "d" => 24 * 60 * 60,
        "w" => 7 * 24 * 60 * 60,
        "mo" => 31 * 24 * 60 * 60,
        _ => return Err(invalid()),
    };
    let count: i64 = number.parse().map_err(|_| invalid())?;
    if count < 1 {
        return Err(invalid());
    }
    count.checked_mul(unit_seconds).ok_or_else(invalid)
}

fn parse_query(args: &BoardArgs) -> Result<Query, CliError> {
    Ok(Query {
        state: StateFilter::parse(&args.state)?,
        since_seconds: args
            .since
            .as_deref()
            .map(parse_duration_seconds)
            .transpose()?,
        repo: args.repo.clone(),
        machine: args.machine.clone(),
        root: args.root.clone(),
    })
}

/// Relay mode when a managed session reaches the daemon relay route; local
/// mode without a managed identity or daemon endpoint, or when the daemon
/// answers `board-disabled` or `board-relay-disabled`. Any other relay
/// failure, a claimed identity that does not authenticate included, is
/// returned, never replaced by a local view. The verified caller is returned
/// alongside for marking its own session.
fn select_mode(
    context: &CliContext,
    args: &BoardArgs,
    query: &Query,
) -> Result<(Value, Option<Caller>), CliError> {
    if args.service.is_some() {
        return super::service::fetch(context, args)
            .map(|board| (json!({ "mode": "federated", "board": board }), None));
    }
    let claimed = relay::claimed_session();
    if let Some(session_id) = &claimed
        && relay::endpoint_present(context)
    {
        let caller = relay::authenticate(context, session_id)?;
        let mut filters = vec![("state", args.state.as_str())];
        for (key, value) in [
            ("since", &args.since),
            ("repo", &args.repo),
            ("machine", &args.machine),
            ("root", &args.root),
        ] {
            if let Some(value) = value {
                filters.push((key, value.as_str()));
            }
        }
        if let Some(board) = relay::fetch(context, &caller, &filters)? {
            return Ok((json!({ "mode": "relay", "board": board }), Some(caller)));
        }
        return local_view(context, query, true)
            .map(|board| (json!({ "mode": "local", "board": board }), Some(caller)));
    }
    // No relay to try. The caller is still marked when its identity verifies.
    let caller = claimed.and_then(|session_id| relay::authenticate(context, &session_id).ok());
    local_view(context, query, caller.is_some())
        .map(|board| (json!({ "mode": "local", "board": board }), caller))
}

pub(crate) fn run(context: &CliContext, args: BoardArgs) -> i32 {
    let format = args.format;
    let result = parse_query(&args).and_then(|query| select_mode(context, &args, &query));
    match result {
        Ok((mut data, caller)) => {
            if let Some(summary) = data["board"]["records"]
                .as_array()
                .and_then(|records| crate::auth_incident::recovery::report::summary(records))
            {
                data["board"]["auth_recovery_summary"] = summary;
            }
            match format {
                OutputFormat::Json => {
                    crate::render_single_success(COMMAND, format, &data, |_| String::new())
                }
                OutputFormat::Text => {
                    print!(
                        "{}",
                        render_text(
                            &data,
                            caller.as_ref(),
                            &super::machine_identity(None, context)
                        )
                    );
                    nils_common::cli_contract::exit::SUCCESS
                }
            }
        }
        Err(err) => crate::render_error(COMMAND, format, err),
    }
}

fn timestamp_seconds(value: &Value) -> Option<i64> {
    value
        .as_str()?
        .parse::<jiff::Timestamp>()
        .ok()
        .map(|timestamp| timestamp.as_second())
}

/// The key a record is ordered and windowed by: `updated_at`, or `closed_at`
/// for a closed row.
fn activity_key(record: &Value) -> &Value {
    if record["state"] == "closed" {
        &record["closed_at"]
    } else {
        &record["updated_at"]
    }
}

fn state_rank(record: &Value) -> u8 {
    match record["state"].as_str() {
        Some("live") => 0,
        Some("stopped") => 1,
        _ => 2,
    }
}

fn compare_records(a: &Value, b: &Value) -> Ordering {
    state_rank(a)
        .cmp(&state_rank(b))
        .then_with(|| {
            let (a_key, b_key) = (activity_key(a), activity_key(b));
            match (timestamp_seconds(a_key), timestamp_seconds(b_key)) {
                (Some(a_time), Some(b_time)) => b_time.cmp(&a_time),
                _ => b_key.as_str().cmp(&a_key.as_str()),
            }
        })
        .then_with(|| a["machine"].as_str().cmp(&b["machine"].as_str()))
        .then_with(|| a["session_id"].as_str().cmp(&b["session_id"].as_str()))
}

fn local_view(context: &CliContext, query: &Query, authenticated: bool) -> Result<Value, CliError> {
    let machine = super::machine_identity(None, context);
    let generated = jiff::Timestamp::now();
    let retention_seconds = super::ledger::MAX_AGE_SECONDS;
    let since_capped = query
        .since_seconds
        .is_some_and(|since| since > retention_seconds);
    let window = query
        .since_seconds
        .unwrap_or(retention_seconds)
        .min(retention_seconds);
    let effective_since = generated.as_second() - window;

    // A CLI process cannot see daemon federation, so messaging is never
    // claimed here.
    let snapshot = super::snapshot(context, &crate::resolve_tmux_bin(None), &machine, false)?;
    let closed = super::closed(context, None, &machine)?;
    let open_records = snapshot["records"].as_array().cloned().unwrap_or_default();
    let closed_records = closed["entries"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| entry["record"].clone());

    let mut every_record: Vec<Value> = open_records.into_iter().chain(closed_records).collect();
    let chains = board_ancestors(&every_record);
    annotate_lineage(&mut every_record, &chains, &machine);
    let root_on_board = query.root.as_deref().is_some_and(|root| {
        every_record
            .iter()
            .any(|record| record["session_id"].as_str() == Some(root))
    });
    let in_tree: Vec<bool> = (0..every_record.len())
        .map(|index| {
            query
                .root
                .as_deref()
                .is_none_or(|root| in_tree_of(&every_record, &chains, index, root, root_on_board))
        })
        .collect();
    let mut records: Vec<Value> = every_record
        .into_iter()
        .zip(in_tree)
        .filter_map(|(record, member)| member.then_some(record))
        .filter(|record| {
            query
                .state
                .admits(record["state"].as_str().unwrap_or_default())
        })
        .filter(|record| {
            record["state"] == "live"
                || timestamp_seconds(activity_key(record))
                    .is_none_or(|seconds| seconds >= effective_since)
        })
        .filter(|record| {
            query
                .repo
                .as_deref()
                .is_none_or(|repo| record["repo_name"].as_str() == Some(repo))
        })
        .filter(|record| {
            query
                .machine
                .as_deref()
                .is_none_or(|name| record["machine"].as_str() == Some(name))
        })
        .collect();
    records.sort_by(compare_records);
    let truncated = records.len() > MAX_RECORDS;
    records.truncate(MAX_RECORDS);

    let generated_at = generated.to_string();
    let effective_since = jiff::Timestamp::from_second(effective_since)
        .map(|timestamp| timestamp.to_string())
        .unwrap_or_else(|_| generated_at.clone());
    let mut view = json!({
        "schema_version": VIEW_SCHEMA,
        "record_schema": super::RECORD_SCHEMA,
        "extensions": super::EXTENSIONS,
        "generated_at": generated_at,
        "retention": LOCAL_RETENTION,
        "effective_since": effective_since,
        "since_capped": since_capped,
        "machines": [{
            "machine": machine,
            "available": true,
            "last_seen_at": generated_at,
        }],
        "records": records,
        "truncated": truncated,
    });
    if authenticated && query.includes_review_evidence() {
        view["extensions"] = json!(super::ledger::review_evidence_extensions());
        view["retained_for_review"] = Value::Array(
            closed["retained_for_review"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| entry["record"].clone())
                .collect(),
        );
    }
    Ok(view)
}

/// For each board record, the indexes of its board ancestors, nearest first.
/// Each step follows `lineage.parent` to the record with the same
/// `(session_id, created_at)`, so a session that reuses an id with a new
/// creation time is never an ancestor. A parent that is not on the board, a
/// cycle, or [`MAX_DEPTH`](crate::lineage::MAX_DEPTH) steps end the chain.
fn board_ancestors(records: &[Value]) -> Vec<Vec<usize>> {
    let by_identity: HashMap<(&str, &str), usize> = records
        .iter()
        .enumerate()
        .filter_map(|(index, record)| {
            Some((
                (
                    record["session_id"].as_str()?,
                    record["created_at"].as_str()?,
                ),
                index,
            ))
        })
        .collect();
    let parent = |index: usize| {
        let parent = &records[index]["lineage"]["parent"];
        by_identity
            .get(&(
                parent["session_id"].as_str()?,
                parent["session_created_at"].as_str()?,
            ))
            .copied()
    };
    (0..records.len())
        .map(|index| {
            let mut chain = Vec::new();
            let mut next = parent(index);
            while let Some(ancestor) = next {
                if ancestor == index
                    || chain.contains(&ancestor)
                    || chain.len() >= crate::lineage::MAX_DEPTH as usize
                {
                    break;
                }
                chain.push(ancestor);
                next = parent(ancestor);
            }
            chain
        })
        .collect()
}

/// Whether record `index` belongs to the session tree of the root id `root`:
/// it carries that id, or one of its board ancestors does. When no board
/// record carries the id (the root runs on another machine or left the closed
/// ledger), its creation time is unknown here, so the parent reference that
/// ends the record's chain is matched by id.
fn in_tree_of(
    records: &[Value],
    chains: &[Vec<usize>],
    index: usize,
    root: &str,
    root_on_board: bool,
) -> bool {
    if !root_on_board {
        let top = chains[index].last().copied().unwrap_or(index);
        return records[top]["lineage"]["parent"]["session_id"].as_str() == Some(root);
    }
    std::iter::once(index)
        .chain(chains[index].iter().copied())
        .any(|member| records[member]["session_id"].as_str() == Some(root))
}

fn same_session(reference: &Value, record: &Value) -> bool {
    reference["session_id"] == record["session_id"]
        && reference["session_created_at"] == record["created_at"]
}

/// Aggregator annotations for one machine's records
/// (`session-board-v1`, "Aggregator annotations"): `orphaned` on every record,
/// true for a non-closed record whose parent is closed or no longer on this
/// machine, and `subtree {live, stopped}` on a root record, counting the other
/// non-closed records whose board ancestors include it. A parent on another
/// machine can not be judged from one machine, so it never makes a record
/// orphaned.
fn annotate_lineage(records: &mut [Value], chains: &[Vec<usize>], machine: &str) {
    let orphaned: Vec<bool> = records
        .iter()
        .map(|record| {
            if record["state"] == "closed" {
                return false;
            }
            let parent = &record["lineage"]["parent"];
            if !parent.is_object() {
                return false;
            }
            let held = |closed: bool| {
                records.iter().any(|other| {
                    (other["state"] == "closed") == closed && same_session(parent, other)
                })
            };
            if held(false) {
                false
            } else {
                held(true) || parent["machine"].as_str() == Some(machine)
            }
        })
        .collect();
    let members =
        |root: usize| (0..records.len()).filter(move |&index| chains[index].contains(&root));
    let subtrees: Vec<Option<Value>> = (0..records.len())
        .map(|index| {
            // A root has a null parent. A session started before lineage
            // existed is the root of the children that name it, so it counts
            // as a root when any do.
            let is_root = match records[index]["lineage"].as_object() {
                Some(lineage) => lineage.get("parent").is_none_or(Value::is_null),
                None => members(index).next().is_some(),
            };
            is_root.then(|| {
                let count = |state: &str| {
                    members(index)
                        .filter(|&member| records[member]["state"] == state)
                        .count()
                };
                json!({"live": count("live"), "stopped": count("stopped")})
            })
        })
        .collect();
    for ((record, orphaned), subtree) in records.iter_mut().zip(orphaned).zip(subtrees) {
        if let Some(object) = record.as_object_mut() {
            object.insert("orphaned".to_string(), json!(orphaned));
            if let Some(subtree) = subtree {
                object.insert("subtree".to_string(), subtree);
            }
        }
    }
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        return text.to_string();
    }
    let mut truncated: String = text.chars().take(width.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

/// A single-line, width-bounded field; `-` when absent.
fn field(value: &Value, width: usize) -> String {
    match value.as_str() {
        Some(text) if !text.trim().is_empty() => {
            let single_line: String = text
                .chars()
                .map(|character| {
                    if character.is_control() {
                        ' '
                    } else {
                        character
                    }
                })
                .collect();
            truncate(single_line.trim(), width)
        }
        _ => "-".to_string(),
    }
}

fn age(value: &Value, now: i64) -> String {
    let Some(then) = timestamp_seconds(value) else {
        return "-".to_string();
    };
    let seconds = now.saturating_sub(then).max(0);
    match seconds {
        0..60 => format!("{seconds}s"),
        60..3_600 => format!("{}m", seconds / 60),
        3_600..86_400 => format!("{}h", seconds / 3_600),
        _ => format!("{}d", seconds / 86_400),
    }
}

/// Whether a record is the caller's own session: same id and incarnation.
fn is_caller(record: &Value, caller: Option<&Caller>) -> bool {
    caller.is_some_and(|caller| {
        record["session_id"].as_str() == Some(caller.session_id.as_str())
            && record["session_incarnation"].as_str() == Some(caller.incarnation.as_str())
    })
}

/// The longest identifier a send target prints; a longer one is omitted.
const MAX_IDENTIFIER_BYTES: usize = 256;

/// An identifier printed exactly as a command argument: a non-empty, bounded
/// string with no whitespace or control characters, or `None`.
fn exact_identifier(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    (!text.is_empty()
        && text.len() <= MAX_IDENTIFIER_BYTES
        && !text
            .chars()
            .any(|character| character.is_control() || character.is_whitespace()))
    .then_some(text)
}

/// The `message send` target of a peer that can currently receive a remote
/// message. It names the exact identifiers, never the truncated columns, and
/// is omitted when any of them cannot be printed exactly.
/// A session on the viewer's own machine is sent to through the local
/// mailbox, so its target omits `--to-machine`.
fn send_target(record: &Value, local_machine: &str) -> Option<String> {
    if record["messaging_supported"] != true {
        return None;
    }
    let machine = exact_identifier(&record["machine"])?;
    let route = if machine == local_machine {
        String::new()
    } else {
        format!("--to-machine {machine} ")
    };
    Some(format!(
        "  send: {route}--to {} (incarnation {})",
        exact_identifier(&record["session_id"])?,
        exact_identifier(&record["session_incarnation"])?,
    ))
}

fn phase_label(turn: &Value) -> String {
    if turn["phase"].as_str() == Some("working")
        && turn["diagnostic"]["reason"].as_str() == Some("codex_progress_quiet")
        && let Some(since) = turn["diagnostic"]["quiet_since"]
            .as_str()
            .filter(|raw| raw.parse::<jiff::Timestamp>().is_ok())
    {
        return field(&Value::String(format!("quiet(since {since})")), TITLE_WIDTH);
    }
    field(&turn["phase"], REPO_WIDTH)
}

/// Mode, then one line per unavailable machine, then one line per record.
/// The caller's own session is marked, and a peer that can currently receive
/// a remote message carries its `message send` target. `summary` is never
/// printed.
fn render_text(data: &Value, caller: Option<&Caller>, local_machine: &str) -> String {
    let board = &data["board"];
    let now = timestamp_seconds(&board["generated_at"])
        .unwrap_or_else(|| jiff::Timestamp::now().as_second());
    // The caller's own row names the daemon's machine, which a CLI cannot
    // otherwise see (`serve --machine`); fall back to the CLI's own label.
    let local_machine = board["records"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|record| is_caller(record, caller))
        .and_then(|record| record["machine"].as_str())
        .unwrap_or(local_machine);
    let mut out = format!("mode: {}\n", data["mode"].as_str().unwrap_or("local"));
    for machine in board["machines"].as_array().into_iter().flatten() {
        if machine["available"] == false {
            out.push_str(&format!(
                "unavailable  {}  last seen {}\n",
                field(&machine["machine"], REPO_WIDTH),
                field(&machine["last_seen_at"], TITLE_WIDTH),
            ));
        }
    }
    for summary in board["auth_recovery_summary"]
        .as_array()
        .into_iter()
        .flatten()
    {
        out.push_str(&format!(
            "auth recovery {} {} generation {}: re-verified {}, restarted {}, deferred {}, still failing {}\n",
            field(&summary["machine"], REPO_WIDTH),
            field(&summary["account"], REPO_WIDTH),
            field(&summary["generation"], REPO_WIDTH),
            summary["re_verified"],
            summary["restarted"], summary["deferred_until_idle"], summary["still_failing"],
        ));
    }
    for record in board["records"].as_array().into_iter().flatten() {
        let turn = &record["turn_state"];
        let progress = match &turn["current_turn"]["last_progress_at"] {
            Value::String(_) => &turn["current_turn"]["last_progress_at"],
            _ => &turn["phase_changed_at"],
        };
        out.push_str(&format!(
            "{}  {}  {}  {}  {}  {}  {}",
            field(&record["state"], REPO_WIDTH),
            field(&record["machine"], REPO_WIDTH),
            field(&record["session_id"], TITLE_WIDTH),
            field(&record["repo_name"], REPO_WIDTH),
            phase_label(turn),
            age(progress, now),
            field(&record["title"], TITLE_WIDTH),
        ));
        if let Some(state) = record["boot_recovery"]["state"].as_str() {
            out.push_str(&format!(
                "  recovery={}",
                field(&Value::String(state.to_owned()), REPO_WIDTH)
            ));
            if let Some(reason) = record["boot_recovery"]["reason"]
                .as_str()
                .or_else(|| record["boot_recovery"]["error"]["code"].as_str())
            {
                out.push_str(&format!(
                    "({})",
                    field(&Value::String(reason.to_owned()), TITLE_WIDTH)
                ));
            }
        }
        match (
            record["native_notice"]["state"].as_str(),
            record["native_notice"]["reason"].as_str(),
        ) {
            (
                Some("not-attached"),
                Some(
                    reason @ ("host-rule-disabled"
                    | "provider-version-unsupported"
                    | "provider-version-unreadable"),
                ),
            ) => {
                out.push_str(&format!("  native_notice: not-attached ({reason})"));
            }
            (
                Some("mounted-not-ready"),
                Some(reason @ ("module-binding-mismatch" | "module-readiness-unavailable")),
            ) => {
                out.push_str(&format!("  native_notice: mounted-not-ready ({reason})"));
            }
            (Some("attached"), None) => {
                out.push_str("  native_notice: attached");
            }
            _ => {}
        }
        if record["auth_recovery"]["state"].is_string() {
            out.push_str(&format!(
                "  auth_recovery={}",
                field(&record["auth_recovery"]["state"], REPO_WIDTH)
            ));
            if record["auth_recovery"]["reason"].is_string() {
                out.push_str(&format!(
                    "({})",
                    field(&record["auth_recovery"]["reason"], REPO_WIDTH)
                ));
            }
        }
        if is_caller(record, caller) {
            out.push_str("  (this session)");
        } else if let Some(target) = send_target(record, local_machine) {
            out.push_str(&target);
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn tree_record(id: &str, state: &str, parent: Option<&str>, machine: &str) -> Value {
        let reference = |id: &str| json!({"machine": machine, "session_id": id, "session_created_at": "2030-01-01T00:00:00Z"});
        json!({
            "machine": machine,
            "session_id": id,
            "created_at": "2030-01-01T00:00:00Z",
            "state": state,
            "lineage": {
                "parent": parent.map(reference),
                "opener": parent.map(reference),
                "parent_revision": 0,
                "starter": {"kind": "operator", "via": "cli"},
                "budget": null,
            },
        })
    }

    #[test]
    fn a_tree_view_selects_the_root_and_its_descendants() {
        let records = vec![
            tree_record("root", "live", None, "m"),
            tree_record("child", "stopped", Some("root"), "m"),
            tree_record("grandchild", "closed", Some("child"), "m"),
            tree_record("other", "live", None, "m"),
            // A session without lineage is its own tree only.
            json!({"session_id": "preexisting", "created_at": "2030-01-01T00:00:00Z", "lineage": null}),
        ];
        let chains = board_ancestors(&records);
        let tree = |root: &str| -> Vec<&str> {
            (0..records.len())
                .filter(|&index| in_tree_of(&records, &chains, index, root, true))
                .map(|index| records[index]["session_id"].as_str().unwrap())
                .collect()
        };
        assert_eq!(tree("root"), vec!["root", "child", "grandchild"]);
        assert_eq!(tree("child"), vec!["child", "grandchild"]);
        assert_eq!(tree("preexisting"), vec!["preexisting"]);
    }

    #[test]
    fn a_parent_cycle_on_the_board_ends_the_walk() {
        let mut records = vec![
            tree_record("a", "live", Some("b"), "m"),
            tree_record("b", "live", Some("a"), "m"),
        ];
        let chains = board_ancestors(&records);
        assert_eq!(chains, vec![vec![1], vec![0]]);
        annotate_lineage(&mut records, &chains, "m");
        assert!(records.iter().all(|record| record.get("subtree").is_none()));
    }

    #[test]
    fn orphans_and_subtrees_are_annotated_for_one_machine() {
        let mut records = vec![
            tree_record("root", "live", None, "m"),
            tree_record("kept", "live", Some("root"), "m"),
            tree_record("stopped-child", "stopped", Some("root"), "m"),
            // Its parent closed, so it is orphaned and still under the root.
            tree_record("closed-parent", "closed", Some("root"), "m"),
            tree_record("orphan", "live", Some("closed-parent"), "m"),
            // Its parent is gone from this machine's records altogether, so
            // no board record is its ancestor.
            tree_record("lost", "live", Some("gone"), "m"),
            // A parent on another machine cannot be judged from here.
            tree_record("remote-child", "live", Some("elsewhere"), "n"),
            // A record that never had a parent is not orphaned.
            tree_record("fresh-root", "live", None, "m"),
            // A session from before lineage existed that children name as parent.
            json!({"machine": "m", "session_id": "preexisting", "created_at": "2030-01-01T00:00:00Z", "state": "live", "lineage": null}),
            tree_record("preexisting-child", "live", Some("preexisting"), "m"),
        ];
        // "remote-child" names a parent on machine n; this view is machine m.
        records[6]["machine"] = json!("m");
        let chains = board_ancestors(&records);
        annotate_lineage(&mut records, &chains, "m");
        let orphaned: Vec<(&str, bool)> = records
            .iter()
            .map(|record| {
                (
                    record["session_id"].as_str().unwrap(),
                    record["orphaned"]
                        .as_bool()
                        .expect("orphaned is always set"),
                )
            })
            .collect();
        assert_eq!(
            orphaned,
            vec![
                ("root", false),
                ("kept", false),
                ("stopped-child", false),
                ("closed-parent", false),
                ("orphan", true),
                ("lost", true),
                ("remote-child", false),
                ("fresh-root", false),
                ("preexisting", false),
                ("preexisting-child", false),
            ]
        );
        // Only a record with a null parent carries a subtree, counting the
        // other non-closed records whose board ancestors include it.
        assert_eq!(records[0]["subtree"], json!({"live": 2, "stopped": 1}));
        assert_eq!(records[7]["subtree"], json!({"live": 0, "stopped": 0}));
        assert_eq!(records[8]["subtree"], json!({"live": 1, "stopped": 0}));
        for index in [1, 2, 3, 4, 5, 6, 9] {
            assert!(records[index].get("subtree").is_none(), "{index}");
        }
    }

    #[test]
    fn durations_accept_exactly_the_documented_units() {
        for (raw, seconds) in [
            ("30m", 30 * 60),
            ("2h", 2 * 3_600),
            ("3d", 3 * 86_400),
            ("2w", 14 * 86_400),
            ("1mo", 31 * 86_400),
        ] {
            assert_eq!(parse_duration_seconds(raw).expect(raw), seconds, "{raw}");
        }
        for raw in [
            "",
            "d",
            "0d",
            "-1d",
            "3x",
            "3 d",
            "3D",
            "1.5h",
            "99999999999999999999w",
        ] {
            let error = parse_duration_seconds(raw).expect_err(raw).into_inner();
            assert_eq!(error.code, "board-query-invalid", "{raw}");
        }
    }

    #[test]
    fn records_order_by_state_then_newest_then_identity() {
        let record = |state: &str, machine: &str, id: &str, at: &str| {
            let key = if state == "closed" {
                "closed_at"
            } else {
                "updated_at"
            };
            json!({"state": state, "machine": machine, "session_id": id, key: at})
        };
        let mut records = [
            record("closed", "a", "c1", "2030-01-01T00:05:00Z"),
            record("stopped", "a", "s1", "2030-01-01T00:01:00Z"),
            record("live", "b", "l2", "2030-01-01T00:03:00Z"),
            record("live", "a", "l1", "2030-01-01T00:03:00Z"),
            record("stopped", "a", "s2", "2030-01-01T00:02:00.5Z"),
        ];
        records.sort_by(compare_records);
        let ids: Vec<&str> = records
            .iter()
            .map(|record| record["session_id"].as_str().expect("id"))
            .collect();
        assert_eq!(ids, vec!["l1", "l2", "s2", "s1", "c1"]);
    }

    #[test]
    fn send_targets_name_exact_identifiers_or_are_omitted() {
        let machine = "m".repeat(40);
        let record = |machine: &str, id: &str| {
            json!({
                "state": "live",
                "machine": machine,
                "session_id": id,
                "session_incarnation": "i".repeat(50),
                "messaging_supported": true,
                "repo_name": "repo",
                "title": "t",
                "turn_state": null
            })
        };
        let data = json!({
            "mode": "relay",
            "board": {
                "generated_at": "2030-01-01T01:00:00Z",
                "machines": [],
                "records": [
                    record(&machine, &"s".repeat(70)),
                    record("host-b", "bad\u{1b}[2Jid"),
                    record(&"x".repeat(300), "s1")
                ]
            }
        });
        let text = render_text(&data, None, "local-host");
        let lines: Vec<&str> = text.lines().collect();
        // Columns truncate, but the send target names the exact values.
        assert!(
            lines[1].ends_with(&format!(
                "  send: --to-machine {machine} --to {} (incarnation {})",
                "s".repeat(70),
                "i".repeat(50)
            )),
            "{}",
            lines[1]
        );
        // A value that cannot be printed exactly gets no send target.
        assert!(!lines[2].contains("send:"), "{}", lines[2]);
        assert!(!lines[3].contains("send:"), "{}", lines[3]);
    }

    #[test]
    fn same_host_send_targets_omit_the_machine_route() {
        let record = |machine: &str| {
            json!({
                "machine": machine,
                "session_id": "s1",
                "session_incarnation": "i1",
                "messaging_supported": true
            })
        };
        assert_eq!(
            send_target(&record("host-a"), "host-a").as_deref(),
            Some("  send: --to s1 (incarnation i1)")
        );
        assert_eq!(
            send_target(&record("host-b"), "host-a").as_deref(),
            Some("  send: --to-machine host-b --to s1 (incarnation i1)")
        );
    }

    #[test]
    fn text_uses_progress_age_and_bounds_every_field() {
        let data = json!({
            "mode": "relay",
            "board": {
                "generated_at": "2030-01-01T01:00:00Z",
                "machines": [
                    {"machine": "host-a", "available": true, "last_seen_at": "2030-01-01T01:00:00Z"},
                    {"machine": "host-b", "available": false, "last_seen_at": null, "failure": {"class": "http-status", "status": 401, "since": "2030-01-01T00:55:00Z"}}
                ],
                "records": [{
                    "state": "live",
                    "machine": "host-a",
                    "session_id": "s1",
                    "repo_name": "repo",
                    "title": format!("{}\nsecond line", "t".repeat(80)),
                    "summary": "never printed",
                    "turn_state": {
                        "phase": "working",
                        "phase_changed_at": "2030-01-01T00:00:00Z",
                        "current_turn": {"last_progress_at": "2030-01-01T00:55:00Z"}
                    }
                }, {
                    "state": "stopped",
                    "machine": "host-a",
                    "session_id": "s2",
                    "repo_name": null,
                    "title": null,
                    "turn_state": {"phase": "waiting", "phase_changed_at": "2029-12-31T01:00:00Z", "current_turn": null}
                }]
            }
        });
        let text = render_text(&data, None, "local-host");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "mode: relay");
        assert_eq!(lines[1], "unavailable  host-b  last seen -");
        assert_eq!(
            lines[2],
            format!("live  host-a  s1  repo  working  5m  {}…", "t".repeat(59))
        );
        assert_eq!(lines[3], "stopped  host-a  s2  -  waiting  1d  -");
        assert_eq!(lines.len(), 4);
        assert!(!text.contains("never printed"));
        assert!(!text.contains("http-status"));
    }

    #[test]
    fn codex_progress_quiet_renders_quiet_state_and_start_time() {
        let data = json!({
            "mode": "local",
            "board": {
                "generated_at": "2026-12-30T12:55:00Z",
                "machines": [{"machine": "host-a", "available": true, "last_seen_at": "2026-12-30T12:55:00Z"}],
                "records": [{
                    "state": "live",
                    "machine": "host-a",
                    "session_id": "s-quiet",
                    "repo_name": "repo",
                    "title": "quiet session",
                    "turn_state": {
                        "phase": "working",
                        "phase_changed_at": "2026-12-30T10:52:01Z",
                        "current_turn": {"last_progress_at": "2026-12-30T10:58:38Z"},
                        "diagnostic": {
                            "reason": "codex_progress_quiet",
                            "quiet_threshold_seconds": 300,
                            "quiet_since": "2026-12-30T10:58:38Z",
                            "quiet_signal": "current_turn.last_progress_at"
                        }
                    }
                }, {
                    "state": "live",
                    "machine": "host-a",
                    "session_id": "s-active",
                    "repo_name": "repo",
                    "title": "active session",
                    "turn_state": {
                        "phase": "working",
                        "phase_changed_at": "2026-12-30T12:50:00Z",
                        "current_turn": {"last_progress_at": "2026-12-30T12:54:00Z"}
                    }
                }]
            }
        });
        let text = render_text(&data, None, "host-a");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines[1],
            "live  host-a  s-quiet  repo  quiet(since 2026-12-30T10:58:38Z)  1h  quiet session"
        );
        assert_eq!(
            lines[2],
            "live  host-a  s-active  repo  working  1m  active session"
        );
    }
}
