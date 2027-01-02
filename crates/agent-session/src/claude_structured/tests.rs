//! Exercise the disabled mode below create admission, using the real held
//! launch, private tmux socket, bridge executable and guarded send path.
use crate::agy::turn_tests::{Harness, harness_with};
use crate::structured_runtime::{
    Readiness,
    contract_tests::{self, Fake},
    for_record,
};
use crate::{AgentKind, CliContext, CliError, SessionRecord};
use nils_test_support::EnvGuard;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};

const ID: &str = "stream-contract";
struct Stream(Harness);

impl Stream {
    fn new() -> Self {
        Self(harness_with(include_str!("fake.py")))
    }
    fn launch(&self, id: &str, existing: Option<String>) -> Result<(), CliError> {
        let h = &self.0;
        let context = &h.context;
        let bin = h.provider.clone();
        let mut plan = crate::initial_provider_resume_plan(AgentKind::Claude)?;
        if let Some(existing) = existing {
            plan.provider_resume.as_mut().unwrap().session_id = existing;
        }
        let mut created = crate::create_record(crate::RecordRequest {
            context,
            agent: AgentKind::Claude,
            mode: "interactive",
            coordination_mode: crate::cli::CoordinationMode::Advisory,
            title: None,
            title_state: None,
            explicit_id: Some(id),
            cwd: &h.root,
            prompt: h
                .root
                .join("initial")
                .exists()
                .then_some("fixture-private-initial"),
            log_file_name: None,
            provider_resume: plan.provider_resume.clone(),
            agent_args: vec![],
            agent_bin: Some(crate::display_path(&bin)),
        })?;
        let record = &mut created.record;
        record
            .extra
            .insert("session_mode".into(), json!("structured"));
        let runtime = for_record(record);
        assert!(
            runtime.is_some(),
            "structured Claude must have an exclusive runtime"
        );
        let runtime = runtime.unwrap();
        runtime.configure(context, record, None, &plan)?;
        crate::session_config_dir::local_claude::prepare(context, record)?;
        crate::advance_owned_startup_stage(context, record, "tmux")?;
        let identity = crate::start_interactive_tmux(
            &h.tmux.0,
            &bin,
            AgentKind::Claude,
            &context.state_dir,
            record,
            &plan.launch_args,
            &[],
        )?;
        h.sessions.lock().unwrap().push(id.into());
        crate::persist_launched_tmux_identity(context, record, &identity)?;
        crate::establish_coordination_broker(context, record)?;
        crate::startup::release_held_runtime(
            context,
            record,
            crate::startup::resume_metrics::LaunchKind::Initial,
        )?;
        if let Err(error) = runtime.wait_ready(context, record) {
            // A failed handshake has no published process pair. The bridge
            // writes its refusal only after reaping the child.
            if error.code() != "claude-structured-bridge-unavailable" {
                h.sessions.lock().unwrap().retain(|session| session != id);
            }
            return Err(error);
        }
        crate::write_session_record(context, record)?;
        Ok(())
    }

    fn wait(&self, name: &str) {
        let deadline = Instant::now() + Duration::from_secs(3);
        while !self.0.root.join(name).exists() {
            assert!(Instant::now() < deadline, "missing fixture signal {name}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

impl Fake for Stream {
    const RESTART_REFUSAL: &'static str = "claude-structured-unsupported";
    fn start() -> Self {
        let fake = Self::new();
        fake.launch(ID, None).unwrap();
        fake
    }
    fn refuse_after_claim() -> Self {
        let fake = Self::start();
        let h = &fake.0;
        let path = &h.tmux.0;
        let script = fs::read_to_string(path).unwrap();
        let socket = crate::codex_app_server::private_runtime_dir(&h.context.state_dir)
            .unwrap()
            .join(
                crate::structured_runtime::control::socket_name(&h.context, &fake.record())
                    .unwrap(),
            );
        let quote = |p: &Path| shell_words::quote(p.to_str().unwrap()).into_owned();
        let hook = format!(
            "#!/bin/sh\nfor key in {}/send-key-*.json; do\n if [ -f \"$key\" ] && [ -S {} ]; then mv {} {}.held; fi\ndone\n",
            quote(&crate::session_dir(&h.context, ID)),
            quote(&socket),
            quote(&socket),
            quote(&socket)
        );
        fs::write(h.root.join("original"), &script).unwrap();
        fs::write(path, script.replace("#!/bin/sh\n", &hook)).unwrap();
        fake
    }
    fn recover(&self) {
        let h = &self.0;
        fs::write(&h.tmux.0, fs::read(h.root.join("original")).unwrap()).unwrap();
        let socket = crate::codex_app_server::private_runtime_dir(&h.context.state_dir)
            .unwrap()
            .join(
                crate::structured_runtime::control::socket_name(&h.context, &self.record())
                    .unwrap(),
            );
        fs::rename(socket.with_extension("sock.held"), socket).unwrap();
    }
    fn context(&self) -> &CliContext {
        &self.0.context
    }
    fn record(&self) -> SessionRecord {
        crate::load_session_record(self.context(), ID).unwrap()
    }
    fn tmux(&self) -> &Path {
        &self.0.tmux.0
    }
    fn writes(&self) -> usize {
        fs::read(self.0.root.join("writes"))
            .unwrap_or_default()
            .len()
    }
    fn guarded(&self, key: &str) -> Result<(), CliError> {
        let record = self.record();
        let mut args = crate::send::unguarded_args(
            ID.into(),
            Some("fixture-private-prompt".into()),
            vec![crate::SpecialKey::Enter],
            false,
            self.tmux().to_owned(),
        );
        args.guards = crate::send_guard::GuardArgs {
            require_idle: true,
            require_empty_composer: true,
            expect_runtime: Some(record.runtime.unwrap().launch_id),
            idempotency_key: Some(key.into()),
            ..Default::default()
        };
        crate::send::send_to_session(self.context(), args).map(drop)
    }
    fn withhold_work(&self) {
        self.0.touch("silent")
    }
    fn exit_on_interrupt(&self) {
        self.0.touch("exit")
    }
    fn second_bridge(&self) -> Result<(), CliError> {
        let id = self.record().provider_resume.unwrap().session_id;
        assert!(
            crate::start_resume::conversation_lock(self.context(), AgentKind::Claude, &id).is_err()
        );
        let result = self.launch("second-bridge", Some(id));
        assert_eq!(
            result.as_ref().unwrap_err().code(),
            "session-writer-conflict"
        );
        result
    }
}

#[test]
fn concurrent_admission_and_interrupt() {
    contract_tests::admission::<Stream>()
}
#[test]
fn uncertain_write_after_idle() {
    contract_tests::uncertain::<Stream>()
}
#[test]
fn retry_after_claimed_refusal() {
    contract_tests::retry_after_refusal::<Stream>()
}
#[test]
fn concurrent_retries_after_claimed_refusal() {
    contract_tests::concurrent_retries::<Stream>()
}
#[test]
fn binding_and_writer_exclusion() {
    contract_tests::identity::<Stream>()
}
#[test]
fn provider_exit_in_turn() {
    contract_tests::exit::<Stream>()
}
#[test]
fn unsupported_controls() {
    contract_tests::controls::<Stream>()
}

#[test]
fn child_environment_excludes_inherited_credentials() {
    let fake = Stream::new();
    let _env: Vec<_> = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_ENTRYPOINT",
        "UNLISTED_CANARY",
    ]
    .iter()
    .map(|k| EnvGuard::set(&fake.0.lock, k, "daemon-canary"))
    .collect();
    let _base = EnvGuard::remove(&fake.0.lock, "ANTHROPIC_BASE_URL");
    let tmux = &fake.0.tmux.0;
    let script = fs::read_to_string(tmux).unwrap();
    fs::write(tmux,script.replace("#!/bin/sh\n","#!/bin/sh\nexport ANTHROPIC_API_KEY=server-canary ANTHROPIC_AUTH_TOKEN=server-canary ANTHROPIC_BASE_URL=server-canary\n")).unwrap();
    fake.launch(ID, None).unwrap();
    let names: Vec<String> =
        serde_json::from_slice(&fs::read(fake.0.root.join("names")).unwrap()).unwrap();
    for key in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "CLAUDE_CODE_ENTRYPOINT",
        "UNLISTED_CANARY",
    ] {
        assert!(!names.iter().any(|name| name == key), "{key}");
    }
    for key in [
        "AGENT_SESSION_ID",
        "AGENT_SESSION_RUNTIME_ID",
        "AGENT_SESSION_STATE_DIR",
        "AGENT_SESSION_CAPABILITY_FILE",
        "AGENT_SESSION_CHECKPOINT_FILE",
        "AGENT_SESSION_BIN",
        "AGENT_SESSION_COORDINATION_MODE",
        "TMPDIR",
    ] {
        assert!(names.iter().any(|name| name == key), "{key}");
    }
    let record = fake.record();
    let resume = record.provider_resume.as_ref().unwrap();
    assert!(resume.resume_args.is_empty());
    assert_eq!(resume.capture_method, "claude-stream-json");
    assert_eq!(
        record.runtime.as_ref().unwrap().extra["billing_mode"],
        "subscription"
    );
    for key in ["daemon-canary", "server-canary", "fixture-private"] {
        assert!(!serde_json::to_string(&record).unwrap().contains(key));
    }
    let args = crate::send::unguarded_args(
        ID.into(),
        None,
        vec![crate::SpecialKey::Enter],
        false,
        tmux.clone(),
    );
    assert_eq!(
        crate::send::send_to_session(fake.context(), args)
            .err()
            .unwrap()
            .code(),
        "session-terminal-input-read-only"
    );
    assert_eq!(fake.writes(), 0);
}

#[test]
fn settings_supplied_credentials_are_refused_before_the_first_prompt() {
    for mode in [
        "key",
        "token",
        "helper",
        "url",
        "no-subscription",
        "ambient-url",
    ] {
        let fake = Stream::new();
        fake.0.touch(mode);
        fake.0.touch("initial");
        let _base = (mode == "ambient-url").then(|| {
            EnvGuard::set(
                &fake.0.lock,
                "ANTHROPIC_BASE_URL",
                "https://example.invalid",
            )
        });
        let err = fake.launch(ID, None).unwrap_err();
        assert_eq!(err.code(), "claude-structured-billing-unverified", "{mode}");
        assert_eq!(fake.writes(), 0);
    }
}

#[test]
fn provider_started_turn_does_not_close_the_session() {
    let fake = Stream::new();
    fake.0.touch("background");
    fake.launch(ID, None).unwrap();
    fake.0.wait_phase(ID, "working");
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    assert_eq!(runtime.readiness(fake.context(), &record), Readiness::Busy);
    assert_eq!(
        runtime.interrupt(fake.context(), &record),
        Ok(crate::structured_runtime::turn::Outcome::Completed)
    );
    fake.guarded("later").unwrap();
    assert_eq!(fake.writes(), 1);
}

#[test]
fn success_with_is_error_fails_the_turn() {
    let fake = Stream::start();
    fake.0.touch("failed");
    fake.guarded("first").unwrap();
    let state = fake.0.wait_next_result(ID, &Value::Null);
    assert_eq!(state["last_turn"]["outcome"], "failed");
    assert!(!state.to_string().contains("fixture-private"));
}

#[test]
fn handshake_fails_closed() {
    for (mode, code) in [
        ("old", "provider-cli-unsupported-version"),
        ("timeout", "claude-structured-control-timeout"),
        ("settings-timeout", "claude-structured-control-timeout"),
        ("unsupported", "claude-structured-control-unsupported"),
    ] {
        let fake = Stream::new();
        fake.0.touch(mode);
        fake.0.touch("initial");
        assert_eq!(fake.launch(ID, None).unwrap_err().code(), code, "{mode}");
        assert_eq!(fake.writes(), 0);
    }
}

#[test]
fn permission_is_denied_before_stop() {
    let fake = Stream::start();
    fake.0.touch("permission");
    fake.guarded("first").unwrap();
    fake.wait("denied");
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    let pane =
        crate::capture_visible_pane(fake.tmux(), &format!("{}:0.0", record.tmux_session)).unwrap();
    assert!(!pane.contains("fixture-private"));
    let _lock = crate::acquire_session_record_lock(fake.context(), ID).unwrap();
    crate::stop_session_runtime_locked_unjournaled(
        fake.context(),
        &mut record.clone(),
        fake.tmux(),
    )
    .unwrap();
    assert!(runtime.verify_stopped(&record).is_ok());
    assert!(
        !serde_json::to_string(&fake.record())
            .unwrap()
            .contains("fixture-private")
    );
}

#[test]
fn changed_session_closes_admission() {
    let fake = Stream::start();
    fake.0.touch("clear");
    fake.guarded("first").unwrap();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    let deadline = Instant::now() + Duration::from_secs(3);
    while runtime.readiness(fake.context(), &record) != Readiness::Unobservable {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while crate::live_status(fake.tmux(), &record.tmux_session) == "running" {
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        fake.guarded("later").unwrap_err().code(),
        "claude-structured-session-changed"
    );
    assert_eq!(fake.writes(), 1);
}

#[test]
fn provider_specific_controls_are_isolated() {
    use crate::structured_runtime::Refusal;
    use crate::structured_runtime::control::{self, Request, Response};
    let fake = Stream::start();
    let record = fake.record();
    let extra = &record.runtime.as_ref().unwrap().extra;
    assert!(extra.keys().all(|k| !k.starts_with("agy_")));
    let stream = for_record(&record).unwrap();
    let mut other = record.clone();
    other.agent = "agy".into();
    let acp = for_record(&other).unwrap();
    assert!(crate::agy::runtime::for_record(&record).is_none());
    assert_ne!(stream.transport(), acp.transport());
    for (runtime, foreign) in [(acp, &record), (stream, &other)] {
        assert!(
            runtime
                .send(
                    fake.context(),
                    foreign,
                    "wrong",
                    Duration::from_secs(1),
                    None
                )
                .is_err()
        );
    }
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        for operation in ["reserve_shell","reserve_retirement","clear","ready_worker"] {
            let mut client=control::connect(fake.context(),&record).await.ok().unwrap();
            let mut request=json!({"operation":operation,"binding":client.binding,"conversation_id":client.conversation_id});
            if operation=="reserve_shell"{
                request["device"]=json!(0);
                request["inode"]=json!(0);
            }
            let request:Request=serde_json::from_value(request).unwrap();
            control::write_frame(client.stream.get_mut(),&request).await.unwrap();
            let response:Response=control::read_frame(&mut client.stream,control::CONTROL_LIMIT).await.unwrap();
            assert!(matches!(response,Response::Refused{refusal:Refusal::Unsupported}));
        }
    });
    assert_eq!(fake.writes(), 0);
    fake.guarded("still-idle").unwrap();
}

#[test]
fn terminal_hooks_cannot_own_a_structured_turn() {
    let fake = Stream::start();
    let record = fake.record();
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    let payload=serde_json::to_vec(&json!({"hook_event_name":"UserPromptSubmit",
        "session_id":record.provider_resume.as_ref().unwrap().session_id,"prompt":"fixture-private-hook"})).unwrap();
    assert!(
        !crate::activity::ingest_provider_hook_input(
            fake.context(),
            AgentKind::Claude,
            None,
            crate::activity::ProviderHookInput {
                id: ID,
                runtime_id: runtime,
                payload: &payload,
                attention_authority: None
            }
        )
        .unwrap()
    );
    assert_eq!(
        for_record(&record)
            .unwrap()
            .readiness(fake.context(), &record),
        Readiness::Idle
    );
    fake.0.wait_phase(ID, "waiting");
}

#[test]
fn interrupt_observes_aborted_streaming() {
    let fake = Stream::start();
    fake.0.touch("abort");
    fake.guarded("first").unwrap();
    let record = fake.record();
    assert_eq!(
        for_record(&record)
            .unwrap()
            .interrupt(fake.context(), &record),
        Ok(crate::structured_runtime::turn::Outcome::Interrupted)
    );
    let state = fake.0.wait_next_result(ID, &Value::Null);
    assert_eq!(state["last_turn"]["outcome"], "interrupted");
}

#[test]
fn terminal_exit_and_clear_cannot_write_to_the_bridge_pane() {
    let fake = Stream::start();
    let record = fake.record();
    let marker = fake.0.root.join("terminal-write");
    let tmux = fake.0.tmux.0.clone();
    let script = fs::read_to_string(&tmux).unwrap();
    let hook = format!(
        "#!/bin/sh\ncase \"$1\" in load-buffer|paste-buffer|send-keys) touch {}; exit 1;; esac\n",
        shell_words::quote(marker.to_str().unwrap())
    );
    fs::write(&tmux, script.replace("#!/bin/sh\n", &hook)).unwrap();
    assert!(crate::restart::send_provider_exit(fake.context(), &record, &tmux, None).is_err());
    let err = crate::send::input::send_conversation_input_unlocked(
        fake.context(),
        &record,
        "/clear",
        &tmux,
        None,
        crate::PasteMode::Raw,
    )
    .unwrap_err();
    let crate::send::input::ConversationInputError::Unconfirmed(err) = err else {
        panic!("read-only bridge must refuse before paste");
    };
    assert_eq!(err.code(), "session-terminal-input-read-only");
    assert!(!marker.exists());
    assert_eq!(fake.writes(), 0);
}

#[test]
fn initial_prompt_starts_one_tracked_turn_after_billing() {
    let fake = Stream::new();
    fake.0.touch("initial");
    fake.launch(ID, None).unwrap();
    fake.0.wait_phase(ID, "working");
    assert_eq!(fake.writes(), 1);
    assert_eq!(
        fake.guarded("second").unwrap_err().code(),
        "send-session-not-idle"
    );
    assert_eq!(fake.writes(), 1);
}

#[test]
fn missing_interrupt_receipt_closes_admission() {
    let fake = Stream::start();
    fake.0.touch("interrupt-timeout");
    fake.guarded("first").unwrap();
    let record = fake.record();
    let runtime = for_record(&record).unwrap();
    assert!(runtime.interrupt(fake.context(), &record).is_err());
    assert_eq!(
        runtime.readiness(fake.context(), &record),
        Readiness::Unobservable
    );
    assert_eq!(fake.writes(), 1);
}

#[test]
fn untagged_background_before_start_keeps_claim_unconfirmed() {
    let fake = Stream::start();
    fake.0.touch("background-exit");
    let record = fake.record();
    let result = fake.guarded("queued");
    assert_eq!(
        result.as_ref().err().map(CliError::code),
        Some("send-native-unconfirmed")
    );
    assert_eq!(result.unwrap_err().details().unwrap()["dispatched"], true);
    assert_eq!(
        crate::send_guard::key::check(fake.context(), &record, Some("queued"))
            .unwrap_err()
            .code(),
        "send-idempotency-key-used"
    );
    assert_eq!(fake.writes(), 1);
}

fn interrupt_gap(first: &str, omit_receipt: bool) {
    use crate::structured_runtime::turn::{Outcome, Refusal, SendRefusal};

    let fake = Stream::start();
    fake.0.touch(first);
    if omit_receipt {
        fake.0.touch("omit-receipt");
    }
    fake.guarded("first").unwrap();
    let record = fake.record();
    let context = fake.context();
    let runtime = for_record(&record).unwrap();
    let outcome = std::thread::scope(|scope| {
        let interrupt = scope.spawn(|| runtime.interrupt(context, &record));
        fake.wait("interrupt-half");
        let send = runtime.send(
            context,
            &record,
            "during interrupt",
            Duration::from_secs(3),
            None,
        );
        assert_eq!(send, Err(SendRefusal::Busy));
        assert_eq!(runtime.interrupt(context, &record), Err(Refusal::Busy));
        assert_eq!(runtime.readiness(context, &record), Readiness::Busy);
        assert!(!interrupt.is_finished());
        assert_eq!(fake.writes(), 1);
        fake.0.touch("release");
        interrupt.join().unwrap()
    });
    if omit_receipt {
        assert!(outcome.is_err());
        assert_eq!(runtime.readiness(context, &record), Readiness::Unobservable);
        assert_eq!(fake.writes(), 1);
    } else {
        assert_eq!(outcome, Ok(Outcome::Completed));
        fake.guarded("later").unwrap();
        assert_eq!(fake.writes(), 2);
    }
}

#[test]
fn interrupt_gap_result_before_receipt() {
    interrupt_gap("result-first", false);
}

#[test]
fn interrupt_gap_result_without_receipt() {
    interrupt_gap("result-first", true);
}

#[test]
fn interrupt_gap_receipt_before_result() {
    interrupt_gap("receipt-first", false);
}
