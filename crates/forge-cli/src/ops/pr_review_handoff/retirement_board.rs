//! Bounded board reads for retirement and live coordinator proofs.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::process::Command;
use std::time::{Duration, Instant};

use jiff::Timestamp;
use serde_json::Value;

use super::{diagnostics, session_digest};
use crate::error::ForgeError;

const READ_TIMEOUT: Duration = Duration::from_secs(15);
const PROOF_TIMEOUT: Duration = Duration::from_secs(30);
const OUTPUT_LIMIT: usize = 2 * 1024 * 1024;

pub(super) struct RetirementBoard {
    pub(super) machines: Vec<Value>,
    pub(super) matching: Vec<Value>,
}

struct Snapshot {
    mode: Value,
    generated_at: Timestamp,
    truncated: bool,
    machines: Vec<Value>,
    records: Vec<Value>,
    retained: Vec<Value>,
}

pub(super) fn read(digest: &str) -> Result<RetirementBoard, ForgeError> {
    let executable = std::env::var_os("FORGE_CLI_AGENT_SESSION_BIN")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| nils_common::session_binary::NAME.into());
    let deadline = Instant::now() + PROOF_TIMEOUT;
    let first = snapshot(&executable, "all", None, deadline)?;
    let matches_coordinator = |row: &Value| {
        row["session_id"]
            .as_str()
            .and_then(|id| session_digest(id).ok())
            .as_deref()
            == Some(digest)
    };
    if !first.truncated {
        return Ok(RetirementBoard {
            machines: first.machines,
            matching: first
                .records
                .into_iter()
                .chain(first.retained)
                .filter(matches_coordinator)
                .collect(),
        });
    }

    let scope = machine_scope(&first.machines)?;
    if scope.is_empty() || !matches!(first.mode.as_str(), Some("local" | "relay")) {
        return Err(diagnostics::board_unavailable());
    }
    let mut oldest_view = first.generated_at;
    let mut matching = Vec::new();
    let mut machines = Vec::with_capacity(scope.len());
    for (&name, &initial_machine) in &scope {
        let view = snapshot(&executable, "all", Some(name), deadline)?;
        let view_scope = checked_scope(&view, &first.mode, &scope)?;
        if !view.retained.is_empty() || view.records.iter().any(|row| row["machine"] != name) {
            return Err(diagnostics::board_unavailable());
        }
        oldest_view = oldest_view.min(view.generated_at);
        let mut machine = initial_machine.clone();
        keep_earliest_seen(&mut machine, view_scope[name]);
        machines.push(machine);
        matching.extend(view.records.into_iter().filter(matches_coordinator));
    }

    // Retention evidence is carried by the authenticated, unfiltered view,
    // outside the record cap. An observed live row can only veto a proof.
    matching.extend(first.retained.into_iter().filter(matches_coordinator));
    let observed_coordinator = first.records.iter().any(matches_coordinator);
    matching.extend(first.records.into_iter().filter(|row| {
        (row["state"] == "live" || row["runtime_status"] == "running") && matches_coordinator(row)
    }));

    let live = snapshot(&executable, "live", None, deadline)?;
    let live_scope = checked_scope(&live, &first.mode, &scope)?;
    if !live.retained.is_empty()
        || live.records.iter().any(|row| {
            row["machine"]
                .as_str()
                .is_none_or(|name| !scope.contains_key(name))
                || (row["state"] != "live" && row["runtime_status"] != "running")
        })
    {
        return Err(diagnostics::board_unavailable());
    }
    for machine in &mut machines {
        let name = machine["machine"].as_str().expect("validated machine name");
        keep_earliest_seen(machine, live_scope[name]);
    }
    matching.extend(live.records.into_iter().filter(matches_coordinator));
    if !timestamp_is_fresh(oldest_view.min(live.generated_at)) {
        return Err(diagnostics::board_incomplete());
    }
    // A row seen in the first read precludes an attestation of complete absence.
    if Instant::now() >= deadline || (observed_coordinator && matching.is_empty()) {
        return Err(diagnostics::board_unavailable());
    }
    Ok(RetirementBoard { machines, matching })
}

/// Live transfers only trust the board client installed beside this binary.
pub(super) fn live_incarnation(digest: &str) -> Option<(String, String)> {
    let executable = std::env::current_exe()
        .ok()?
        .canonicalize()
        .ok()?
        .with_file_name(format!("agent-session{}", std::env::consts::EXE_SUFFIX));
    let view = snapshot(
        executable.as_os_str(),
        "live",
        None,
        Instant::now() + READ_TIMEOUT,
    )
    .ok()?;
    if !matches!(view.mode.as_str(), Some("relay" | "local")) || !view.retained.is_empty() {
        return None;
    }
    let sources = machine_scope(&view.machines).ok()?;
    let mut matching = view.records.iter().filter(|row| {
        row["session_id"]
            .as_str()
            .and_then(|id| session_digest(id).ok())
            .as_deref()
            == Some(digest)
    });
    let row = matching.next()?;
    let machine = row["machine"].as_str()?;
    let source = sources.get(machine)?;
    let incarnation = row["session_incarnation"].as_str()?;
    if matching.next().is_some()
        || row["state"] != "live"
        || row["runtime_status"] != "running"
        || incarnation.trim().is_empty()
        || source["available"] != true
        || !fresh(&source["last_seen_at"])
    {
        return None;
    }
    Some((machine.to_owned(), incarnation.to_owned()))
}

fn snapshot(
    executable: &OsStr,
    state: &str,
    machine: Option<&str>,
    deadline: Instant,
) -> Result<Snapshot, ForgeError> {
    let timeout = READ_TIMEOUT.min(deadline.saturating_duration_since(Instant::now()));
    if timeout.is_zero() {
        return Err(diagnostics::board_unavailable());
    }
    let mut command = Command::new(executable);
    command.args(["board", "--state", state, "--format", "json"]);
    if let Some(machine) = machine {
        command.args(["--machine", machine]);
    }
    let output = crate::backend::output_with_limits(&mut command, Some(timeout), OUTPUT_LIMIT)
        .map_err(|_| diagnostics::board_unavailable())?;
    if !output.status.success() {
        return Err(diagnostics::board_unavailable());
    }
    let mut envelope: Value =
        serde_json::from_slice(&output.stdout).map_err(|_| diagnostics::board_unavailable())?;
    if envelope["ok"] != true
        || envelope["data"]["board"]["schema_version"] != "agent-session.board-view.v1"
    {
        return Err(diagnostics::board_unavailable());
    }
    let mode = std::mem::take(&mut envelope["data"]["mode"]);
    let board = &mut envelope["data"]["board"];
    let truncated = board["truncated"]
        .as_bool()
        .ok_or_else(diagnostics::board_incomplete)?;
    if truncated {
        if machine.is_some() {
            return Err(diagnostics::board_over_cap("a per-machine view"));
        }
        if state == "live" {
            return Err(diagnostics::board_over_cap("the live view"));
        }
    }
    let generated_at = timestamp(&board["generated_at"])
        .filter(|time| timestamp_is_fresh(*time))
        .ok_or_else(diagnostics::board_incomplete)?;
    let has_retained = board["extensions"].as_array().is_some_and(|extensions| {
        extensions
            .iter()
            .any(|extension| extension == "review_handoff_retention.v1")
    });
    let mut rows = |key: &str| match std::mem::take(&mut board[key]) {
        Value::Array(rows) => Ok(rows),
        _ => Err(diagnostics::board_unavailable()),
    };
    Ok(Snapshot {
        mode,
        generated_at,
        truncated,
        machines: rows("machines")?,
        records: rows("records")?,
        retained: if has_retained {
            rows("retained_for_review")?
        } else {
            Vec::new()
        },
    })
}

fn machine_scope(machines: &[Value]) -> Result<BTreeMap<&str, &Value>, ForgeError> {
    let mut scope = BTreeMap::new();
    for machine in machines {
        let name = machine["machine"]
            .as_str()
            .filter(|name| !name.is_empty())
            .ok_or_else(diagnostics::board_unavailable)?;
        if !machine["available"].is_boolean() || scope.insert(name, machine).is_some() {
            return Err(diagnostics::board_unavailable());
        }
    }
    Ok(scope)
}

fn checked_scope<'a>(
    view: &'a Snapshot,
    initial_mode: &Value,
    initial: &BTreeMap<&str, &Value>,
) -> Result<BTreeMap<&'a str, &'a Value>, ForgeError> {
    let scope = machine_scope(&view.machines)?;
    if &view.mode != initial_mode
        || scope.len() != initial.len()
        || scope.iter().any(|(name, machine)| {
            initial
                .get(name)
                .is_none_or(|first| first["available"] != machine["available"])
        })
    {
        return Err(diagnostics::board_unavailable());
    }
    Ok(scope)
}

// The source check uses the oldest observation of that machine in the proof.
fn keep_earliest_seen(machine: &mut Value, observation: &Value) {
    let current = timestamp(&machine["last_seen_at"]).filter(|time| timestamp_is_fresh(*time));
    let seen = timestamp(&observation["last_seen_at"]).filter(|time| timestamp_is_fresh(*time));
    match (current, seen) {
        (Some(current), Some(seen)) if seen < current => {
            machine["last_seen_at"] = observation["last_seen_at"].clone();
        }
        (Some(_), Some(_)) => {}
        _ => machine["last_seen_at"] = Value::Null,
    }
}

fn timestamp(value: &Value) -> Option<Timestamp> {
    value.as_str()?.parse().ok()
}

fn timestamp_is_fresh(time: Timestamp) -> bool {
    let age = Timestamp::now().as_second() - time.as_second();
    (0..=60).contains(&age)
}

pub(super) fn fresh(value: &Value) -> bool {
    timestamp(value).is_some_and(timestamp_is_fresh)
}
