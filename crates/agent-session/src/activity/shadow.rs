use std::fs::{self, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::Path;
use std::process::Command as ProcessCommand;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

use jiff::Timestamp;
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use serde::{Deserialize, Serialize};

use super::{
    CliContext, Confidence, SessionRecord, ShadowObservationView, SourceKind, TurnPhase, TurnState,
    now, session_dir,
};

pub(crate) mod claude_agents;
mod claude_outcome;
mod guarded_idle;
pub(crate) use guarded_idle::{StoppedIdle, sample_claude_idle, stopped_claude_idle};

pub(crate) const SHADOW_FILE: &str = "activity.shadow.json";
const SHADOW_LOCK_FILE: &str = ".activity.shadow.lock";
const SHADOW_VERSION: &str = "terminal-shadow.v1";
const SHADOW_DOCUMENT_VERSION: &str = "agent-session.activity-shadow.v1";
const SEMANTIC_STALE_AFTER_SECONDS: i64 = 5 * 60;
const SAMPLE_INTERVAL_SECONDS: i64 = 15;
const OBSERVER_TIMEOUT: Duration = Duration::from_millis(250);
const OBSERVER_OUTPUT_LIMIT: usize = 16 * 1024;
const CAPTURE_LINES: &str = "-20";
const MAX_CONCURRENT_SAMPLERS: usize = 4;
static ACTIVE_SAMPLERS: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Debug, Deserialize, Serialize)]
struct ShadowDocument {
    schema_version: String,
    runtime_id: String,
    runtime_generation: u64,
    observation: ShadowObservationView,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    activity_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    interrupt_since: Option<String>,
    /// Last conflicting provider observation carried across an inconclusive refresh.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retained_claude_conflict_at: Option<String>,
}

struct ShadowLock(fs::File);

impl Drop for ShadowLock {
    fn drop(&mut self) {
        // SAFETY: flock only observes the valid file descriptor owned by self.
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

struct SamplerPermit;

impl Drop for SamplerPermit {
    fn drop(&mut self) {
        ACTIVE_SAMPLERS.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) fn annotate_for_view(
    context: &CliContext,
    record: &SessionRecord,
    status: &str,
    tmux_bin: &Path,
    mut state: TurnState,
    schedule_sampling: bool,
    window_activity: Option<&str>,
) -> TurnState {
    if crate::claude_structured::is_ours(record) || !eligible(&record.agent, status, &state) {
        state.shadow_observation = None;
        return state;
    }

    let dir = session_dir(context, &record.id);
    let path = dir.join(SHADOW_FILE);
    let sampled_state = state.clone();
    let cached = read_current(&path, record);
    if let Some(cached) = cached.as_ref().filter(|cached| {
        cached
            .activity_revision
            .is_none_or(|revision| revision == state.revision)
    }) {
        state.shadow_observation =
            Some(with_disagreement(cached.observation.clone(), &state.phase));
        project_unavailable(record, cached, &mut state);
        claude_outcome::project(record, cached, &mut state);
        project_interrupt_uncertainty(record, cached, &mut state);
    }
    if cached.as_ref().is_some_and(|cached| {
        is_recent(&cached.observation.observed_at, SAMPLE_INTERVAL_SECONDS)
            || (record.agent == "codex"
                && cached.activity_revision == Some(state.revision)
                && cached.observation.rule_id == "codex_prompt_visible"
                && crate::tmux_inventory::quiet_since_sample(
                    window_activity,
                    &cached.observation.observed_at,
                    Timestamp::now(),
                ))
    }) {
        return state;
    }

    if schedule_sampling {
        schedule_sample(
            context.clone(),
            record.clone(),
            tmux_bin.to_path_buf(),
            sampled_state,
        );
    }
    state
}

/// Activity status and list/stream views expose the same structured uncertainty.
pub(crate) fn project_claude_observation(
    context: &CliContext,
    record: &SessionRecord,
    state: &mut TurnState,
) {
    if record.agent == "claude"
        && let Some(cached) =
            read_current(&session_dir(context, &record.id).join(SHADOW_FILE), record)
    {
        project_unavailable(record, &cached, state);
        claude_outcome::project(record, &cached, state);
    }
}

fn project_unavailable(record: &SessionRecord, cached: &ShadowDocument, state: &mut TurnState) {
    // SessionStart settles the replacement before its first semantic event.
    // An unavailable listing carries no evidence that can supersede that hook.
    let resumed_ready = record
        .runtime
        .as_ref()
        .is_some_and(|runtime| runtime.generation > 1)
        && record.provider_resume.is_some()
        && state.phase == TurnPhase::Waiting
        && state.source.kind == SourceKind::ProviderHook
        && state.source.confidence == Confidence::Authoritative
        && state.source.provider.as_deref() == Some("claude")
        && state.current_turn.is_none()
        && state.semantic_event.is_none();
    if record.agent == "claude"
        && !resumed_ready
        && cached.activity_revision == Some(state.revision)
        && cached.observation.rule_id == "claude_agents_unavailable"
        && is_recent(&cached.observation.observed_at, SAMPLE_INTERVAL_SECONDS * 2)
    {
        state.phase = TurnPhase::Unknown;
        state.diagnostic = Some(super::ActivityDiagnosticView {
            reason: "claude_agents_unavailable".to_string(),
            extra: cached.observation.extra.clone(),
        });
    }
}

/// Only Codex retains sustained interrupt-marker uncertainty. Claude idle
/// cannot identify an interrupted or denied turn (Claude Code 2.1.317).
fn is_interrupt_rule(provider: &str, rule_id: &str) -> bool {
    provider == "codex" && rule_id == "codex_interrupt_marker"
}

fn project_interrupt_uncertainty(
    record: &SessionRecord,
    cached: &ShadowDocument,
    state: &mut TurnState,
) {
    if !is_interrupt_rule(&record.agent, &cached.observation.rule_id)
        || state.phase != TurnPhase::Working
        || cached.activity_revision != Some(state.revision)
        || !is_recent(&cached.observation.observed_at, SAMPLE_INTERVAL_SECONDS * 2)
        || state
            .current_turn
            .as_ref()
            .is_none_or(|turn| turn.attention.is_some())
    {
        return;
    }
    let Some(deadline) = cached
        .interrupt_since
        .as_deref()
        .and_then(|since| since.parse::<Timestamp>().ok())
        .and_then(|since| {
            since
                .checked_add(jiff::SignedDuration::from_secs(SAMPLE_INTERVAL_SECONDS))
                .ok()
        })
    else {
        return;
    };
    if !cached
        .observation
        .observed_at
        .parse::<Timestamp>()
        .is_ok_and(|observed| observed >= deadline)
    {
        return;
    }
    state.phase = TurnPhase::Unknown;
    state.phase_changed_at = deadline.to_string();
    state.source.kind = super::SourceKind::TerminalHeuristic;
    state.source.confidence = super::Confidence::Inferred;
    state.diagnostic = Some(super::ActivityDiagnosticView {
        reason: "interrupted_suspected".to_string(),
        extra: serde_json::Map::new(),
    });
}

fn schedule_sample(
    context: CliContext,
    record: SessionRecord,
    tmux_bin: std::path::PathBuf,
    state: TurnState,
) {
    let Some(permit) = sampler_permit() else {
        return;
    };
    thread::spawn(move || {
        let _permit = permit;
        take_sample(&context, &record, &tmux_bin, &state);
    });
}

/// One sample, stored under the same runtime and revision fences for every
/// caller. A stored sample newer than one sampler interval is reused.
fn take_sample(context: &CliContext, record: &SessionRecord, tmux_bin: &Path, state: &TurnState) {
    let dir = session_dir(context, &record.id);
    let path = dir.join(SHADOW_FILE);
    let Some(_lock) = acquire_shadow_lock(&dir) else {
        return;
    };
    let previous = read_current(&path, record);
    if previous
        .as_ref()
        .is_some_and(|cached| is_recent(&cached.observation.observed_at, SAMPLE_INTERVAL_SECONDS))
    {
        return;
    }
    let mut observation = sample(record, tmux_bin, &state.phase);
    let Ok(current) = crate::load_session_record(context, &record.id) else {
        return;
    };
    let Some(runtime) = current.runtime.as_ref() else {
        return;
    };
    let Some(sampled_runtime) = record.runtime.as_ref() else {
        return;
    };
    if runtime.launch_id != sampled_runtime.launch_id
        || runtime.generation != sampled_runtime.generation
        || current.tmux_session != record.tmux_session
        || super::state_for_view(context, &current)
            .is_none_or(|current| current.revision != state.revision)
    {
        return;
    }
    if observation.rule_id == "claude_agents_idle"
        && let Ok(activity) = super::read_document(&dir.join(super::ACTIVITY_FILE))
        && super::activity_matches_runtime(&activity, &current)
        && activity.state.revision == state.revision
        && !activity.open_tool_calls.is_empty()
        && (activity.pending_completion.as_ref().is_some_and(|pending| {
            pending.event.completion_candidate
                && pending.event.provider_turn_id.is_some()
                && pending.event.provider_turn_id
                    == activity
                        .state
                        .current_turn
                        .as_ref()
                        .and_then(|turn| turn.provider_turn_id.clone())
                && observation
                    .observed_at
                    .parse::<Timestamp>()
                    .ok()
                    .zip(pending.received_at.parse::<Timestamp>().ok())
                    .is_some_and(|(observed, stopped)| observed >= stopped)
        }) || (record.provider_resume.as_ref().map(|r| &r.session_id)
            == current.provider_resume.as_ref().map(|r| &r.session_id)
            && super::claude_completion::idle_after_stop(&activity)
                .is_some_and(|at| super::timestamp_is_later(&observation.observed_at, at))))
    {
        observation.extra.insert(
            "tool_calls_closed".into(),
            serde_json::json!("closed-at-turn-end"),
        );
    }
    let interrupt_since = is_interrupt_rule(&record.agent, &observation.rule_id).then(|| {
        previous
            .as_ref()
            .filter(|previous| {
                previous.activity_revision == Some(state.revision)
                    && previous.observation.rule_id == observation.rule_id
                    && is_recent(
                        &previous.observation.observed_at,
                        SAMPLE_INTERVAL_SECONDS * 2,
                    )
            })
            .and_then(|previous| previous.interrupt_since.clone())
            .unwrap_or_else(|| observation.observed_at.clone())
    });
    let retained_claude_conflict_at = previous
        .as_ref()
        .filter(|previous| {
            record.agent == "claude" && previous.activity_revision == Some(state.revision)
        })
        .and_then(claude_conflict_at)
        .filter(|conflict| {
            !(observation.rule_id == "claude_agents_idle"
                && observation.projection == "waiting"
                && observation
                    .observed_at
                    .parse::<Timestamp>()
                    .is_ok_and(|observed| observed > *conflict))
        })
        .map(|conflict| conflict.to_string());
    let document = ShadowDocument {
        schema_version: SHADOW_DOCUMENT_VERSION.to_string(),
        runtime_id: runtime.launch_id.clone(),
        runtime_generation: runtime.generation,
        observation,
        activity_revision: Some(state.revision),
        interrupt_since,
        retained_claude_conflict_at,
    };
    if let Ok(bytes) = serde_json::to_vec_pretty(&document) {
        let _ = write_atomic(&path, &bytes, SECRET_FILE_MODE);
    }
}

fn sampler_permit() -> Option<SamplerPermit> {
    reserve_sampler(&ACTIVE_SAMPLERS, MAX_CONCURRENT_SAMPLERS).then_some(SamplerPermit)
}

fn reserve_sampler(counter: &AtomicUsize, limit: usize) -> bool {
    counter
        .try_update(Ordering::AcqRel, Ordering::Acquire, |active| {
            (active < limit).then_some(active + 1)
        })
        .is_ok()
}

fn acquire_shadow_lock(dir: &Path) -> Option<ShadowLock> {
    let path = dir.join(SHADOW_LOCK_FILE);
    let file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .mode(SECRET_FILE_MODE)
        .open(&path)
        .ok()?;
    fs::set_permissions(&path, fs::Permissions::from_mode(SECRET_FILE_MODE)).ok()?;
    // SAFETY: flock only observes the valid file descriptor owned by file.
    (unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0)
        .then_some(ShadowLock(file))
}

fn eligible(provider: &str, status: &str, state: &TurnState) -> bool {
    if status != "running" || !matches!(provider, "claude" | "codex") {
        return false;
    }
    if provider == "claude" {
        if state
            .semantic_event
            .as_ref()
            .is_some_and(|event| event.kind == "stop_observed")
        {
            // Completed Stop keeps its original revision-bound idle proof.
            return state.current_turn.is_some();
        }
        // Keep sampling open turns even with approval attention: a manual
        // denial has no result hook. Completed turns retain their Stop proof.
        return state.current_turn.is_some()
            || state.phase == TurnPhase::Unknown
            || state.semantic_event.as_ref().map_or_else(
                || is_older_than(&state.phase_changed_at, SEMANTIC_STALE_AFTER_SECONDS),
                |event| is_older_than(&event.observed_at, SEMANTIC_STALE_AFTER_SECONDS),
            );
    }
    if state.phase == TurnPhase::Working
        && state
            .current_turn
            .as_ref()
            .is_some_and(|turn| turn.attention.is_none())
    {
        return true;
    }
    if state.phase == TurnPhase::Unknown {
        return true;
    }
    state.semantic_event.as_ref().map_or_else(
        || is_older_than(&state.phase_changed_at, SEMANTIC_STALE_AFTER_SECONDS),
        |event| is_older_than(&event.observed_at, SEMANTIC_STALE_AFTER_SECONDS),
    )
}

fn read_current(path: &Path, record: &SessionRecord) -> Option<ShadowDocument> {
    let bytes = fs::read(path).ok()?;
    let document = serde_json::from_slice::<ShadowDocument>(&bytes).ok()?;
    let runtime = record.runtime.as_ref()?;
    (document.schema_version == SHADOW_DOCUMENT_VERSION
        && document.runtime_id == runtime.launch_id
        && document.runtime_generation == runtime.generation
        && (record.agent != "claude"
            || document.observation.observer_version == claude_agents::OBSERVER_VERSION)
        && valid_observation(&document.observation))
    .then_some(document)
}

/// A post-Stop structured idle observation, fenced to this accepted revision.
pub(super) fn completion_observed_at(
    context: &CliContext,
    record: &SessionRecord,
    revision: u64,
    stopped_at: &str,
) -> Option<String> {
    let cached = read_current(&session_dir(context, &record.id).join(SHADOW_FILE), record)?;
    let observed = cached.observation.observed_at.parse::<Timestamp>().ok()?;
    if record.agent != "claude"
        || cached.activity_revision != Some(revision)
        || cached.observation.observer_version != claude_agents::OBSERVER_VERSION
        || cached.observation.rule_id != "claude_agents_idle"
        || cached.observation.projection != "waiting"
        // Post-Stop evidence at this exact revision remains proof after the
        // sampling interval; aging it out would reopen an already completed turn.
        || observed < stopped_at.parse::<Timestamp>().ok()?
        || claude_conflict_at(&cached).is_some_and(|conflict| conflict >= observed)
    {
        return None;
    }
    Some(cached.observation.observed_at)
}

/// A same-revision provider observation can veto elapsed-time inference.
pub(super) fn claude_stop_conflicts(
    context: &CliContext,
    record: &SessionRecord,
    revision: u64,
    stopped: Timestamp,
    at: Timestamp,
) -> bool {
    let path = session_dir(context, &record.id).join(SHADOW_FILE);
    let Some(cached) =
        read_current(&path, record).filter(|cached| cached.activity_revision == Some(revision))
    else {
        return false;
    };
    let Ok(observed) = cached.observation.observed_at.parse::<Timestamp>() else {
        return true;
    };
    observed > at || claude_conflict_at(&cached).is_some_and(|conflict| conflict >= stopped)
}

fn claude_conflict_at(cached: &ShadowDocument) -> Option<Timestamp> {
    let observation = &cached.observation;
    let active = matches!(observation.projection.as_str(), "working" | "needs_input");
    let conflicting = observation
        .extra
        .get(claude_agents::UNAVAILABLE_KEY)
        .and_then(serde_json::Value::as_str)
        == Some(claude_agents::Unavailable::ConflictingEntries.code());
    let retained = cached
        .retained_claude_conflict_at
        .as_deref()
        .and_then(|at| at.parse().ok());
    if active || conflicting {
        retained.max(observation.observed_at.parse().ok())
    } else {
        retained
    }
}

pub(super) fn turn_end_closure_recorded(
    context: &CliContext,
    record: &SessionRecord,
    revision: u64,
) -> bool {
    read_current(&session_dir(context, &record.id).join(SHADOW_FILE), record).is_some_and(
        |cached| {
            cached.activity_revision == Some(revision)
                && cached.observation.extra.get("tool_calls_closed")
                    == Some(&serde_json::json!("closed-at-turn-end"))
        },
    )
}

fn valid_observation(observation: &ShadowObservationView) -> bool {
    matches!(
        observation.observer_version.as_str(),
        SHADOW_VERSION | claude_agents::OBSERVER_VERSION
    ) && matches!(
        observation.projection.as_str(),
        "working" | "needs_input" | "waiting" | "unknown"
    ) && observation.observed_at.parse::<Timestamp>().is_ok()
        && observation.rule_id.len() <= 64
        && observation.rule_id.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

fn is_recent(value: &str, seconds: i64) -> bool {
    !is_older_than(value, seconds)
}

fn is_older_than(value: &str, seconds: i64) -> bool {
    let Ok(observed) = value.parse::<Timestamp>() else {
        return true;
    };
    Timestamp::now()
        .as_second()
        .saturating_sub(observed.as_second())
        >= seconds
}

fn sample(record: &SessionRecord, tmux_bin: &Path, phase: &TurnPhase) -> ShadowObservationView {
    if record.agent == "claude" {
        return match claude_agents::state_for(record) {
            Ok((state, observed_at)) => {
                let mut observation = claude_agents::observation(state, phase);
                observation.observed_at = observed_at;
                observation
            }
            Err(reason) => claude_agents::unavailable_observation(reason),
        };
    }
    // Stamp before reading the pane so later output cannot look already observed.
    let observed_at = now();
    let target = crate::managed_tmux_pane_target(&record.tmux_session);
    let title = command_output(
        tmux_bin,
        &["display-message", "-p", "-t", &target, "#{pane_title}"],
    );
    let bottom = command_output(
        tmux_bin,
        &["capture-pane", "-p", "-t", &target, "-S", CAPTURE_LINES],
    );
    let (projection, rule_id) = match (title, bottom) {
        (Some(title), Some(bottom)) => classify(&record.agent, &title, &bottom),
        _ => ("unknown", "observer_unavailable"),
    };
    ShadowObservationView {
        observer_version: SHADOW_VERSION.to_string(),
        rule_id: rule_id.to_string(),
        observed_at,
        projection: projection.to_string(),
        disagrees: disagrees(phase, projection),
        extra: serde_json::Map::new(),
    }
}

fn command_output(tmux_bin: &Path, args: &[&str]) -> Option<String> {
    let mut command = ProcessCommand::new(tmux_bin);
    command.args(args);
    let output =
        crate::run_output_with_timeout_and_cap(command, OBSERVER_TIMEOUT, OBSERVER_OUTPUT_LIMIT)
            .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).to_string())
}

fn classify<'a>(provider: &str, title: &str, bottom: &str) -> (&'a str, &'a str) {
    let title = title.to_ascii_lowercase();
    let bottom = bottom.to_ascii_lowercase();
    match provider {
        "codex" if title.contains("action required") => {
            ("needs_input", "codex_action_required_title")
        }
        "codex" if bottom.contains("esc to interrupt") => ("working", "codex_working_indicator"),
        "codex" if bottom.contains("conversation interrupted") => {
            ("unknown", "codex_interrupt_marker")
        }
        "codex"
            if bottom.lines().rev().take(3).any(|line| {
                let line = line.trim_start();
                line.starts_with('›') || line.starts_with("> ")
            }) =>
        {
            ("waiting", "codex_prompt_visible")
        }
        "codex" => ("unknown", "codex_unmatched"),
        _ => ("unknown", "provider_unsupported"),
    }
}

pub(super) fn disagrees(phase: &TurnPhase, projection: &str) -> bool {
    match projection {
        "working" => *phase != TurnPhase::Working,
        "needs_input" => *phase != TurnPhase::NeedsInput,
        "waiting" => *phase != TurnPhase::Waiting,
        _ => false,
    }
}

fn with_disagreement(
    mut observation: ShadowObservationView,
    phase: &TurnPhase,
) -> ShadowObservationView {
    observation.disagrees = disagrees(phase, &observation.projection);
    observation
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use serde_json::{Map, json};
    use std::time::Instant;

    fn state(value: serde_json::Value) -> TurnState {
        serde_json::from_value(value).expect("state fixture")
    }

    fn record(id: &str, launch_id: &str, generation: u64) -> SessionRecord {
        serde_json::from_value(json!({
            "schema_version": "agent-session.session.v1",
            "id": id,
            "agent": "codex",
            "mode": "interactive",
            "title": null,
            "cwd": "/tmp",
            "tmux_session": format!("hs-codex-{id}"),
            "prompt_file": null,
            "log_file": null,
            "created_at": "2026-07-10T00:00:00Z",
            "updated_at": "2026-07-10T00:00:00Z",
            "runtime": {
                "kind": "tmux",
                "tmux_session": format!("hs-codex-{id}"),
                "generation": generation,
                "started_at": "2026-07-10T00:00:00Z",
                "launch_id": launch_id
            }
        }))
        .expect("session record")
    }

    fn write_record(context: &CliContext, record: &SessionRecord) {
        let dir = session_dir(context, &record.id);
        fs::create_dir_all(&dir).expect("session dir");
        fs::write(
            dir.join("session.json"),
            serde_json::to_vec_pretty(record).expect("record JSON"),
        )
        .expect("record write");
    }

    fn wait_for_shadow(path: &Path, record: &SessionRecord) -> ShadowDocument {
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(document) = read_current(path, record) {
                return document;
            }
            assert!(Instant::now() < deadline, "shadow sample timed out");
            thread::sleep(Duration::from_millis(10));
        }
    }

    #[test]
    fn codex_prompt_observation_is_reused_only_for_a_proven_quiet_window() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let ago = |seconds: i64| {
            Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_secs(seconds))
                .unwrap()
                .to_string()
        };
        let working = state(json!({
            "schema_version": "agent-session.turn-state.v1", "phase": "working",
            "phase_changed_at": now(), "revision": 10,
            "source": {"kind": "provider_hook", "provider": "codex", "confidence": "observed"},
            "semantic_event": {"kind": "progress", "observed_at": now()},
            "current_turn": {"provider_turn_id": "turn-1", "started_at": now()}
        }));
        let counter = tmp.path().join("captures");
        let tmux = tmp.path().join("fake-tmux");
        fs::write(&tmux, format!(
            "#!/bin/sh\ncase \"$1\" in\n display-message) printf 'Codex\\n' ;;\n capture-pane) printf 'capture\\n' >> {}; printf '› \\n' ;;\nesac\n",
            shell_words::quote(counter.to_str().unwrap()),
        )).unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        // The first start of a new script can be slow. Without arguments it does nothing.
        nils_test_support::cmd::retry_executable_file_busy(|| {
            std::process::Command::new(&tmux).status()
        })
        .unwrap();
        // Each case owns a session so an earlier detached sampler cannot hold
        // the shadow lock of the next case.
        let view = |id: &str, cached_revision: u64, activity: &str| {
            let record = record(id, "launch-a", 1);
            write_record(&context, &record);
            let path = session_dir(&context, &record.id).join(SHADOW_FILE);
            let _ = fs::remove_file(&counter);
            fs::write(
                &path,
                serde_json::to_vec(&json!({
                    "schema_version": SHADOW_DOCUMENT_VERSION, "runtime_id": "launch-a",
                    "runtime_generation": 1, "activity_revision": cached_revision,
                    "observation": {"observer_version": SHADOW_VERSION,
                        "rule_id": "codex_prompt_visible", "observed_at": ago(20),
                        "projection": "waiting", "disagrees": false}
                }))
                .unwrap(),
            )
            .unwrap();
            annotate_for_view(
                &context,
                &record,
                "running",
                &tmux,
                working.clone(),
                true,
                Some(activity),
            );
            let deadline = Instant::now() + Duration::from_millis(400);
            while !counter.exists() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            counter.exists()
        };
        assert!(
            !view("quiet-a", 10, &ago(60)),
            "quiet window must reuse the sample"
        );
        assert!(view("quiet-b", 10, &ago(5)), "newer activity must resample");
        assert!(
            view("quiet-c", 9, &ago(60)),
            "a changed revision must resample"
        );
    }

    #[test]
    fn codex_observation_is_stamped_before_the_tmux_commands_run() {
        // Output arriving while the capture runs must postdate the stamp, so a
        // quiet-window reuse can never treat it as already observed.
        let tmp = tempfile::TempDir::new().unwrap();
        let tmux = tmp.path().join("tmux");
        fs::write(&tmux, "#!/bin/sh\nsleep 0.2\nprintf '› \\n'\n").unwrap();
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
        // Start 0.1 s before a second boundary so the two 0.2 s commands cross it.
        let wait = 1_000_000_000 - i64::from(Timestamp::now().subsec_nanosecond()) - 100_000_000;
        thread::sleep(Duration::from_nanos(wait.rem_euclid(1_000_000_000) as u64));
        let started = Timestamp::now().as_second();
        let observation = sample(&record("stamp", "launch-a", 1), &tmux, &TurnPhase::Waiting);
        let observed = observation.observed_at.parse::<Timestamp>().unwrap();
        assert_eq!(observed.as_second(), started);
    }

    #[test]
    fn codex_interrupt_marker_is_uncertainty_even_with_composer_text() {
        // Codex capture text does not distinguish a renderer placeholder from
        // a draft. Neither can establish a completed or waiting turn.
        for composer in ["", "Describe a task", "draft"] {
            let pane = format!("Conversation interrupted\n› {composer}\n");
            assert_eq!(
                classify("codex", "Codex", &pane),
                ("unknown", "codex_interrupt_marker")
            );
        }
        let idle = "Conversation interrupted\n› \n";
        assert_eq!(
            classify(
                "codex",
                "Codex",
                &format!("Working (10s · esc to interrupt)\n{idle}")
            ),
            ("working", "codex_working_indicator")
        );
        assert_eq!(
            classify("codex", "Action Required", idle),
            ("needs_input", "codex_action_required_title")
        );
        assert_eq!(
            classify("codex", "Codex", "› Describe a task\n"),
            ("waiting", "codex_prompt_visible")
        );
    }

    #[test]
    fn codex_mutable_working_header_wins_over_stale_interrupt_marker() {
        let pane = "Thinking (10s • esc to interrupt)\nConversation interrupted\n› \n";
        assert_eq!(
            classify("codex", "Codex", pane),
            ("working", "codex_working_indicator")
        );
    }

    #[test]
    fn codex_sustained_interrupt_projection_is_turn_and_runtime_fenced() {
        sustained_interrupt_projection_is_turn_and_runtime_fenced("codex");
    }

    fn sustained_interrupt_projection_is_turn_and_runtime_fenced(provider: &str) {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let mut record = record("interrupt", "launch-a", 1);
        record.agent = provider.to_string();
        write_record(&context, &record);
        let working = state(json!({
            "schema_version": "agent-session.turn-state.v1", "phase": "working",
            "phase_changed_at": now(), "revision": 10,
            "source": {"kind": "provider_hook", "provider": provider, "confidence": "observed"},
            "semantic_event": {"kind": "progress", "observed_at": now()},
            "current_turn": {"provider_turn_id": "turn-1", "started_at": now()}
        }));
        let earlier = Timestamp::now()
            .checked_sub(jiff::SignedDuration::from_secs(20))
            .unwrap()
            .to_string();
        let path = session_dir(&context, &record.id).join(SHADOW_FILE);
        let mut cached = json!({
            "schema_version": SHADOW_DOCUMENT_VERSION, "runtime_id": "launch-a", "runtime_generation": 1,
            "activity_revision": 10, "interrupt_since": earlier,
            "observation": {"observer_version": SHADOW_VERSION, "rule_id": format!("{provider}_interrupt_marker"),
                "observed_at": now(), "projection": "unknown", "disagrees": false}
        });
        let view = |state: TurnState, fixture: &serde_json::Value| {
            fs::write(&path, serde_json::to_vec(fixture).unwrap()).unwrap();
            annotate_for_view(
                &context,
                &record,
                "running",
                Path::new("unused-tmux"),
                state,
                false,
                None,
            )
        };
        let uncertain = view(working.clone(), &cached);
        assert_eq!(uncertain.phase, TurnPhase::Unknown);
        assert_eq!(
            uncertain.diagnostic.as_ref().unwrap().reason,
            "interrupted_suspected"
        );
        assert_eq!(uncertain.current_turn, working.current_turn);
        assert_eq!(uncertain.last_turn, working.last_turn);
        assert_eq!(uncertain.revision, working.revision);
        assert_eq!(
            uncertain.source.kind,
            super::super::SourceKind::TerminalHeuristic
        );
        assert_eq!(
            uncertain.source.confidence,
            super::super::Confidence::Inferred
        );
        let mut next_prompt = working.clone();
        next_prompt.revision += 1;
        next_prompt.current_turn.as_mut().unwrap().provider_turn_id = Some("turn-2".to_string());
        assert_eq!(view(next_prompt, &cached).phase, TurnPhase::Working);
        cached["runtime_id"] = json!("old-launch");
        assert_eq!(view(working.clone(), &cached).phase, TurnPhase::Working);
        cached["runtime_id"] = json!("launch-a");
        cached["runtime_generation"] = json!(2);
        assert_eq!(view(working.clone(), &cached).phase, TurnPhase::Working);
        cached["runtime_generation"] = json!(1);
        cached["observation"]["rule_id"] = json!("provider_unsupported");
        assert_eq!(view(working.clone(), &cached).phase, TurnPhase::Working);
        cached["observation"]["rule_id"] = json!(format!("{provider}_interrupt_marker"));
        cached["interrupt_since"] = json!(
            Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_secs(70))
                .unwrap()
                .to_string()
        );
        cached["observation"]["observed_at"] = json!(
            Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_secs(40))
                .unwrap()
                .to_string()
        );
        assert_eq!(view(working.clone(), &cached).phase, TurnPhase::Working);
        cached["observation"]["observed_at"] = json!(now());
        cached["interrupt_since"] = json!(now());
        assert_eq!(view(working.clone(), &cached).phase, TurnPhase::Working);
        cached["interrupt_since"] = json!(earlier);
        let mut attention = working.clone();
        attention.current_turn.as_mut().unwrap().attention = Some(
            serde_json::from_value(json!({
                "kind": "approval", "requested_at": now(), "pending_count": 1,
                "certainty": "conservative"
            }))
            .unwrap(),
        );
        assert_eq!(view(attention, &cached).phase, TurnPhase::Working);
        cached["observation"]["rule_id"] = json!(format!("{provider}_working_indicator"));
        cached["observation"]["projection"] = json!("working");
        assert_eq!(view(working, &cached).phase, TurnPhase::Working);
    }

    #[test]
    fn codex_shadow_writer_sustains_resets_and_throttles_across_revisions() {
        shadow_writer_sustains_resets_and_throttles_across_revisions("codex");
    }

    fn shadow_writer_sustains_resets_and_throttles_across_revisions(provider: &str) {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let mut record = record("writer", "launch-a", 1);
        record.agent = provider.to_string();
        write_record(&context, &record);
        crate::activity::activate_runtime(&context, &record).unwrap();
        let progress = |name: &str| {
            let event: super::super::TurnEvent = serde_json::from_value(json!({
                "schema_version": "agent-session.turn-event.v1", "event_id": name,
                "runtime_id": "launch-a", "provider": provider, "provider_turn_id": name,
                "kind": "progress", "confidence": "observed", "source_kind": "provider_hook"
            }))
            .unwrap();
            crate::activity::ingest_event(&context, &record.id, event).unwrap();
        };
        progress("start");
        let counter = tmp.path().join("captures");
        let tmux = tmp.path().join("fake-tmux");
        fs::write(&tmux, format!(
            "#!/bin/sh\ncase \"$1\" in\n display-message) printf 'Claude\\n' ;;\n capture-pane) printf 'capture\\n' >> {}; printf '%s' {} ;;\nesac\n",
            shell_words::quote(counter.to_str().unwrap()),
            shell_words::quote("Conversation interrupted\n› \n"),
        )).unwrap();
        nils_test_support::make_executable_and_warm(&tmux);
        let path = session_dir(&context, &record.id).join(SHADOW_FILE);
        let collect = || {
            annotate_for_view(
                &context,
                &record,
                "running",
                &tmux,
                crate::activity::state_for_view(&context, &record).unwrap(),
                true,
                None,
            )
        };
        collect();
        let first = wait_for_shadow(&path, &record);
        assert_eq!(
            first.interrupt_since.as_ref(),
            Some(&first.observation.observed_at)
        );
        progress("next-progress");
        collect();
        thread::sleep(Duration::from_millis(80));
        assert_eq!(
            fs::read_to_string(&counter).unwrap().lines().count(),
            1,
            "a newer revision bypassed the sampling throttle"
        );

        let age = |mut document: ShadowDocument, seconds: i64| {
            let deadline = Instant::now() + Duration::from_secs(2);
            let _lock = loop {
                if let Some(lock) = acquire_shadow_lock(&session_dir(&context, &record.id)) {
                    break lock;
                }
                assert!(
                    Instant::now() < deadline,
                    "sampler did not release its lock"
                );
                thread::sleep(Duration::from_millis(10));
            };
            let earlier = Timestamp::now()
                .checked_sub(jiff::SignedDuration::from_secs(seconds))
                .unwrap()
                .to_string();
            document.observation.observed_at = earlier.clone();
            document.interrupt_since = Some(earlier.clone());
            fs::write(&path, serde_json::to_vec(&document).unwrap()).unwrap();
            earlier
        };
        age(first, 20);
        collect();
        let deadline = Instant::now() + Duration::from_secs(2);
        let second = loop {
            let document = read_current(&path, &record).unwrap();
            if is_recent(&document.observation.observed_at, 2) {
                break document;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            second.interrupt_since.as_ref(),
            Some(&second.observation.observed_at),
            "a new hook must reset the sustained window"
        );
        let since = age(second, 20);
        collect();
        let deadline = Instant::now() + Duration::from_secs(2);
        let third = loop {
            let document = read_current(&path, &record).unwrap();
            if is_recent(&document.observation.observed_at, 2) {
                break document;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(third.interrupt_since.as_deref(), Some(since.as_str()));
        let mut state = crate::activity::state_for_view(&context, &record).unwrap();
        project_interrupt_uncertainty(&record, &third, &mut state);
        assert_eq!(state.phase, TurnPhase::Unknown);
        assert_eq!(collect().phase, TurnPhase::Unknown);
        let persisted = crate::activity::state_for_view(&context, &record).unwrap();
        assert_eq!(persisted.phase, TurnPhase::Working);
        assert_eq!(persisted.current_turn, state.current_turn);
        assert_eq!(persisted.last_turn, state.last_turn);
        age(third, 40);
        assert_eq!(
            annotate_for_view(
                &context,
                &record,
                "running",
                &tmux,
                crate::activity::state_for_view(&context, &record).unwrap(),
                false,
                None,
            )
            .phase,
            TurnPhase::Working
        );
        collect();
        let deadline = Instant::now() + Duration::from_secs(2);
        let reset = loop {
            let document = read_current(&path, &record).unwrap();
            if is_recent(&document.observation.observed_at, 2) {
                break document;
            }
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(10));
        };
        assert_eq!(
            reset.interrupt_since.as_ref(),
            Some(&reset.observation.observed_at)
        );
    }

    #[test]
    fn classifier_uses_bounded_rule_ids_without_returning_content() {
        assert_eq!(
            classify("codex", "Action Required", "private prompt"),
            ("needs_input", "codex_action_required_title")
        );
        assert_eq!(
            classify("claude", "Claude", "Working… esc to interrupt"),
            ("unknown", "provider_unsupported")
        );
        assert_eq!(
            classify("codex", "Codex", "unrecognized private output"),
            ("unknown", "codex_unmatched")
        );
    }

    #[test]
    fn exact_semantic_phase_wins_every_shadow_disagreement() {
        assert!(disagrees(&TurnPhase::Working, "waiting"));
        assert!(disagrees(&TurnPhase::NeedsInput, "working"));
        assert!(!disagrees(&TurnPhase::Waiting, "waiting"));
        assert!(!disagrees(&TurnPhase::Working, "unknown"));
    }

    #[test]
    fn sampling_policy_targets_only_uncertain_or_semantically_stale_sessions() {
        let fresh = state(json!({
            "schema_version": "agent-session.turn-state.v1",
            "phase": "working",
            "phase_changed_at": now(),
            "revision": 2,
            "source": {
                "kind": "provider_hook",
                "provider": "codex",
                "confidence": "authoritative"
            },
            "semantic_event": {
                "kind": "progress",
                "observed_at": now()
            }
        }));
        let mut unknown = fresh.clone();
        unknown.phase = TurnPhase::Unknown;
        unknown.semantic_event = None;
        unknown.extra = Map::new();

        assert!(!eligible("codex", "running", &fresh));
        assert!(eligible("codex", "running", &unknown));
        assert!(eligible("claude", "running", &unknown));
        assert!(!eligible("dsh", "running", &unknown));
        assert!(!eligible("codex", "stopped", &unknown));
        let mut completed = fresh.clone();
        completed.phase = TurnPhase::Waiting;
        completed.current_turn = None;
        completed.semantic_event = Some(
            serde_json::from_value(json!({
                "kind":"stop_observed", "observed_at":"2000-01-01T00:00:00Z"
            }))
            .unwrap(),
        );
        assert!(
            !eligible("claude", "running", &completed),
            "a completed Stop must retain its original revision-bound proof"
        );
    }

    #[test]
    fn shadow_sampler_has_a_process_wide_concurrency_cap() {
        let counter = AtomicUsize::new(0);
        for _ in 0..MAX_CONCURRENT_SAMPLERS {
            assert!(reserve_sampler(&counter, MAX_CONCURRENT_SAMPLERS));
        }
        assert!(!reserve_sampler(&counter, MAX_CONCURRENT_SAMPLERS));
    }

    #[test]
    fn shadow_cache_is_bound_to_launch_identity_not_generation_alone() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let path = tmp.path().join(SHADOW_FILE);
        let original = record("same-id", "launch-a", 1);
        let replacement = record("same-id", "launch-b", 1);
        let document = ShadowDocument {
            schema_version: SHADOW_DOCUMENT_VERSION.to_string(),
            runtime_id: "launch-a".to_string(),
            runtime_generation: 1,
            activity_revision: None,
            interrupt_since: None,
            retained_claude_conflict_at: None,
            observation: ShadowObservationView {
                observer_version: SHADOW_VERSION.to_string(),
                rule_id: "codex_prompt_visible".to_string(),
                observed_at: now(),
                projection: "waiting".to_string(),
                disagrees: false,
                extra: Map::new(),
            },
        };
        fs::write(&path, serde_json::to_vec(&document).expect("shadow JSON"))
            .expect("shadow write");

        assert!(read_current(&path, &original).is_some());
        assert!(read_current(&path, &replacement).is_none());
    }

    #[test]
    fn list_and_serve_collectors_own_distinct_shadow_sampling_lifecycles() {
        let tmp = tempfile::TempDir::new().expect("tempdir");
        let context = CliContext {
            state_dir: tmp.path().to_path_buf(),
            host: None,
        };
        let record = record("shadow-integration", "launch-a", 1);
        write_record(&context, &record);
        crate::activity::activate_runtime(&context, &record).expect("activity state");
        let tmux = tmp.path().join("fake-tmux");
        fs::write(
            &tmux,
            format!(
                "#!/bin/sh\ncase \"$1\" in\n  list-windows) printf '%s\\t100\\n' {session} ;;\n  list-panes) printf '%s|100|99|$1|100|%%1|123|0|0\\n' {session} ;;\n  display-message) printf 'Codex\\n' ;;\n  capture-pane) printf '› \\n' ;;\nesac\n",
                session = shell_words::quote(&record.tmux_session),
            ),
        )
        .expect("fake tmux");
        fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).expect("tmux mode");
        let path = session_dir(&context, &record.id).join(SHADOW_FILE);

        let one_shot =
            crate::session_views::list_sessions(&context, Some(&tmux)).expect("one-shot list");
        assert_eq!(one_shot.len(), 1);
        thread::sleep(Duration::from_millis(50));
        assert!(!path.exists(), "one-shot view launched detached sampling");

        let immediate = (crate::session_views::default_session_collector())(&context, &tmux)
            .expect("serve collection");
        assert_eq!(immediate.len(), 1);
        assert!(
            immediate[0]
                .turn_state
                .as_ref()
                .is_some_and(|state| state.shadow_observation.is_none())
        );
        let sampled = wait_for_shadow(&path, &record);
        assert_eq!(sampled.observation.projection, "waiting");
        assert_eq!(sampled.observation.rule_id, "codex_prompt_visible");
        assert_eq!(sampled.runtime_id, "launch-a");
        let cached = (crate::session_views::default_session_collector())(&context, &tmux)
            .expect("cached collection");
        assert!(
            cached[0]
                .turn_state
                .as_ref()
                .and_then(|state| state.shadow_observation.as_ref())
                .is_some_and(|observation| observation.projection == "waiting")
        );
    }
}
