//! One bounded private file records authenticated intents, consumed nonces
//! and terminal results. Reconcile unfinished writes from the effect record.
use super::*;
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use std::{fs::File, io};
const FILE: &str = "handover-audit.json";
const MAX: u64 = 4 * 1024 * 1024;

fn failed() -> Failure {
    Failure::evidence("missing-evidence")
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    at: i64,
    nonce: Option<String>,
    effect_id: Option<String>,
    operation: Option<Operation>,
    handover_id: Option<String>,
    request_id: Option<String>,
    machine: String,
    step: String,
    route: String,
    direction: Option<String>,
    result: Option<String>,
    cause: Option<String>,
}

fn change(
    context: &CliContext,
    apply: impl FnOnce(&mut Vec<Entry>) -> Result<(), Failure>,
) -> Result<(), Failure> {
    let _lock =
        coordination::lock_private_store(context, "handover-audit.lock").map_err(|_| failed())?;
    let path = context.state_dir.join(FILE);
    let mut entries: Vec<Entry> = match coordination::read_private_file(&path, MAX) {
        Ok(bytes) => serde_json::from_slice(&bytes).map_err(|_| failed())?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => vec![],
        Err(_) => return Err(failed()),
    };
    apply(&mut entries)?;
    let bytes = serde_json::to_vec(&entries).map_err(|_| failed())?;
    if bytes.len() as u64 + entries.iter().filter(|e| e.result.is_none()).count() as u64 * 128 > MAX
    {
        return Err(failed());
    }
    write_atomic(&path, &bytes, SECRET_FILE_MODE).map_err(|_| failed())?;
    File::open(&context.state_dir)
        .and_then(|f| f.sync_all())
        .map_err(|_| failed())
}

pub(super) fn denied(receiver: &Receiver, route: &str, code: &str) -> Result<(), Failure> {
    change(&receiver.context, |entries| {
        entries.push(Entry {
            at: coordination::now_epoch(),
            machine: receiver.machine.clone(),
            route: route.into(),
            operation: None,
            handover_id: None,
            request_id: None,
            nonce: None,
            effect_id: None,
            step: "ingress".into(),
            direction: None,
            result: Some(code.into()),
            cause: None,
        });
        Ok(())
    })
}

pub(super) fn begin(receiver: &Receiver, b: &Binding, r: &wire::Request) -> Result<(), Failure> {
    change(&receiver.context, |entries| {
        if !b.fresh() || entries.iter().any(|e| e.nonce.as_deref() == Some(&b.nonce)) {
            return Err(Failure::owner());
        }
        entries.push(Entry {
            at: coordination::now_epoch(),
            nonce: Some(b.nonce.clone()),
            effect_id: Some(r.op.effect_id.clone()),
            operation: Some(r.op.clone()),
            handover_id: Some(r.op.handover_id.clone()),
            request_id: Some(r.op.request_id.clone()),
            machine: receiver.machine.clone(),
            step: r.step.name().into(),
            route: b.op.clone(),
            direction: Some("forward".into()),
            result: None,
            cause: None,
        });
        Ok(())
    })
}

pub(super) fn finish(
    receiver: &Receiver,
    b: &Binding,
    r: &wire::Request,
    result: &Result<Vec<u8>, Failure>,
) -> Result<(), Failure> {
    let state = match result {
        Ok(bytes) => serde_json::from_slice::<Value>(bytes)
            .ok()
            .and_then(|v| v["data"]["state"].as_str().map(str::to_owned))
            .ok_or_else(failed)?,
        Err(e) => e.code.to_owned(),
    };
    change(&receiver.context, |entries| {
        for entry in entries.iter_mut().filter(|e| e.result.is_none()) {
            if entry.nonce.as_ref() == Some(&b.nonce) {
                entry.result = Some(state.clone());
                if result.is_err() {
                    entry.operation = None;
                }
                entry.cause = result
                    .as_ref()
                    .err()
                    .and_then(|e| e.cause.map(str::to_string));
            } else if matches!(state.as_str(), "committed" | "aborted" | "prepared")
                && entry.effect_id.as_ref() == Some(&r.op.effect_id)
                && entry
                    .operation
                    .as_ref()
                    .is_some_and(|op| op.digest == r.op.digest && op.caller == r.op.caller)
                && matches!(entry.step.as_str(), "prepare" | "commit" | "abort")
            {
                entry.result = Some(state.clone());
            }
        }
        Ok(())
    })
}
