//! Bounded, private lifecycle evidence. Never accepts prompts, account names,
//! capability bytes, provider arguments, terminal output or arbitrary details.
use std::cell::{Cell, RefCell};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::{CliContext, CliError, SessionRecord};
use serde_json::{Value, json};

mod disappearance;
pub(crate) mod failed_close;
pub(crate) mod recovery;
mod refusals;
pub(crate) use refusals::Refusals;
pub(crate) mod writer;

pub(crate) fn identifier(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._:-".contains(&c))
}

pub(crate) fn valid_work_id(s: &str) -> bool {
    identifier(s)
        || (s.len() <= 256 && s.starts_with("github:") && crate::lineage::WorkRef::parse(s).is_ok())
}

const SEGMENT_BYTES: u64 = 256 * 1024;
const RECORD_BYTES: usize = 8192;
thread_local! {
    static SERVE: Cell<Option<&'static str>> = const { Cell::new(None) };
    static ACTIVE: RefCell<Vec<(String, String)>> = const { RefCell::new(Vec::new()) };
}

/// Engine calls made inside an HTTP operation are recorded by its response
/// owner, including validation before engine entry and failures after launch.
pub(crate) struct ServeGuard(Option<&'static str>);
impl ServeGuard {
    pub(crate) fn enter(operation: &'static str) -> Self {
        Self(SERVE.with(|value| value.replace(Some(operation))))
    }
}
impl Drop for ServeGuard {
    fn drop(&mut self) {
        SERVE.with(|value| value.set(self.0));
    }
}

/// Enter an HTTP operation that ends what the archive can read. The archive run
/// comes first, before the operation takes a session lock.
pub(crate) fn archived(
    context: &CliContext,
    id: &str,
    tmux: &Path,
    operation: &'static str,
) -> ServeGuard {
    crate::cli::archive::transition::before(context, id, tmux, "serve");
    ServeGuard::enter(operation)
}

pub(crate) fn attempt<T>(
    context: &CliContext,
    id: &str,
    operation: &str,
    run: impl FnOnce() -> Result<T, CliError>,
) -> Result<T, CliError> {
    attempt_resolved(context, id, operation, run, |_| None)
}

/// Record under the final create identity, without turning a provisional
/// diagnostic target into an explicit session ID.
pub(crate) fn attempt_created(
    context: &CliContext,
    id: &str,
    operation: &str,
    run: impl FnOnce() -> Result<crate::StartView, CliError>,
) -> Result<crate::StartView, CliError> {
    attempt_resolved(context, id, operation, run, |result| match result {
        Ok(view) => Some(view.result.id.clone()),
        Err(error) => error
            .details()
            .and_then(|d| d["session_id"].as_str())
            .map(str::to_owned),
    })
}

fn attempt_resolved<T>(
    context: &CliContext,
    id: &str,
    operation: &str,
    run: impl FnOnce() -> Result<T, CliError>,
    resolve_id: impl FnOnce(&Result<T, CliError>) -> Option<String>,
) -> Result<T, CliError> {
    let before = crate::load_session_record(context, id).ok();
    let id = before.as_ref().map(|r| r.id.as_str()).unwrap_or(id);
    let key = (id.to_string(), operation.to_string());
    let serve_owner = SERVE.with(Cell::get);
    if serve_owner.is_some() || ACTIVE.with(|active| active.borrow().contains(&key)) {
        return run();
    }
    struct ActiveAttempt;
    impl Drop for ActiveAttempt {
        fn drop(&mut self) {
            ACTIVE.with(|active| {
                active.borrow_mut().pop();
            });
        }
    }
    ACTIVE.with(|active| active.borrow_mut().push(key));
    let _active = ActiveAttempt;
    let result = run();
    let resolved = resolve_id(&result);
    let id = resolved.as_deref().unwrap_or(id);
    let before = before.as_ref().filter(|record| record.id == id);
    let after = crate::load_session_record(context, id).ok();
    let error = result.as_ref().err();
    record(
        context,
        failed_close::journal_target(operation, error, before, after.as_ref()),
        id,
        operation,
        if serve_owner.is_some() {
            "serve"
        } else {
            "cli"
        },
        result.as_ref().map(|_| ()),
        None,
    );
    result
}

fn failure_message(error: &CliError) -> String {
    // Only static, audited messages are copied. Dynamic errors can contain
    // provider text, arguments, paths or credentials, and get a fixed summary.
    match error.message() {
        "the prior coordination incarnation is still live"
        | "the prior coordination runtime identity cannot be proven stopped"
        | "broker recovery requires the exact persisted runtime to be running"
        | "session runtime changed before archive"
        | "the account switch stopped the session but could not resume it; the next account is marked failed and can be retried by resuming"
        | "operator retirement requires every stopped-runtime proof to pass"
        | "stopped-runtime proof changed before retirement"
        | "retired broker was replaced before receipt replay"
        | "broker capability is revoked; retry the same retirement request to finish private-file cleanup"
        | "coordination broker is unavailable" => error.message().to_string(),
        _ => "lifecycle operation failed; inspect the returned error code".to_string(),
    }
}

fn proof_step(error: &CliError) -> &'static str {
    if let Some(step) = error
        .details()
        .and_then(|v| v.get("proof_step"))
        .and_then(Value::as_str)
    {
        match step {
            "heartbeat-fresh" => return "heartbeat-fresh",
            "broker-state" => return "broker-state",
            "process-group-probe" => return "process-group-probe",
            "session-selector" => return "session-selector",
            "broker-selector" => return "broker-selector",
            "runtime-identity" => return "runtime-identity",
            "same-boot" => return "same-boot",
            "heartbeat-stale" => return "heartbeat-stale",
            "tmux-target-absent" => return "tmux-target-absent",
            "pane-process-absent" => return "pane-process-absent",
            "process-group-absent" => return "process-group-absent",
            "prior-runtime-boundaries-absent" => return "prior-runtime-boundaries-absent",
            "operations-quiescent" => return "operations-quiescent",
            "claims-unfenced" => return "claims-unfenced",
            "lifecycle-unfenced" => return "lifecycle-unfenced",
            "runtime-stopped-proof" => return "runtime-stopped-proof",
            "capability-present" => return "capability-present",
            _ => {}
        }
    }
    proof_step_for_code(error.code())
}

fn proof_step_for_code(code: &str) -> &'static str {
    match code {
        "session-incarnation-conflict" => "incarnation-fence",
        "coordination-runtime-unverified" => "runtime-stopped-proof",
        "coordination-unauthorized" => "capability-present",
        "coordination-broker-not-lost" | "coordination-broker-lost" => "broker-state",
        "operation-in-progress" | "broker-replacement-grace" => "operation-quiescence",
        "session-termination-failed" => "process-group-probe",
        code if code.ends_with("incarnation-conflict") => "incarnation-fence",
        _ => "operation-validation",
    }
}

pub(crate) fn record(
    context: &CliContext,
    target: Option<&SessionRecord>,
    id: &str,
    operation: &str,
    caller: &str,
    result: Result<(), &CliError>,
    exit: Option<Value>,
) {
    record_with_caller(
        context,
        target,
        id,
        operation,
        Caller::Other(caller),
        result,
        exit,
    );
}

pub(crate) enum Caller<'a> {
    Other(&'a str),
    Serve {
        edge: Option<String>,
        end: Option<String>,
    },
    Unauthenticated,
}

fn record_with_caller(
    context: &CliContext,
    target: Option<&SessionRecord>,
    id: &str,
    operation: &str,
    caller: Caller<'_>,
    result: Result<(), &CliError>,
    exit: Option<Value>,
) {
    let id = target.map(|r| r.id.as_str()).unwrap_or(id);
    if crate::validate_id(id).is_err() {
        return;
    }
    let runtime = target.and_then(|r| r.runtime.as_ref());
    let kind = match &caller {
        Caller::Other(kind) => *kind,
        _ => "serve",
    };
    let caller_session = if kind == "cli" {
        crate::non_empty_env("AGENT_SESSION_ID").filter(|id| crate::validate_id(id).is_ok())
    } else {
        None
    };
    let outcome = match result {
        Ok(()) => json!({"ok": true}),
        Err(error) => {
            let mut outcome = json!({"ok": false, "code": error.code(), "message": failure_message(error), "proof_step": proof_step(error)});
            if runtime.is_some()
                && let Some(reason) = failed_close::reason(operation, error)
            {
                outcome["reason"] = json!(reason);
            }
            outcome
        }
    };
    let mut row = json!({
        "schema_version": "agent-session.lifecycle.v1",
        "timestamp": jiff::Timestamp::now().to_string(),
        "operation": operation,
        "caller": {"kind": kind, "session_id": caller_session, "binary_version": env!("CARGO_PKG_VERSION"), "binary_path": std::env::current_exe().ok().map(|p| p.to_string_lossy().into_owned())},
        "session_id": id,
        "session_incarnation": runtime.map(|r| &r.launch_id),
        "session_generation": runtime.map(|r| r.generation),
        "result": outcome,
        "exit": exit,
    });
    let refused = matches!(caller, Caller::Unauthenticated);
    match caller {
        Caller::Serve { edge, end } => {
            row["caller"]["principal"] = json!("machine-operator");
            if let Some(edge) = edge {
                row["caller"]["edge_principal"] = json!(edge);
                if let Some(end) = end {
                    row["caller"]["end_principal"] = json!(end);
                }
            }
        }
        Caller::Unauthenticated => row["caller"]["principal"] = json!("unauthenticated"),
        Caller::Other(_) => {}
    }
    let written = if refused {
        // The dot keeps this fixed directory outside the session ID namespace.
        Journal::lock_dir(context, ".refusals").and_then(|journal| append_locked(&journal, &row))
    } else {
        append(context, id, &row)
    };
    if written.is_err() {
        eprintln!("warning: lifecycle-journal-unavailable");
    }
}

/// Persist the bounded identity failure before a failed startup can remove its
/// session directory. This receipt contains only exact runtime fencing and
/// account-binding metadata; credentials, account names and provider output are
/// never copied.
pub(crate) struct StartupCauseReceipt {
    pub operation: &'static str,
    pub stage: &'static str,
    pub code: &'static str,
    pub binding_state: String,
    pub binding_revision: u64,
    pub retryable: bool,
}

pub(crate) fn record_startup_cause_receipt(
    context: &CliContext,
    record: &SessionRecord,
    receipt: StartupCauseReceipt,
) -> Result<(), CliError> {
    let binding_state = match receipt.binding_state.as_str() {
        "unbound" | "pending" | "bound" | "failed" | "unsupported" => {
            receipt.binding_state.as_str()
        }
        _ => "unknown",
    };
    append_startup_cause(
        context,
        record,
        receipt.code,
        json!({
            "operation": receipt.operation,
            "stage": receipt.stage,
            "code": receipt.code,
            "retryable": receipt.retryable && matches!(receipt.code, "session-record-lock-timeout" | "session-record-lock-busy"),
            "binding_state": binding_state,
            "binding_revision": receipt.binding_revision,
        }),
    )
}

/// Resume replaces the startup files. Snapshot only their allowlisted values
/// and check ownership after reading so a later launch cannot supply the cause.
pub(crate) fn record_restart_exit(context: &CliContext, record: &SessionRecord) {
    let stage = crate::startup_stage_marker(context, record).unwrap_or_else(|| "runtime".into());
    let code = crate::startup_failure_marker(context, record)
        .map(|(code, _)| code)
        .unwrap_or_else(|| crate::stopped_startup_failure_code(&stage).into());
    let Ok(current) = crate::load_session_record(context, &record.id) else {
        return;
    };
    if crate::ensure_same_session_identity(record, &current).is_err() {
        return;
    }
    let cause = json!({"operation": "restart", "stage": stage, "code": code});
    if append_startup_cause(context, record, &code, cause).is_err() {
        eprintln!("warning: lifecycle-journal-unavailable");
    }
}

fn append_startup_cause(
    context: &CliContext,
    record: &SessionRecord,
    code: &str,
    cause: Value,
) -> Result<(), CliError> {
    let runtime = record.runtime.as_ref();
    append(
        context,
        &record.id,
        &json!({
            "schema_version": "agent-session.lifecycle.v1",
            "timestamp": jiff::Timestamp::now().to_string(),
            "operation": "startup-cause",
            "caller": {
                "kind": "controller",
                "session_id": null,
                "binary_version": env!("CARGO_PKG_VERSION"),
                "binary_path": std::env::current_exe().ok().map(|path| path.to_string_lossy().into_owned()),
            },
            "session_id": record.id,
            "session_incarnation": runtime.map(|runtime| &runtime.launch_id),
            "session_generation": runtime.map(|runtime| runtime.generation),
            "result": {
                "ok": false,
                "code": code,
                "message": "lifecycle operation failed; inspect the returned error code",
                "proof_step": proof_step_for_code(code),
                "cause": cause,
            },
            "exit": null,
        }),
    )
}

fn unavailable() -> CliError {
    CliError::runtime(
        "lifecycle-journal-unavailable",
        "lifecycle journal is unavailable or untrusted",
        None,
    )
}
fn private_dir(path: &Path) -> Result<(), CliError> {
    // A concurrent creator may validate the directory as soon as it exists.
    match fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(_) => return Err(unavailable()),
    }
    check_private_dir(path)
}

fn check_private_dir(path: &Path) -> Result<(), CliError> {
    let m = fs::symlink_metadata(path).map_err(|_| unavailable())?;
    if !m.is_dir()
        || m.file_type().is_symlink()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
    {
        return Err(unavailable());
    }
    Ok(())
}
fn open(path: &Path, create: bool) -> Result<File, CliError> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)
        .map_err(|_| unavailable())?;
    let m = file.metadata().map_err(|_| unavailable())?;
    if !m.is_file()
        || m.uid() != unsafe { libc::geteuid() }
        || m.mode() & 0o077 != 0
        || m.nlink() != 1
    {
        return Err(unavailable());
    }
    Ok(file)
}
struct Journal {
    _lock: File,
    dir: PathBuf,
}
impl Journal {
    fn lock(context: &CliContext, id: &str) -> Result<Self, CliError> {
        crate::validate_id(id)?;
        Self::lock_dir(context, id)
    }

    fn lock_dir(context: &CliContext, name: &str) -> Result<Self, CliError> {
        fs::create_dir_all(&context.state_dir).map_err(|_| unavailable())?;
        let root = context.state_dir.join("lifecycle");
        private_dir(&root)?;
        let dir = root.join(name);
        private_dir(&dir)?;
        let lock = open(&dir.join("journal.lock"), true)?;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(unavailable());
        }
        Ok(Self { _lock: lock, dir })
    }
}
/// Fence observations while a newly allocated session is being created.
pub(crate) fn begin_creation(context: &CliContext, target: &SessionRecord) -> Result<(), CliError> {
    let runtime = target.runtime.as_ref().ok_or_else(unavailable)?;
    let journal = Journal::lock(context, &target.id)?;
    nils_common::fs::write_atomic(
        &journal.dir.join("pending-create.json"),
        &serde_json::to_vec(
            &json!({"identity": [runtime.launch_id, runtime.generation], "exit": null}),
        )
        .map_err(|_| unavailable())?,
        0o600,
    )
    .map_err(|_| unavailable())
}

fn append(context: &CliContext, id: &str, row: &Value) -> Result<(), CliError> {
    let journal = Journal::lock(context, id)?;
    let pending_path = journal.dir.join("pending-create.json");
    let identity = json!([row["session_incarnation"], row["session_generation"]]);
    let mut pending = if pending_path.exists() {
        let mut bytes = String::new();
        open(&pending_path, false)?
            .take((RECORD_BYTES * 2) as u64)
            .read_to_string(&mut bytes)
            .map_err(|_| unavailable())?;
        Some(serde_json::from_str::<Value>(&bytes).map_err(|_| unavailable())?)
    } else {
        None
    };
    let matches_pending = pending
        .as_ref()
        .is_some_and(|value| value["identity"] == identity);
    if matches_pending && row["operation"] == "exit-observed" {
        // An explicit wrapper exit is real even if it races the create response.
        // Inventory disappearance during startup is not proof of an exit.
        if row["exit"]["reason"] == "runtime-exited" {
            pending.as_mut().unwrap()["exit"] = row.clone();
            nils_common::fs::write_atomic(
                &pending_path,
                &serde_json::to_vec(&pending).map_err(|_| unavailable())?,
                0o600,
            )
            .map_err(|_| unavailable())?;
        }
        return Ok(());
    }
    append_locked(&journal, row)?;
    if matches_pending
        && matches!(
            row["operation"].as_str(),
            Some("create" | "start" | "import")
        )
    {
        if let Some(exit) = pending
            .as_ref()
            .and_then(|value| value.get("exit"))
            .filter(|exit| !exit.is_null())
        {
            append_locked(&journal, exit)?;
        }
        fs::remove_file(pending_path).map_err(|_| unavailable())?;
    }
    Ok(())
}

fn append_locked(journal: &Journal, row: &Value) -> Result<(), CliError> {
    let path = journal.dir.join("current.jsonl");
    let marker = journal.dir.join("exit-observed.json");
    let exit_identity = json!([row["session_incarnation"], row["session_generation"]]);
    if row["operation"] == "exit-observed" && marker.exists() {
        let mut previous = String::new();
        open(&marker, false)?
            .take(RECORD_BYTES as u64)
            .read_to_string(&mut previous)
            .map_err(|_| unavailable())?;
        if row["exit"]["reason"] == "runtime-disappeared"
            && serde_json::from_str::<Value>(&previous).ok().as_ref() == Some(&exit_identity)
        {
            return Ok(());
        }
    }
    if row["operation"] == "exit-observed" {
        // The session marker can move between runtimes. Deduplicate confirmed
        // exits by launch and generation, even after another report intervenes.
        let id = row["session_id"].as_str().ok_or_else(unavailable)?;
        let history = read_locked(journal, id, 1000)?;
        if matching_exit(&history, &exit_identity)
            .is_some_and(|previous| previous["exit"]["reason"] != "runtime-disappeared")
        {
            return Ok(());
        }
    }
    let mut bytes = serde_json::to_vec(row).map_err(|_| unavailable())?;
    bytes.push(b'\n');
    if bytes.len() > RECORD_BYTES {
        return Err(unavailable());
    }
    let mut file = open(&path, true)?;
    if file.metadata().map_err(|_| unavailable())?.len() + bytes.len() as u64 > SEGMENT_BYTES {
        fs::rename(&path, journal.dir.join("previous.jsonl")).map_err(|_| unavailable())?;
        file = open(&path, true)?;
    }
    use std::io::{Seek, SeekFrom};
    file.seek(SeekFrom::End(0)).map_err(|_| unavailable())?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_data())
        .map_err(|_| unavailable())?;
    if row["operation"] == "exit-observed" {
        nils_common::fs::write_atomic(
            &marker,
            &serde_json::to_vec(&exit_identity).map_err(|_| unavailable())?,
            0o600,
        )
        .map_err(|_| unavailable())?;
    }
    Ok(())
}
pub(crate) fn read(context: &CliContext, id: &str, limit: usize) -> Result<Value, CliError> {
    crate::validate_id(id)?;
    if !context.state_dir.join("lifecycle").join(id).exists() {
        return Ok(json!({"session_id": id, "records": []}));
    }
    let journal = Journal::lock(context, id)?;
    read_locked(&journal, id, limit)
}

fn read_locked(journal: &Journal, id: &str, limit: usize) -> Result<Value, CliError> {
    let mut records = std::collections::VecDeque::new();
    for name in ["previous.jsonl", "current.jsonl"] {
        let path = journal.dir.join(name);
        if !path.exists() {
            continue;
        }
        let file = open(&path, false)?;
        if file.metadata().map_err(|_| unavailable())?.len() > SEGMENT_BYTES {
            return Err(unavailable());
        }
        let mut content = String::new();
        file.take(SEGMENT_BYTES + 1)
            .read_to_string(&mut content)
            .map_err(|_| unavailable())?;
        for line in content.lines() {
            if let Ok(row) = serde_json::from_str::<Value>(line) {
                records.push_back(row);
            }
            if records.len() > limit.min(1000) {
                records.pop_front();
            }
        }
    }
    Ok(json!({"session_id": id, "records": records}))
}

fn matching_exit<'a>(history: &'a Value, identity: &Value) -> Option<&'a Value> {
    history["records"].as_array()?.iter().rev().find(|row| {
        row["operation"] == "exit-observed"
            && row["result"]["ok"] == true
            && row["session_incarnation"] == identity[0]
            && row["session_generation"] == identity[1]
    })
}

/// Return the timestamp of the successful stop observation for this exact
/// runtime generation. It is a conservative inactivity bound when tmux no
/// longer provides window activity.
pub(crate) fn stopped_observed_at(context: &CliContext, target: &SessionRecord) -> Option<String> {
    let runtime = target.runtime.as_ref()?;
    if !context
        .state_dir
        .join("lifecycle")
        .join(&target.id)
        .exists()
    {
        return None;
    }
    let journal = Journal::lock(context, &target.id).ok()?;
    let history = read_locked(&journal, &target.id, 1000).ok()?;
    let identity = json!([runtime.launch_id, runtime.generation]);
    let row = matching_exit(&history, &identity)?;
    let timestamp = row["timestamp"].as_str()?;
    if row["exit"]["reason"] != "runtime-disappeared" {
        return Some(timestamp.to_owned());
    }
    // Only the matching marker makes an inferred disappearance active.
    let marker = disappearance::marker(context, target);
    if !disappearance::marked(&marker, runtime) {
        return None;
    }
    if let Ok(current) = crate::load_session_record(context, &target.id)
        && crate::same_runtime_identity(current.runtime.as_ref(), Some(runtime))
        && let Ok(Some(identity)) = crate::persisted_tmux_runtime_identity(&current)
        && disappearance::pane_status(&current, &identity) == crate::ProcessGroupStatus::Running
    {
        // Keep the audit row. Release only this generation's deduplication
        // marker under the writer lock so a later real exit can be recorded.
        let _ = fs::remove_file(marker);
        return None;
    }
    Some(timestamp.to_owned())
}

pub(crate) fn stopped_activity_snapshot(
    context: &CliContext,
    target: &SessionRecord,
) -> (String, Option<String>) {
    if !observe_stopped(context, target) {
        return ("unknown".to_string(), None);
    }
    ("stopped".to_string(), stopped_observed_at(context, target))
}

#[derive(Clone)]
pub(crate) struct ResponseSessionId(pub(crate) String);

pub(crate) async fn response(
    caller: Caller<'static>,
    context: &CliContext,
    id: &str,
    operation: &str,
    before: Option<SessionRecord>,
    response: axum::response::Response,
) -> axum::response::Response {
    let target_id = response
        .extensions()
        .get::<ResponseSessionId>()
        .map(|id| id.0.clone())
        .unwrap_or_else(|| id.to_owned());
    let error = response
        .extensions()
        .get::<CliError>()
        .cloned()
        .or_else(|| {
            (!response.status().is_success()).then(|| {
                CliError::runtime("serve-operation-failed", "serve operation failed", None)
            })
        });
    let context = context.clone();
    let operation = operation.to_owned();
    let refreshed = tokio::task::spawn_blocking(move || {
        let refreshed = apply_serve_auto_resume_default(&context, &operation, &target_id, &error);
        let target = crate::load_session_record(&context, &target_id).ok();
        record_with_caller(
            &context,
            failed_close::journal_target(
                &operation,
                error.as_ref(),
                before.as_ref(),
                target.as_ref(),
            ),
            &target_id,
            &operation,
            caller,
            error.as_ref().map_or(Ok(()), Err),
            None,
        );
        refreshed
    })
    .await
    .ok()
    .flatten();

    match refreshed {
        Some(view) => with_auto_resume_view(response, view).await,
        None => response,
    }
}

/// Apply the serve auto-resume default to a session that `create` or `import`
/// just made, returning the session's resulting view when the default took
/// effect so the response can report it.
fn apply_serve_auto_resume_default(
    context: &CliContext,
    operation: &str,
    id: &str,
    error: &Option<CliError>,
) -> Option<Value> {
    if error.is_some() || !matches!(operation, "create" | "import") {
        return None;
    }
    let policy = crate::auto_resume::serve_default_policy()?;
    let now = jiff::Timestamp::now().to_string();
    match crate::auto_resume::apply_serve_default(context, id, policy, &now) {
        Ok(true) => {
            let record = crate::load_session_record(context, id).ok()?;
            serde_json::to_value(crate::auto_resume::view_for_record(context, &record)).ok()
        }
        Ok(false) => None,
        Err(err) => {
            eprintln!(
                "warning: serve auto-resume default was not applied: {}",
                err.code()
            );
            None
        }
    }
}

/// Replace `data.session.auto_resume` in a JSON envelope response so the body
/// agrees with an immediate `GET` of the same session.
async fn with_auto_resume_view(
    response: axum::response::Response,
    view: Value,
) -> axum::response::Response {
    const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, MAX_BODY_BYTES).await else {
        return axum::response::Response::builder()
            .status(axum::http::StatusCode::INTERNAL_SERVER_ERROR)
            .body(axum::body::Body::empty())
            .unwrap_or_default();
    };
    let mut document: Value = match serde_json::from_slice(&bytes) {
        Ok(document) => document,
        Err(_) => {
            return axum::response::Response::from_parts(parts, axum::body::Body::from(bytes));
        }
    };
    let Some(slot) = document.pointer_mut("/data/session/auto_resume") else {
        return axum::response::Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    *slot = view;
    let Ok(rewritten) = serde_json::to_vec(&document) else {
        return axum::response::Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    parts.headers.remove(axum::http::header::CONTENT_LENGTH);
    axum::response::Response::from_parts(parts, axum::body::Body::from(rewritten))
}

/// Inventory and controller probes can observe an external disappearance even
/// when the killed wrapper never got to report its exit status.
/// Return false if the missing tmux target cannot establish a stop.
pub(crate) fn observe_stopped(context: &CliContext, target: &SessionRecord) -> bool {
    let Some(runtime) = target.runtime.as_ref() else {
        return true;
    };
    let identity = match crate::persisted_tmux_runtime_identity(target) {
        Ok(Some(identity)) => identity,
        // A session without a launched pane has no exit to journal.
        Ok(None) => return true,
        Err(_) => return false,
    };
    if disappearance::pane_status(target, &identity) != crate::ProcessGroupStatus::Stopped {
        // A wrapper may already have reported an exit while draining stderr.
        return stopped_observed_at(context, target).is_some();
    }
    if disappearance::marked(&disappearance::marker(context, target), runtime) {
        return true;
    }
    let stopped_by = read(context, &target.id, 1000).ok().and_then(|v| {
        v["records"].as_array().map(|rows| {
            rows.iter().any(|row| {
                row["operation"] == "stop"
                    && matches!(row["caller"]["kind"].as_str(), Some("cli" | "serve"))
                    && row["session_generation"].as_u64() == Some(runtime.generation)
                    && row["result"]["ok"] == true
                    && row["session_incarnation"].as_str()
                        == target.runtime.as_ref().map(|r| r.launch_id.as_str())
            })
        })
    });
    let known = stopped_by == Some(true);
    record(
        context,
        Some(target),
        &target.id,
        "exit-observed",
        "controller",
        Ok(()),
        Some(recovery::observed_exit(context, target, known)),
    );
    true
}

/// Choose a provisional diagnostic target for failures before record creation.
/// The create path retains ownership of the final session ID allocation.
pub(crate) fn start_id(
    context: &CliContext,
    id: Option<&str>,
    agent: crate::AgentKind,
    title: Option<&str>,
) -> Result<String, CliError> {
    if let Some(id) = id {
        return Ok(id.to_string());
    }
    crate::resolve_session_id(
        context,
        None,
        agent,
        &jiff::ZonedDateTime::now()
            .strftime("%Y%m%d-%H%M%S")
            .to_string(),
        title.map(crate::slugify).as_deref(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    fn context(dir: &Path) -> CliContext {
        CliContext {
            state_dir: dir.to_path_buf(),
            host: None,
        }
    }

    #[test]
    fn concurrent_first_creators_always_observe_a_private_journal_directory() {
        let root = tempfile::tempdir().unwrap();
        let paths = (0..32)
            .map(|i| root.path().join(format!("session-{i}")))
            .collect::<Vec<_>>();
        let ready = std::sync::Barrier::new(8);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    // Finish all barrier rounds even if a creator was refused.
                    let mut failures = Vec::new();
                    for path in &paths {
                        ready.wait();
                        if let Err(error) = private_dir(path) {
                            failures.push(error.code().to_string());
                        }
                    }
                    assert_eq!(failures, Vec::<String>::new());
                });
            }
        });
        for path in paths {
            assert_eq!(fs::metadata(path).unwrap().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn existing_permissive_journal_directory_is_refused_without_repair() {
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("lifecycle");
        fs::create_dir(&path).unwrap();
        for mode in [0o750, 0o701] {
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(
                private_dir(&path).unwrap_err().code(),
                "lifecycle-journal-unavailable"
            );
            assert_eq!(fs::metadata(&path).unwrap().mode() & 0o777, mode);
        }
    }

    #[test]
    fn failed_close_journals_only_the_safe_reason_for_the_observed_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        let target: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION,
            "id": "worker", "agent": "claude", "mode": "interactive", "cwd": dir.path(),
            "tmux_session": "fixture", "created_at": "2026-01-01T00:00:00Z",
            "updated_at": "2026-01-01T00:00:00Z", "runtime": {
                "kind": "tmux", "tmux_session": "fixture", "generation": 2,
                "started_at": "2026-01-01T00:00:00Z", "launch_id": "close-launch"
            }
        }))
        .unwrap();
        let error = CliError::runtime(
            "session-termination-failed",
            "private failure message",
            Some(json!({
                "reason": "process-still-running",
                "blocking_processes": [{"command": "private command"}]
            })),
        );
        let same_runtime =
            failed_close::journal_target("archive", Some(&error), Some(&target), Some(&target));
        record(
            &context,
            same_runtime,
            "worker",
            "archive",
            "serve",
            Err(&error),
            None,
        );

        let mut replacement = target.clone();
        replacement.runtime.as_mut().unwrap().generation = 3;
        let superseded =
            failed_close::journal_target("delete", Some(&error), Some(&target), Some(&replacement));
        record(
            &context,
            superseded,
            "worker",
            "delete",
            "cli",
            Err(&error),
            None,
        );

        let result = read(&context, "worker", 2).unwrap();
        let rows = result["records"].as_array().unwrap();
        assert_eq!(rows[0]["session_generation"], 2);
        assert_eq!(rows[0]["result"]["reason"], "process-still-running");
        assert_eq!(rows[1]["session_generation"], Value::Null);
        assert_eq!(rows[1]["result"]["reason"], Value::Null);
        let rendered = result.to_string();
        assert!(!rendered.contains("private failure message"));
        assert!(!rendered.contains("private command"));
    }

    #[test]
    fn observed_disappearance_is_unknown_and_deduplicated_per_runtime() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        let mut target: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION, "id":"observed", "agent":"claude",
            "mode":"interactive", "title":null, "cwd":dir.path(), "tmux_session":"fixture",
            "prompt_file":null, "log_file":null, "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-01T00:00:00Z",
            "runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,"started_at":"2026-01-01T00:00:00Z","launch_id":"old"},
            "delete_tmux_identity":{"launch_id":"old","session_id":"$7","pane_id":"%7","pane_pid":7,"process_group_id":7}
        })).unwrap();
        observe_stopped(&context, &target);
        observe_stopped(&context, &target);
        let stopped_at = stopped_observed_at(&context, &target).expect("stop observation time");
        assert!(stopped_at.parse::<jiff::Timestamp>().is_ok());
        let rows = read(&context, "observed", 10).unwrap();
        assert_eq!(rows["records"].as_array().unwrap().len(), 1);
        assert_eq!(rows["records"][0]["exit"]["reason"], "runtime-disappeared");
        assert_eq!(rows["records"][0]["exit"]["code"], Value::Null);
        assert_eq!(rows["records"][0]["exit"]["signal"], Value::Null);
        assert_eq!(rows["records"][0]["exit"]["stopped_by"], Value::Null);
        target.runtime.as_mut().unwrap().generation = 2;
        record(
            &context,
            Some(&target),
            "observed",
            "stop",
            "cli",
            Ok(()),
            None,
        );
        observe_stopped(&context, &target);
        let rows = read(&context, "observed", 10).unwrap();
        assert_eq!(rows["records"].as_array().unwrap().len(), 3);
        assert_eq!(rows["records"][2]["exit"]["reason"], "runtime-stopped");
    }

    #[tokio::test]
    async fn lifecycle_review_preserves_large_and_non_json_responses() {
        use axum::{
            body::{Body, to_bytes},
            http::StatusCode,
            response::Response,
        };
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        for (id, status, bytes) in [
            ("large", StatusCode::OK, vec![b'x'; 1024 * 1024 + 1]),
            (
                "failed",
                StatusCode::BAD_GATEWAY,
                b"upstream unavailable".to_vec(),
            ),
        ] {
            let original = Response::builder()
                .status(status)
                .header("x-fixture", "retained")
                .body(Body::from(bytes.clone()))
                .unwrap();
            let observed = response(
                Caller::Other("serve"),
                &context,
                id,
                "resume",
                None,
                original,
            )
            .await;
            assert_eq!(observed.status(), status);
            assert_eq!(observed.headers()["x-fixture"], "retained");
            assert_eq!(
                to_bytes(observed.into_body(), usize::MAX)
                    .await
                    .unwrap()
                    .as_ref(),
                bytes
            );
            let rows = read(&context, id, 10).unwrap();
            assert_eq!(rows["records"].as_array().unwrap().len(), 1);
            assert_eq!(rows["records"][0]["result"]["ok"], status.is_success());
        }
        let broken = axum::response::Response::builder()
            .status(StatusCode::OK)
            .body(Body::from_stream(futures_util::stream::iter([Err::<
                Vec<u8>,
                _,
            >(
                std::io::Error::other("fixture body failure"),
            )])))
            .unwrap();
        let observed = response(
            Caller::Other("serve"),
            &context,
            "broken",
            "resume",
            None,
            broken,
        )
        .await;
        assert_eq!(observed.status(), StatusCode::OK);
        assert!(to_bytes(observed.into_body(), usize::MAX).await.is_err());
    }

    #[test]
    fn lifecycle_review_controller_stop_does_not_claim_an_operator_actor() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        let target: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION, "id":"older", "agent":"claude",
            "mode":"interactive", "title":null, "cwd":dir.path(), "tmux_session":"fixture",
            "prompt_file":null, "log_file":null, "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-01T00:00:00Z",
            "runtime":{"kind":"tmux","tmux_session":"fixture","generation":1,"started_at":"2026-01-01T00:00:00Z","launch_id":"older"},
            "delete_tmux_identity":{"launch_id":"older","session_id":"$7","pane_id":"%7","pane_pid":7,"process_group_id":7}
        })).unwrap();
        record(
            &context,
            Some(&target),
            &target.id,
            "stop",
            "controller",
            Ok(()),
            None,
        );
        observe_stopped(&context, &target);
        let rows = read(&context, &target.id, 10).unwrap();
        assert_eq!(rows["records"][1]["exit"]["stopped_by"], Value::Null);
        assert_eq!(rows["records"][1]["exit"]["reason"], "runtime-disappeared");
    }

    #[test]
    fn rotation_bounds_storage_and_preserves_recent_records() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        for sequence in 0..1100 {
            append(
                &context,
                "test-session",
                &json!({"sequence": sequence, "padding": "x".repeat(1024)}),
            )
            .unwrap();
        }
        let rows = read(&context, "test-session", 10).unwrap();
        assert_eq!(rows["records"].as_array().unwrap().len(), 10);
        assert_eq!(rows["records"][9]["sequence"], 1099);
        for name in ["current.jsonl", "previous.jsonl"] {
            assert!(
                fs::metadata(dir.path().join("lifecycle/test-session").join(name))
                    .unwrap()
                    .len()
                    <= SEGMENT_BYTES
            );
        }
    }

    #[test]
    fn concurrent_writers_keep_complete_records() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        // Allocate the private root before exercising concurrent appends.
        Journal::lock(&context, "test-session").unwrap();
        std::thread::scope(|scope| {
            for index in 0..24 {
                let context = &context;
                scope.spawn(move || {
                    append(context, "test-session", &json!({"index": index})).unwrap()
                });
            }
        });
        let rows = read(&context, "test-session", 100).unwrap();
        assert_eq!(rows["records"].as_array().unwrap().len(), 24);
    }

    #[test]
    fn refusal_proofs_are_named_and_untrusted_messages_are_not_retained() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        for (code, step) in [
            ("session-incarnation-conflict", "incarnation-fence"),
            ("coordination-runtime-unverified", "runtime-stopped-proof"),
        ] {
            let cause = CliError::data(
                code,
                "SECRET-PROMPT-TERMINAL-CANARY",
                Some(json!({"secret": "CAPABILITY-CANARY"})),
            );
            let error = attempt(&context, "test-session", "resume", || {
                Err::<(), _>(cause.clone())
            })
            .unwrap_err();
            assert_eq!(error.message(), cause.message());
            let rows = read(&context, "test-session", 1).unwrap();
            assert_eq!(rows["records"][0]["result"]["code"], code);
            assert_eq!(rows["records"][0]["result"]["proof_step"], step);
            assert!(!rows.to_string().contains("CANARY"));
        }
    }

    #[test]
    fn startup_cause_receipt_survives_session_cleanup_and_contains_only_bounded_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        let target: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION, "id":"startup-cause", "agent":"codex",
            "mode":"interactive", "title":null, "cwd":dir.path(), "tmux_session":"fixture",
            "prompt_file":null, "log_file":null, "created_at":"2026-01-01T00:00:00Z", "updated_at":"2026-01-01T00:00:00Z",
            "runtime":{"kind":"tmux","tmux_session":"fixture","generation":4,"started_at":"2026-01-01T00:00:00Z","launch_id":"runtime-fixture"}
        })).unwrap();
        record_startup_cause_receipt(
            &context,
            &target,
            StartupCauseReceipt {
                operation: "thread_start_cancellation",
                stage: "session_authority_cancellation",
                code: "session-record-unavailable",
                binding_state: "pending".to_owned(),
                binding_revision: 8,
                retryable: false,
            },
        )
        .unwrap();
        let session_dir = context.state_dir.join("sessions").join(&target.id);
        fs::create_dir_all(&session_dir).unwrap();
        fs::write(session_dir.join("fixture"), b"session data").unwrap();
        fs::remove_dir_all(&session_dir).unwrap();
        let receipt = read(&context, &target.id, 1).unwrap()["records"][0].clone();
        assert_eq!(receipt["schema_version"], "agent-session.lifecycle.v1");
        assert_eq!(receipt["caller"]["kind"], "controller");
        assert_eq!(receipt["caller"]["session_id"], Value::Null);
        assert!(receipt["caller"]["binary_version"].is_string());
        assert_eq!(receipt["exit"], Value::Null);
        assert_eq!(receipt["result"]["code"], "session-record-unavailable");
        assert_eq!(
            receipt["result"]["message"],
            "lifecycle operation failed; inspect the returned error code"
        );
        assert_eq!(receipt["result"]["proof_step"], "operation-validation");
        assert_eq!(
            receipt["result"]["cause"]["operation"],
            "thread_start_cancellation"
        );
        assert_eq!(
            receipt["result"]["cause"]["stage"],
            "session_authority_cancellation"
        );
        assert_eq!(
            receipt["result"]["cause"]["code"],
            "session-record-unavailable"
        );
        assert_eq!(receipt["result"]["cause"]["binding_state"], "pending");
        assert_eq!(receipt["result"]["cause"]["binding_revision"], 8);
        let text = receipt.to_string();
        assert!(!text.contains("FIXTURE_SECRET"));
        assert!(!text.contains(dir.path().to_str().unwrap()));
    }

    #[test]
    fn nested_delete_has_one_success_record_and_linked_store_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let context = context(dir.path());
        attempt(&context, "test-session", "delete", || {
            attempt(&context, "test-session", "delete", || Ok(()))
        })
        .unwrap();
        assert_eq!(
            read(&context, "test-session", 100).unwrap()["records"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let outside = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("lifecycle/linked-session"))
            .unwrap();
        assert_eq!(
            append(&context, "linked-session", &json!({}))
                .unwrap_err()
                .code(),
            "lifecycle-journal-unavailable"
        );
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}

#[cfg(test)]
mod recovery_tests;
