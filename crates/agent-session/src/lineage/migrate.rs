//! `lineage migrate`: the one-time conversion of v1 lineage records to v2
//! (`session-lineage-work-v2`, "Migration"). A v1 record no longer loads, so
//! this module reads raw session JSON and is the only reader of the v1 shape.

use std::collections::BTreeMap;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use nils_common::cli_contract::OutputFormat;
use nils_common::coordination_projection::heartbeat_fresh_with_clock;
use serde_json::{Value, json};

use super::{LINEAGE_SCHEMA, MAX_DEPTH};
use crate::{CliContext, CliError, SessionRecord};

const LINEAGE_SCHEMA_V1: &str = "agent-session.session-lineage.v1";
const COMMAND: &str = "lineage-migrate";
const ROOT_ONLY_ROLES: [&str; 2] = [super::ROLE_COORDINATOR, "domain-coordinator"];
const STILL_UNLOADABLE_UNKNOWN: &str = "unknown-lineage-schema";
const STILL_UNLOADABLE_INVALID: &str = "invalid-record";
const CHANGED_DURING_MIGRATION: &str = "changed-during-migration";

/// `lineage migrate`.
#[derive(Debug, clap::Args)]
pub struct MigrateArgs {
    /// Report the conversion without writing anything.
    #[arg(long)]
    pub dry_run: bool,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: MigrateArgs) -> i32 {
    let format = args.format;
    match migrate(context, args.dry_run) {
        Ok(result) => crate::render_single_success(COMMAND, format, &result, render_text),
        Err(error) => crate::render_error(COMMAND, format, error),
    }
}

/// The v2 form of one raw session record: `Ok(None)` when it needs no change,
/// `Err(reason)` when it cannot be converted. `parent := adopted_by ?? parent`,
/// `opener := parent`, `parent_revision := adoption revision or 0`; `root`,
/// `depth` and `lineage_adoption` are dropped.
pub(super) fn convert(record: &Value) -> Result<Option<Value>, &'static str> {
    let adoption = record
        .get("lineage_adoption")
        .filter(|value| !value.is_null());
    let Some(lineage) = record.get("lineage").filter(|value| !value.is_null()) else {
        return match adoption {
            Some(_) => Err("adoption-without-lineage"),
            None => Ok(None),
        };
    };
    match lineage["schema_version"].as_str() {
        Some(LINEAGE_SCHEMA) => return Ok(None),
        Some(LINEAGE_SCHEMA_V1) => {}
        _ => return Err(STILL_UNLOADABLE_UNKNOWN),
    }
    let old_parent = lineage.get("parent").cloned().unwrap_or(Value::Null);
    let parent = adoption
        .and_then(|adoption| adoption.get("adopted_by"))
        .filter(|steward| steward.is_object())
        .cloned()
        .unwrap_or_else(|| old_parent.clone());
    let revision = adoption
        .and_then(|adoption| adoption["revision"].as_u64())
        .unwrap_or(0);
    let mut lineage = lineage
        .as_object()
        .cloned()
        .ok_or(STILL_UNLOADABLE_UNKNOWN)?;
    lineage.remove("root");
    lineage.remove("depth");
    lineage.insert("schema_version".into(), json!(LINEAGE_SCHEMA));
    lineage.insert("opener".into(), old_parent);
    lineage.insert("parent".into(), parent);
    lineage.insert("parent_revision".into(), json!(revision));
    let mut converted = record.as_object().cloned().ok_or("unreadable")?;
    converted.remove("lineage_adoption");
    converted.insert("lineage".into(), Value::Object(lineage));
    Ok(Some(Value::Object(converted)))
}

/// One session directory's raw record and its planned conversion.
struct Entry {
    id: String,
    bytes: Vec<u8>,
    record: Value,
    converted: Option<Value>,
}

fn migrate(context: &CliContext, dry_run: bool) -> Result<Value, CliError> {
    let sessions = context.state_dir.join("sessions");
    let mut ids: Vec<String> = match std::fs::read_dir(&sessions) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
            .collect(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(_) => {
            return Err(CliError::runtime(
                "lineage-migrate-unreadable",
                "the sessions directory cannot be read",
                None,
            ));
        }
    };
    ids.sort();
    let mut entries = Vec::new();
    let mut unchanged = Vec::new();
    let mut skipped = Vec::new();
    let mut live_sessions = Vec::new();
    for id in ids {
        let bytes = std::fs::read(sessions.join(&id).join("session.json")).unwrap_or_default();
        let Ok(record) = serde_json::from_slice::<Value>(&bytes) else {
            skipped.push(json!({"session_id": id, "reason": "unreadable"}));
            continue;
        };
        match convert(&record) {
            Ok(None) => {
                unchanged.push(json!(id));
                entries.push(Entry {
                    id,
                    bytes,
                    record,
                    converted: None,
                });
            }
            Ok(Some(converted)) => {
                let Ok(converted_record) =
                    serde_json::from_value::<SessionRecord>(converted.clone())
                else {
                    skipped.push(json!({"session_id": id, "reason": STILL_UNLOADABLE_INVALID}));
                    continue;
                };
                if conversion_is_live(context, &id, &converted_record) {
                    live_sessions.push(id.clone());
                }
                entries.push(Entry {
                    id,
                    bytes,
                    record,
                    converted: Some(converted),
                });
            }
            Err(reason) => skipped.push(json!({"session_id": id, "reason": reason})),
        }
    }
    if !live_sessions.is_empty() {
        return Err(CliError::data(
            "lineage-migrate-live-sessions",
            format!(
                "lineage migration is blocked by live sessions {}. Stop these sessions and wait for their heartbeat sidecars to exit before retrying",
                live_sessions.join(", ")
            ),
            Some(json!({"live_sessions": live_sessions})),
        ));
    }
    let violations = violations(&entries);
    let mut closed_ledger = crate::board::migrate_closed_lineage(context, None)?;
    let mut backup_dir = None;
    if !dry_run && (closed_ledger > 0 || entries.iter().any(|entry| entry.converted.is_some())) {
        let backup = back_up(context, &entries)?;
        for entry in &mut entries {
            let Some(converted) = &entry.converted else {
                continue;
            };
            if !write(context, entry, converted)? {
                skipped.push(json!({"session_id": entry.id, "reason": CHANGED_DURING_MIGRATION}));
                entry.converted = None;
            }
        }
        closed_ledger = crate::board::migrate_closed_lineage(context, Some(&backup))?;
        backup_dir = Some(backup);
    }
    let migrated: Vec<Value> = entries
        .iter()
        .filter_map(|entry| {
            let lineage = &entry.converted.as_ref()?["lineage"];
            Some(json!({
                "session_id": entry.id,
                "parent": lineage["parent"],
                "opener": lineage["opener"],
                "parent_revision": lineage["parent_revision"],
            }))
        })
        .collect();
    skipped.sort_by(|left, right| {
        left["session_id"]
            .as_str()
            .cmp(&right["session_id"].as_str())
    });
    let result = json!({
        "dry_run": dry_run,
        "backup_dir": backup_dir,
        "migrated": migrated,
        "unchanged": unchanged,
        "skipped": skipped,
        "violations": violations,
        "closed_ledger_migrated": closed_ledger,
    });
    // A record skipped for one of these reasons still carries an older
    // lineage, so it does not load until a later run converts it.
    let unloadable = skipped.iter().any(|entry| {
        matches!(
            entry["reason"].as_str(),
            Some(STILL_UNLOADABLE_UNKNOWN | STILL_UNLOADABLE_INVALID | CHANGED_DURING_MIGRATION)
        )
    });
    if unloadable {
        return Err(CliError::data(
            "lineage-migrate-incomplete",
            "some records still carry an older lineage and do not load; fix or stop what writes them, then run lineage migrate again",
            Some(result),
        ));
    }
    Ok(result)
}

fn conversion_is_live(context: &CliContext, id: &str, record: &SessionRecord) -> bool {
    crate::coordination::incarnation(record).is_ok_and(|incarnation| {
        heartbeat_fresh_with_clock(
            &context.state_dir,
            id,
            &incarnation,
            crate::coordination::now_epoch,
        )
    }) || crate::coordination_runtime_evidence(context, record)
        .is_ok_and(|runtime| runtime.status == crate::CoordinationRuntimeStatus::Running)
}

fn failure(code: &str, message: &str) -> CliError {
    CliError::runtime(code, message, None)
}

/// Copy every record that will change into a new private backup directory,
/// `<state>/lineage-migrate-backup/<UTC time>/sessions/<id>/session.json`,
/// before anything is written. Any failure stops the migration unchanged. The
/// closed ledger is copied into the same directory under its own lock.
fn back_up(context: &CliContext, entries: &[Entry]) -> Result<PathBuf, CliError> {
    let backup_failed = || {
        failure(
            "lineage-migrate-backup-failed",
            "the session records could not be backed up; nothing was migrated",
        )
    };
    let private_dir = |path: &Path, exclusive: bool| -> Result<(), CliError> {
        let created = if exclusive {
            std::fs::create_dir(path)
        } else {
            std::fs::create_dir_all(path)
        };
        created
            .and_then(|()| std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)))
            .map_err(|_| backup_failed())
    };
    let root = context.state_dir.join("lineage-migrate-backup");
    private_dir(&root, false)?;
    let backup = root.join(
        jiff::Timestamp::now()
            .strftime("%Y%m%dT%H%M%S%.fZ")
            .to_string(),
    );
    private_dir(&backup, true)?;
    for entry in entries.iter().filter(|entry| entry.converted.is_some()) {
        let dir = backup.join("sessions").join(&entry.id);
        private_dir(&dir, false)?;
        std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(dir.join("session.json"))
            .and_then(|mut file| {
                file.write_all(&entry.bytes)?;
                file.sync_all()
            })
            .map_err(|_| backup_failed())?;
    }
    Ok(backup)
}

/// Write one converted record under its record lock. `false` when the record
/// changed after it was planned and backed up; it is then left as it is.
fn write(context: &CliContext, entry: &Entry, converted: &Value) -> Result<bool, CliError> {
    let _lock = crate::acquire_session_record_lock(context, &entry.id)?;
    let current = std::fs::read(
        context
            .state_dir
            .join("sessions")
            .join(&entry.id)
            .join("session.json"),
    )
    .unwrap_or_default();
    if current != entry.bytes {
        return Ok(false);
    }
    let record: SessionRecord = serde_json::from_value(converted.clone()).map_err(|_| {
        failure(
            "lineage-migrate-invalid",
            "a converted record does not parse",
        )
    })?;
    crate::write_session_document(context, &record)?;
    Ok(true)
}

/// Rule violations of the converted state, reported and never repaired: a
/// root-only role with a parent, and a local parent chain that loops.
fn violations(entries: &[Entry]) -> Vec<Value> {
    let current = |entry: &Entry| entry.converted.clone().unwrap_or(entry.record.clone());
    let records: Vec<Value> = entries.iter().map(current).collect();
    let by_identity: BTreeMap<(&str, &str), &Value> = records
        .iter()
        .filter_map(|record| {
            Some((
                (record["id"].as_str()?, record["created_at"].as_str()?),
                record,
            ))
        })
        .collect();
    let parent_of = |record: &Value| -> Option<(String, String)> {
        let parent = &record["lineage"]["parent"];
        Some((
            parent["session_id"].as_str()?.to_string(),
            parent["session_created_at"].as_str()?.to_string(),
        ))
    };
    let mut found = Vec::new();
    for record in &records {
        let id = record["id"].as_str().unwrap_or_default();
        let has_parent = parent_of(record).is_some();
        if has_parent
            && record["role"]
                .as_str()
                .is_some_and(|role| ROOT_ONLY_ROLES.contains(&role))
        {
            found.push(json!({"session_id": id, "rule": "role-requires-root"}));
        }
        let created_at = record["created_at"].as_str().unwrap_or_default();
        let mut next = parent_of(record);
        for _ in 0..MAX_DEPTH {
            let Some((parent_id, parent_created_at)) = next.take() else {
                break;
            };
            if parent_id == id && parent_created_at == created_at {
                found.push(json!({"session_id": id, "rule": "parent-cycle"}));
                break;
            }
            next = by_identity
                .get(&(parent_id.as_str(), parent_created_at.as_str()))
                .and_then(|parent| parent_of(parent));
        }
    }
    found
}

fn render_text(result: &Value) -> String {
    let count = |key: &str| result[key].as_array().map_or(0, Vec::len);
    let mut text = format!(
        "{} {} record(s) and {} closed record(s); {} unchanged, {} skipped, {} violation(s)\n",
        if result["dry_run"] == true {
            "would migrate"
        } else {
            "migrated"
        },
        count("migrated"),
        result["closed_ledger_migrated"],
        count("unchanged"),
        count("skipped"),
        count("violations"),
    );
    if let Some(backup) = result["backup_dir"].as_str() {
        text.push_str(&format!("backup: {backup}\n"));
    }
    for skipped in result["skipped"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "skipped {}: {}\n",
            skipped["session_id"].as_str().unwrap_or_default(),
            skipped["reason"].as_str().unwrap_or_default()
        ));
    }
    for violation in result["violations"].as_array().into_iter().flatten() {
        text.push_str(&format!(
            "violation {}: {}\n",
            violation["session_id"].as_str().unwrap_or_default(),
            violation["rule"].as_str().unwrap_or_default()
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn a_record_that_changed_after_its_backup_is_left_as_it_is() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let v1 = json!({
            "schema_version": "agent-session.session.v1", "id": "moved", "agent": "codex",
            "mode": "interactive", "title": null, "cwd": "/w", "tmux_session": "agent-moved",
            "prompt_file": null, "log_file": null,
            "created_at": "2030-01-01T00:00:00Z", "updated_at": "2030-01-01T00:00:00Z",
            "lineage": {
                "schema_version": LINEAGE_SCHEMA_V1, "machine": "h", "parent": null,
                "root": {"machine": "h", "session_id": "moved", "session_created_at": "2030-01-01T00:00:00Z"},
                "depth": 0, "starter": {"kind": "operator", "via": "cli"}, "budget": null
            }
        });
        let dir = crate::session_dir(&context, "moved");
        std::fs::create_dir_all(&dir).unwrap();
        let planned = serde_json::to_vec(&v1).unwrap();
        // The record was rewritten after the plan and its backup were made.
        let mut rewritten = v1.clone();
        rewritten["updated_at"] = json!("2030-01-02T00:00:00Z");
        let on_disk = serde_json::to_vec(&rewritten).unwrap();
        std::fs::write(dir.join("session.json"), &on_disk).unwrap();
        let entry = Entry {
            id: "moved".into(),
            bytes: planned,
            converted: convert(&v1).unwrap(),
            record: v1,
        };

        let converted = entry.converted.clone().unwrap();
        assert!(!write(&context, &entry, &converted).unwrap());
        assert_eq!(std::fs::read(dir.join("session.json")).unwrap(), on_disk);
    }
}
