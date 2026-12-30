//! A Claude `/resume` typed in the provider TUI of a managed session.
use super::*;
use crate::provider_continuity;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;

struct Fixture {
    context: CliContext,
    id: String,
    runtime_id: String,
    tmux: PathBuf,
    tmux_status: Option<crate::tmux_probe_fixture::StatusGuard>,
    _env: [EnvGuard; 6],
    _lock: GlobalStateLock,
    tmp: tempfile::TempDir,
}

fn set_pane(context: &CliContext, id: &str, pane_pid: libc::pid_t) {
    let mut record = load_session_record(context, id).unwrap();
    let launch_id = record.runtime.as_ref().unwrap().launch_id.clone();
    record.extra.insert(
        crate::DELETE_TMUX_IDENTITY_KEY.into(),
        json!({"launch_id": launch_id, "session_id": "$1", "pane_id": "%1", "pane_pid": pane_pid}),
    );
    crate::write_session_record(context, &record).unwrap();
}

/// The hook process reports a provider that belongs to the terminal session
/// of the managed pane. `CLAUDE_PID` names this test process.
fn fixture() -> Fixture {
    fixture_reported_by(Some(std::process::id()))
}

fn fixture_reported_by(provider: Option<u32>) -> Fixture {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, created) = test_session_for_agent(&tmp, AgentKind::Claude);
    let tmux = tmp.path().join("tmux");
    let lock = GlobalStateLock::new();
    let env = [
        match provider {
            Some(pid) => EnvGuard::set(&lock, "CLAUDE_PID", &pid.to_string()),
            None => EnvGuard::remove(&lock, "CLAUDE_PID"),
        },
        EnvGuard::set(&lock, "AGENT_SESSION_TMUX_BIN", tmux.to_str().unwrap()),
        // The launch facts read the ambient Claude endpoint keys, and a
        // custom endpoint refuses an account switch. A developer host
        // carries those keys; this fixture's record has no endpoint, so
        // the inherited values are host state, not the test's subject.
        EnvGuard::remove(&lock, "CLAUDE_CODE_MAX_CONTEXT_TOKENS"),
        EnvGuard::remove(&lock, "ANTHROPIC_BASE_URL"),
        EnvGuard::remove(&lock, "ANTHROPIC_API_KEY"),
        EnvGuard::remove(&lock, "ANTHROPIC_AUTH_TOKEN"),
    ];
    let status = crate::tmux_probe_fixture::install_status(
        &tmux,
        crate::tmux_probe_fixture::Status::Running,
    );
    // SAFETY: getsid only reads this process's own session id.
    set_pane(&context, &created.record.id, unsafe { libc::getsid(0) });
    let record = load_session_record(&context, &created.record.id).unwrap();
    activate_runtime(&context, &record).unwrap();
    Fixture {
        runtime_id: record.runtime.as_ref().unwrap().launch_id.clone(),
        id: record.id.clone(),
        context,
        tmux,
        tmux_status: Some(status),
        _env: env,
        _lock: lock,
        tmp,
    }
}

fn send_start(context: &CliContext, id: &str, runtime_id: &str, source: &str, session_id: &str) {
    let payload = serde_json::to_vec(&json!({
        "hook_event_name": "SessionStart", "source": source, "session_id": session_id
    }))
    .unwrap();
    ingest_provider_hook_input(
        context,
        AgentKind::Claude,
        None,
        ProviderHookInput {
            id,
            runtime_id,
            payload: &payload,
            attention_authority: None,
        },
    )
    .unwrap();
}

impl Fixture {
    fn start(&self, source: &str, session_id: &str) {
        send_start(
            &self.context,
            &self.id,
            &self.runtime_id,
            source,
            session_id,
        );
    }

    fn hashed(&self, session_id: &str) -> String {
        projected_provider_identifier(&self.runtime_id, AgentKind::Claude, "session", session_id)
            .unwrap()
    }

    fn record(&self) -> SessionRecord {
        load_session_record(&self.context, &self.id).unwrap()
    }

    fn conversation(&self) -> String {
        self.record().provider_resume.unwrap().session_id
    }

    /// The published links as `kind from to`.
    fn links(&self) -> Vec<String> {
        let Some(proof) = provider_continuity::projection(&self.record(), "running") else {
            return Vec::new();
        };
        serde_json::to_value(proof).unwrap()["links"]
            .as_array()
            .unwrap()
            .iter()
            .map(|link| {
                let text = |key: &str| link[key].as_str().unwrap().to_string();
                format!(
                    "{} {} {}",
                    text("kind"),
                    text("from_conversation"),
                    text("to_conversation")
                )
            })
            .collect()
    }

    fn switch_view(&self) -> Value {
        self.view()["conversation_switch"].clone()
    }

    fn view(&self) -> Value {
        let view = crate::session_view(
            &self.context,
            &self.record(),
            Some("running".into()),
            Some(&self.tmux),
        );
        serde_json::to_value(view).unwrap()
    }

    fn refused_account_switch(&self) -> CliError {
        crate::session_account::claude_switch(
            &self.context,
            &self.id,
            "synthetic-account",
            &self.runtime_id,
            &self.tmux,
            true,
        )
        .err()
        .expect("the switch must be refused")
    }

    fn account_switch_code(&self) -> String {
        self.refused_account_switch().code().to_string()
    }
}

#[test]
fn an_in_tui_resume_binds_the_resumed_conversation_and_links_it() {
    let session = fixture();
    session.start("resume", "session-2");
    assert_eq!(session.conversation(), "session-2");
    assert_eq!(session.links(), ["clear session-1 session-2"]);
    assert_eq!(
        state_for_view(&session.context, &session.record())
            .unwrap()
            .phase,
        TurnPhase::Waiting
    );
    assert_eq!(session.switch_view(), Value::Null);
}

#[test]
fn a_resume_back_to_the_first_conversation_keeps_a_chain_the_relay_accepts() {
    let session = fixture();
    session.start("clear", "session-2");
    session.start("resume", "session-1");
    assert_eq!(session.conversation(), "session-1");
    assert_eq!(session.links(), ["clear session-2 session-1"]);
}

#[test]
fn the_resume_start_of_a_restart_records_no_link() {
    for hashed in [false, true] {
        let session = fixture();
        let id = if hashed {
            session.hashed("session-1")
        } else {
            "session-1".to_string()
        };
        session.start("resume", &id);
        assert_eq!(session.conversation(), "session-1");
        assert!(session.links().is_empty());
        assert_eq!(session.switch_view(), Value::Null);
        assert_eq!(
            state_for_view(&session.context, &session.record())
                .unwrap()
                .phase,
            TurnPhase::Waiting
        );
    }
}

/// A relaunch kept the conversation that the previous runtime had shown.
#[test]
fn a_followed_switch_ends_the_hint_about_an_unopened_conversation() {
    let hidden =
        projected_provider_identifier("runtime-before", AgentKind::Claude, "session", "session-2")
            .unwrap();
    for shown in ["session-2", hidden.as_str()] {
        let session = fixture();
        let mut record = session.record();
        record
            .extra
            .insert("conversation_not_opened".into(), shown.into());
        crate::write_session_record(&session.context, &record).unwrap();
        let hint = || session.view()["conversation_not_opened"].clone();

        // The resume start of the relaunch names the bound conversation.
        session.start("resume", "session-1");
        assert!(hint().is_object(), "{shown}");
        session.start("resume", "session-2");
        assert_eq!(hint(), Value::Null, "{shown}");
        session.start("clear", "session-3");
        assert_eq!(hint(), Value::Null, "{shown}");
    }
}

#[test]
fn a_nested_claude_process_does_not_move_the_managed_session() {
    let session = fixture();
    // The provider that reports the hook runs outside the pane's terminal
    // session, as `claude --resume` inside a tool call does.
    set_pane(&session.context, &session.id, libc::pid_t::MAX);
    for id in ["session-2".to_string(), session.hashed("session-2")] {
        session.start("resume", &id);
        assert_eq!(session.conversation(), "session-1");
        assert_eq!(session.switch_view(), Value::Null);
    }
}

#[test]
fn a_switch_from_an_unknown_provider_process_is_shown_and_not_followed() {
    let session = fixture_reported_by(None);
    session.start("resume", "session-2");
    assert_eq!(session.conversation(), "session-1");
    assert!(session.links().is_empty());
    let view = session.switch_view();
    assert_eq!(view["reason"], "conversation-rebind-required");
    assert_eq!(view["observed_provider_session_id"], "session-2");
}

#[test]
fn a_hashed_switch_is_shown_and_refuses_an_account_switch() {
    let session = fixture();
    session.start("resume", &session.hashed("session-2"));
    assert_eq!(session.conversation(), "session-1");
    assert!(session.links().is_empty());
    assert_eq!(
        session.switch_view()["reason"],
        "conversation-identity-hidden"
    );
    assert_eq!(
        session.account_switch_code(),
        "conversation-switch-unfollowed"
    );
    // A switch that was queued before stays queued and says why.
    let mut record = session.record();
    record.extra.insert(
        "claude_account_next".into(),
        json!({
            "schema_version": "agent-session.claude-account-next.v1",
            "account": "synthetic-account",
            "revision": 1,
            "state": "queued",
            "updated_at": "2026-12-24T00:00:00Z"
        }),
    );
    crate::write_session_record(&session.context, &record).unwrap();
    crate::session_account::claude_idle::apply_queued(&session.context, &session.id, &session.tmux)
        .unwrap();
    assert_eq!(
        crate::claude_account::queued_blocking_reason(&session.record()).as_deref(),
        Some("conversation_switch_unfollowed")
    );
    // Resuming the bound conversation again ends the mismatch.
    session.start("resume", &session.hashed("session-1"));
    assert_eq!(session.switch_view(), Value::Null);
}

#[test]
fn a_conversation_of_another_live_session_is_shown_as_a_conflict() {
    let session = fixture();
    let mut other = session.record();
    other.id = "activity-other".into();
    other.tmux_session = "activity-other".into();
    other.provider_resume.as_mut().unwrap().session_id = "session-2".into();
    let dir = session_dir(&session.context, &other.id);
    fs::create_dir_all(&dir).unwrap();
    crate::write_session_record(&session.context, &other).unwrap();

    session.start("resume", "session-2");

    assert_eq!(session.conversation(), "session-1");
    assert!(session.links().is_empty());
    let view = session.switch_view();
    assert_eq!(view["reason"], "conversation-live-elsewhere");
    assert_eq!(view["owner_session_id"], "activity-other");
    assert_eq!(view["observed_provider_session_id"], "session-2");
    assert_eq!(
        session.account_switch_code(),
        "conversation-switch-unfollowed"
    );
    let unchanged = load_session_record(&session.context, "activity-other").unwrap();
    assert_eq!(unchanged.provider_resume.unwrap().session_id, "session-2");
    assert!(session.tmp.path().exists());
}

/// `agent-hook` stops a helper that runs longer than two seconds, so the
/// switch must be on disk before the helper waits for the record lock.
#[test]
fn a_switch_is_shown_while_another_operation_holds_the_record_lock() {
    let session = fixture();
    let held = crate::acquire_session_record_lock(&session.context, &session.id).unwrap();
    let hook = std::thread::spawn({
        let (context, id) = (session.context.clone(), session.id.clone());
        let runtime_id = session.runtime_id.clone();
        move || send_start(&context, &id, &runtime_id, "resume", "session-2")
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while session.switch_view() == Value::Null && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let view = session.switch_view();
    let bound = session.conversation();
    drop(held);
    hook.join().unwrap();

    assert_eq!(view["reason"], "conversation-rebind-required");
    assert_eq!(view["observed_provider_session_id"], "session-2");
    assert_eq!(bound, "session-1");
    // With the lock free, the hook that was not stopped follows the switch.
    assert_eq!(session.conversation(), "session-2");
    assert_eq!(session.switch_view(), Value::Null);
}

#[test]
fn a_refusal_on_a_stopped_session_names_the_resume_command() {
    let mut session = fixture();
    session.start("resume", &session.hashed("session-2"));
    session.tmux_status = None;
    session.tmux_status = Some(crate::tmux_probe_fixture::install_status(
        &session.tmux,
        crate::tmux_probe_fixture::Status::Stopped,
    ));
    let refused = session.refused_account_switch();
    assert_eq!(refused.code(), "conversation-switch-unfollowed");
    assert!(refused.message().contains("`agent-session resume`"));
}
