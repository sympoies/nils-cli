//! `lineage migrate`: the one-time conversion of v1 lineage records to v2
//! (`session-lineage-work-v2`, "Migration"). A v1 record no longer loads, so
//! this module reads raw session JSON and is the only reader of the v1 shape.

use std::collections::BTreeMap;

use nils_common::cli_contract::OutputFormat;
use serde_json::{Value, json};

use super::{LINEAGE_SCHEMA, MAX_DEPTH};
use crate::{CliContext, CliError, SessionRecord};

const LINEAGE_SCHEMA_V1: &str = "agent-session.session-lineage.v1";
const COMMAND: &str = "lineage-migrate";
const ROOT_ONLY_ROLES: [&str; 2] = [super::ROLE_COORDINATOR, "domain-coordinator"];

/// `lineage migrate`.
#[derive(Debug, clap::Args)]
pub struct MigrateArgs {
    /// Report the conversion without writing anything.
    #[arg(long, required = true)]
    pub dry_run: bool,

    /// Output format.
    #[arg(long, value_enum, default_value_t = OutputFormat::Text)]
    pub format: OutputFormat,
}

pub(super) fn run(context: &CliContext, args: MigrateArgs) -> i32 {
    let format = args.format;
    match migrate(context) {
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
        _ => return Err("unknown-lineage-schema"),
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
        .ok_or("unknown-lineage-schema")?;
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
    record: Value,
    converted: Option<Value>,
}

fn migrate(context: &CliContext) -> Result<Value, CliError> {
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
    for id in ids {
        let Some(record) = std::fs::read(sessions.join(&id).join("session.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            skipped.push(json!({"session_id": id, "reason": "unreadable"}));
            continue;
        };
        match convert(&record) {
            Ok(None) => {
                unchanged.push(json!(id));
                entries.push(Entry {
                    id,
                    record,
                    converted: None,
                });
            }
            Ok(Some(converted))
                if serde_json::from_value::<SessionRecord>(converted.clone()).is_ok() =>
            {
                entries.push(Entry {
                    id,
                    record,
                    converted: Some(converted),
                });
            }
            Ok(Some(_)) => skipped.push(json!({"session_id": id, "reason": "invalid-record"})),
            Err(reason) => skipped.push(json!({"session_id": id, "reason": reason})),
        }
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
    Ok(json!({
        "dry_run": true,
        "backup_dir": null,
        "migrated": migrated,
        "unchanged": unchanged,
        "skipped": skipped,
        "violations": violations(&entries),
    }))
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
        "{} {} record(s); {} unchanged, {} skipped, {} violation(s)\n",
        if result["dry_run"] == true {
            "would migrate"
        } else {
            "migrated"
        },
        count("migrated"),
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
