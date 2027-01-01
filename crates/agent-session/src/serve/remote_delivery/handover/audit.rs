//! Retain settlement evidence independently of the rolling request log.
//! Nonce consumption is a separate durable step before admitting any call.
use super::*;
use crate::coordination::handover::participant::{AUDIT_BYTES, AUDIT_ENTRY, AUDIT_SLOTS};
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs::{self, File},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::Path,
};

const ROUTINE: &str = "handover-routine.json";
const DENIALS: &str = "handover-denials.json";
const NONCES: &str = "handover-nonces.json";
const PAIRS: &str = "handover-audits";
const MAX_NONCES: usize = 8192;
const LOG_BYTES: u64 = 4 * 1024 * 1024;
const LOG_COUNT: usize = 64;

fn failed() -> Failure {
    Failure::evidence("missing-evidence")
}
fn limit() -> Failure {
    Failure::evidence("limit-exceeded")
}

fn load<T: DeserializeOwned + Default>(path: &Path, max: u64) -> Result<T, Failure> {
    match coordination::read_private_file(path, max) {
        Ok(data) => serde_json::from_slice(&data).map_err(|_| failed()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(T::default()),
        _ => Err(failed()),
    }
}
fn save<T: Serialize>(path: &Path, max: u64, value: &T) -> Result<(), Failure> {
    let bytes = serde_json::to_vec(value).map_err(|_| failed())?;
    if bytes.len() as u64 > max {
        return Err(limit());
    }
    write_atomic(path, &bytes, SECRET_FILE_MODE).map_err(|_| failed())?;
    File::open(path.parent().ok_or_else(failed)?)
        .and_then(|f| f.sync_all())
        .map_err(|_| failed())
}

pub(super) fn consume(context: &CliContext, b: &Binding) -> Result<(), Failure> {
    let _lock =
        coordination::lock_private_store(context, "handover-nonces.lock").map_err(|_| failed())?;
    let path = context.state_dir.join(NONCES);
    let mut seen: BTreeMap<String, i64> = load(&path, LOG_BYTES)?;
    let now = coordination::now_epoch();
    seen.retain(|_, expires| *expires > now);
    if !b.fresh() || seen.contains_key(&b.nonce) {
        return Err(Failure::owner());
    }
    if seen.len() >= MAX_NONCES {
        return Err(limit());
    }
    seen.insert(b.nonce.clone(), b.expires_at);
    save(&path, LOG_BYTES, &seen)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    at: i64,
    machine: String,
    route: String,
    step: String,
    direction: Option<String>,
    operation: Option<Operation>,
    nonce: Option<String>,
    result: Option<String>,
    cause: Option<String>,
    evidence: Option<String>,
    complete_scan_children: Option<usize>,
}

impl Entry {
    fn intent(receiver: &Receiver, b: &Binding, r: &wire::Request) -> Self {
        Self {
            at: coordination::now_epoch(),
            machine: receiver.machine.clone(),
            route: b.op.clone(),
            step: if r.scan { "scan" } else { r.step.name() }.into(),
            direction: Some("forward".into()),
            operation: Some(r.op.clone()),
            nonce: Some(b.nonce.clone()),
            result: None,
            cause: None,
            evidence: None,
            complete_scan_children: None,
        }
    }

    fn same_effect(&self, r: &wire::Request) -> bool {
        self.operation.as_ref().is_some_and(|o| {
            o.effect_id == r.op.effect_id
                && o.digest == r.op.digest
                && o.caller == r.op.caller
                && o.owner == r.op.owner
        })
    }
}

#[derive(Serialize, Deserialize)]
struct Gap {
    count: u64,
    first: i64,
    last: i64,
}
#[derive(Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Log {
    entries: Vec<Entry>,
    dropped: BTreeMap<String, Gap>,
}

fn append(ctx: &CliContext, file: &str, entry: Entry) -> Result<(), Failure> {
    let _lock = coordination::lock_private_store(
        ctx,
        if file == DENIALS {
            "handover-denials.lock"
        } else {
            "handover-routine.lock"
        },
    )
    .map_err(|_| failed())?;
    let path = ctx.state_dir.join(file);
    let mut log: Log = load(&path, LOG_BYTES)?;
    log.entries.push(entry);
    while log.entries.len() > LOG_COUNT
        || serde_json::to_vec(&log).map_err(|_| failed())?.len() as u64 > LOG_BYTES
    {
        if log.entries.len() < 2 {
            return Err(limit());
        }
        let old = log.entries.remove(0);
        let reason = old
            .cause
            .as_deref()
            .or(old.result.as_deref())
            .ok_or_else(failed)?;
        let key = format!("{}/{}/{}", old.route, old.step, reason);
        let gap = log.dropped.entry(key).or_insert(Gap {
            count: 0,
            first: old.at,
            last: old.at,
        });
        gap.count = gap.count.saturating_add(1);
        gap.first = gap.first.min(old.at);
        gap.last = gap.last.max(old.at);
    }
    save(&path, LOG_BYTES, &log)
}

pub(super) fn denied(receiver: &Receiver, route: &str, code: &str) -> Result<(), Failure> {
    append(
        &receiver.context,
        DENIALS,
        Entry {
            at: coordination::now_epoch(),
            machine: receiver.machine.clone(),
            route: route.into(),
            step: "ingress".into(),
            operation: None,
            nonce: None,
            direction: None,
            result: Some(code.into()),
            cause: None,
            evidence: None,
            complete_scan_children: None,
        },
    )
}

// The authenticated H is a canonical UUID. Keep a global bound on the
// number of audit documents, including interrupted first preparations.
fn change(
    receiver: &Receiver,
    r: &wire::Request,
    update: impl FnOnce(&mut Vec<Entry>) -> Result<bool, Failure>,
) -> Result<(), Failure> {
    let ctx = &receiver.context;
    let _lock =
        coordination::lock_private_store(ctx, "handover-audit.lock").map_err(|_| failed())?;
    let dir = ctx.state_dir.join(PAIRS);
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Ok(()) => File::open(&ctx.state_dir)
            .and_then(|f| f.sync_all())
            .map_err(|_| failed())?,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        _ => return Err(failed()),
    }
    let m = fs::symlink_metadata(&dir).map_err(|_| failed())?;
    // SAFETY: geteuid has no preconditions.
    if !m.is_dir() || m.uid() != unsafe { libc::geteuid() } || m.mode() & 0o077 != 0 {
        return Err(failed());
    }
    let path = dir.join(&r.op.handover_id);
    let mut entries: Vec<Entry> = load(&path, AUDIT_BYTES)?;
    let new = entries.is_empty();
    if !update(&mut entries)? {
        return Ok(());
    }
    if new && fs::read_dir(&dir).map_err(|_| failed())?.take(256).count() >= 256 {
        return Err(limit());
    }
    save(&path, AUDIT_BYTES, &entries)
}

pub(super) fn intent(receiver: &Receiver, b: &Binding, r: &wire::Request) -> Result<(), Failure> {
    change(receiver, r, |entries| {
        let entry = Entry::intent(receiver, b, r);
        if entries
            .iter()
            .any(|e| e.same_effect(r) && e.step == entry.step)
        {
            return Ok(false);
        }
        let prepare = matches!(r.step, Step::Prepare);
        let used = entries
            .iter()
            .filter(|e| e.step != "scan" && (e.step == "prepare") == prepare)
            .count();
        // The prepare bank and the decision bank are independent. Reserve
        // terminal fields and the separator even for the very last intent.
        if used >= AUDIT_SLOTS
            || serde_json::to_vec(&entry).map_err(|_| failed())?.len() as u64 + 256 > AUDIT_ENTRY
        {
            return Err(limit());
        }
        entries.push(entry);
        Ok(true)
    })
}

pub(super) fn finish(
    receiver: &Receiver,
    b: &Binding,
    r: &wire::Request,
    result: &Result<Vec<u8>, Failure>,
) -> Result<(), Failure> {
    let mut attempt = Entry::intent(receiver, b, r);
    let state = match result {
        Ok(bytes) => {
            let data = serde_json::from_slice::<Value>(bytes).map_err(|_| failed())?;
            if r.scan && data["data"]["scan_complete"] == true {
                attempt.complete_scan_children = Some(
                    data["data"]["children"]
                        .as_array()
                        .ok_or_else(failed)?
                        .len(),
                );
            }
            if r.scan
                || data["data"].get("predecessor_resumes").is_some()
                || data["data"].get("successor_resumes").is_some()
            {
                attempt.evidence = Some(coordination::digest_bytes(bytes));
            }
            data["data"]["state"]
                .as_str()
                .ok_or_else(failed)?
                .to_owned()
        }
        Err(e) => {
            attempt.cause = e.cause.map(str::to_owned);
            if matches!(e.status, 401 | 403) {
                attempt.operation = None;
            }
            e.code.into()
        }
    };
    attempt.result = Some(state.clone());
    if !matches!(r.step, Step::Observe) || r.scan {
        change(receiver, r, |entries| {
            if r.scan {
                if result.is_err() || entries.iter().any(|e| e.step == "scan" && e.same_effect(r)) {
                    return Ok(false);
                }
                if entries.iter().filter(|e| e.step == "scan").count() >= AUDIT_SLOTS {
                    return Err(limit());
                }
                let mut scan = Entry::intent(receiver, b, r);
                scan.evidence = attempt.evidence.clone();
                scan.complete_scan_children = attempt.complete_scan_children;
                scan.result = Some(state.clone());
                entries.push(scan);
                return Ok(true);
            }
            let before = entries.len();
            let mut changed = false;
            entries.retain_mut(|entry| {
                if !entry.same_effect(r) || entry.result.is_some() {
                    return true;
                }
                let own = entry.nonce.as_deref() == Some(&b.nonce);
                if result.is_err() && own {
                    // An I/O failure may follow publication. Leave its intent
                    // for authenticated readback, including after a restart.
                    return matches!(
                        state.as_str(),
                        "handover-reconcile-required" | "handover-evidence-unavailable"
                    );
                }
                if result.is_ok()
                    && (own
                        || matches!(
                            (entry.step.as_str(), state.as_str()),
                            ("prepare", "prepared" | "aborted" | "committed")
                                | ("commit", "committed")
                                | ("abort", "aborted")
                        ))
                {
                    changed = true;
                    entry.result = Some(state.clone());
                    entry.evidence = attempt.evidence.clone();
                }
                true
            });
            Ok(changed || entries.len() != before)
        })?;
    }
    let log = if attempt.operation.is_none() {
        DENIALS
    } else {
        ROUTINE
    };
    append(&receiver.context, log, attempt)
}
