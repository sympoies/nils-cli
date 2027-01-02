use super::*;
use crate::codex_app_server::tests::resume_binding::{
    answer_clear_idle_probe, prepare_clear_runtime,
};
use nils_test_support::{EnvGuard, GlobalStateLock, short_socket_path};
use pretty_assertions::assert_eq;

const CLAUDE_RULE: &str = "────────────────────────────────";
const DRAFT: &str = "synthetic human draft";

#[derive(Clone, Copy, Debug)]
enum Scenario {
    Draft,
    EditAfterPaste,
    VisibleDialog,
    ReportedDialog,
    Unread,
    UnknownMailbox,
    Clean,
}

fn pane(agent: AgentKind, scenario: Scenario) -> String {
    if matches!(scenario, Scenario::VisibleDialog) {
        return match agent {
            AgentKind::Codex => "› 1. Continue\n  2. Cancel\n  enter to confirm\n".into(),
            AgentKind::Claude => {
                "Do you want to proceed?\n❯ 1. Yes\n  2. No\nEsc to cancel\n".into()
            }
            _ => unreachable!(),
        };
    }
    let text = if matches!(scenario, Scenario::Draft) {
        DRAFT
    } else {
        ""
    };
    match agent {
        AgentKind::Codex => format!("› {text}\n\n  synthetic footer\n"),
        AgentKind::Claude => format!("{CLAUDE_RULE}\n❯ {text}\n{CLAUDE_RULE}\n"),
        _ => unreachable!(),
    }
}

fn unread_mail(context: &CliContext, record: &SessionRecord) -> std::path::PathBuf {
    let registry = context.state_dir.join("coordination/registry.json");
    fs::create_dir_all(registry.parent().unwrap()).unwrap();
    write_private_file(
        &registry,
        &serde_json::to_vec(&json!({
            "schema_version": "agent-session.coordination-registry.v1",
            "messages": [{
                "schema_version": "agent-session.message.v1",
                "message_id": "synthetic-message",
                "sender_session_id": "synthetic-sender",
                "sender_incarnation": "synthetic-incarnation",
                "recipient_session_id": record.id,
                "recipient_incarnation": crate::coordination::incarnation(record).unwrap(),
                "state": "unread",
                "revision": 1,
                "reply_depth": 0,
                "created_at": "2026-01-01T00:00:00Z",
                "created_at_epoch": 1767225600,
                "expires_at": "2099-01-01T00:00:00Z",
                "expires_at_epoch": 4070908800_i64,
                "body": "synthetic",
                "body_bytes": 9
            }]
        }))
        .unwrap(),
    )
    .unwrap();
    registry
}

fn install_fixture_tmux(
    tmp: &tempfile::TempDir,
    context: &CliContext,
    record: &SessionRecord,
    tmux: &std::path::Path,
) {
    for (name, value) in [
        ("AGENT_SESSION_ID", record.id.clone()),
        (
            "AGENT_SESSION_STATE_DIR",
            crate::display_path(&context.state_dir),
        ),
        (
            "AGENT_SESSION_RUNTIME_ID",
            record.runtime.as_ref().unwrap().launch_id.clone(),
        ),
    ] {
        fs::write(tmp.path().join(name), format!("{name}={value}\n")).unwrap();
    }
    fs::write(
        tmux,
        r#"#!/bin/sh
root=${0%/*}
case "$1" in
  has-session) printf '.\n' >> "$root/status-probes" ;;
  capture-pane)
    cat "$root/pane"
    case "$*" in *display-message*) cat "$root/cursor" ;; esac ;;
  show-environment)
    while [ "$#" -ge 4 ]; do
      cat "$root/$4"
      shift 4
      [ "$#" -eq 0 ] || shift
    done ;;
  load-buffer)
    if [ -e "$root/fail-paste" ] && grep -q 'Synthetic first prompt' "$4"; then exit 1; fi
    cat "$4" > "$root/buffer" ;;
  paste-buffer)
    text=$(cat "$root/buffer")
    if [ -f "$root/typed" ]; then text="$text$(cat "$root/typed")"; fi
    if grep -q '^›' "$root/pane"; then
      printf '› %s\n\n  synthetic footer\n' "$text" > "$root/pane"
    else
      printf '%s\n❯ %s\n%s\n' '────────────────────────────────' "$text" '────────────────────────────────' > "$root/pane"
    fi ;;
  send-keys)
    # Codex cursor checkpoints for the two-line initial prompt.
    if [ "$4" = -N ]; then
      case "$5 $6" in
        *Left) echo '2 0' ;;
        '23 Right') echo '2 1' ;;
        *Right) echo '13 1' ;;
      esac > "$root/cursor"
      exit
    fi
    printf '%s\n' "$4" >> "$root/keys"
    cat "$root/buffer" >> "$root/submissions"
    printf '\n' >> "$root/submissions"
    ;;
esac
"#,
    )
    .unwrap();
    // The first has-session probe runs inside the idle deadline.
    nils_test_support::make_executable_and_warm(tmux);
}

async fn check_clear(
    agent: AgentKind,
    scenario: Scenario,
    allow_unread_mail: bool,
    refusal: Option<&str>,
) {
    let lock = GlobalStateLock::new();
    let _broker = EnvGuard::remove(&lock, "AGENT_SESSION_CODEX_ACCOUNT_BROKER");
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, mut record, tmux) = tests::fixture(&tmp, agent);
    let (_socket_dir, socket) = short_socket_path("clear-probe.sock");
    let (_proxy, server) = if agent == AgentKind::Codex {
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let proxy = prepare_clear_runtime(&context, &mut record, &socket);
        let server = tokio::spawn(answer_clear_idle_probe(listener, "old-conversation".into()));
        (Some(proxy), Some(server))
    } else {
        (None, None)
    };

    let pane_path = tmp.path().join("pane");
    let pane_before = pane(agent, scenario);
    fs::write(&pane_path, &pane_before).unwrap();
    install_fixture_tmux(&tmp, &context, &record, &tmux);
    if matches!(scenario, Scenario::EditAfterPaste) {
        fs::write(tmp.path().join("typed"), format!(" {DRAFT}")).unwrap();
    }

    let dir = session_dir(&context, &record.id);
    let activity_path = dir.join("activity.json");
    if matches!(scenario, Scenario::ReportedDialog) {
        let mut activity: serde_json::Value =
            serde_json::from_slice(&fs::read(&activity_path).unwrap()).unwrap();
        activity["state"]["phase"] = json!("needs_input");
        write_private_file(&activity_path, &serde_json::to_vec(&activity).unwrap()).unwrap();
    }
    let mut protected = vec![
        dir.join("session.json"),
        dir.join("resume.json"),
        activity_path,
    ];
    let registry = (allow_unread_mail || matches!(scenario, Scenario::Unread))
        .then(|| unread_mail(&context, &record));
    if let Some(path) = &registry {
        if matches!(scenario, Scenario::UnknownMailbox) {
            write_private_file(path, b"invalid registry").unwrap();
        }
        protected.push(path.clone());
    }
    let registry_before = registry.as_ref().map(|path| fs::read(path).unwrap());
    let before: Vec<_> = protected
        .iter()
        .map(|path| fs::read(path).unwrap())
        .collect();
    let activity_before = activity::controller_state_for_record(&context, &record).unwrap();

    let _fixture = crate::restart::test_control::install_events(tmp.path());
    let observer = refusal.is_none().then(|| {
        let record = record.clone();
        let keys = tmp.path().join("keys");
        crate::restart::test_control::on(
            &context,
            crate::restart::test_control::Phase::ClearSubmitted,
            "",
            move |context, _| {
                assert_eq!(fs::read_to_string(keys).unwrap(), "Enter\n");
                observe_native(context, &record, "new-conversation").unwrap();
            },
        )
    });
    let command_context = context.clone();
    let id = record.id.clone();
    let result = tokio::task::spawn_blocking(move || {
        operation(
            &command_context,
            ConversationArgs {
                id,
                expect_idle: true,
                timeout: 1,
                tmux_bin: Some(tmux),
                format: crate::OutputFormat::Json,
            },
            Operation::Clear(ClearOptions {
                allow_unread_mail,
                ..Default::default()
            }),
        )
    })
    .await
    .unwrap();
    if let Some(server) = server {
        if !server.is_finished() {
            server.abort();
        }
        let _ = server.await;
    }
    if let Some(observer) = observer {
        observer.join().unwrap();
    }

    if let Some(code) = refusal {
        assert_eq!(
            result.as_ref().err().map(CliError::code),
            Some(code),
            "{agent:?} {scenario:?}: {result:?}"
        );
        if matches!(scenario, Scenario::EditAfterPaste) {
            let slash = if agent == AgentKind::Claude {
                "/clear"
            } else {
                "/new"
            };
            assert_eq!(
                fs::read_to_string(&pane_path).unwrap(),
                pane(agent, Scenario::Draft).replace(DRAFT, &format!("{slash} {DRAFT}"))
            );
            let receipt = &result.as_ref().unwrap_err().details().unwrap()["receipt"];
            assert_eq!(receipt["outcome"], "refused");
            assert!(receipt["clear_submitted_at"].is_null());
        } else {
            assert_eq!(fs::read_to_string(&pane_path).unwrap(), pane_before);
            assert!(!tmp.path().join("buffer").exists());
        }
        assert!(!tmp.path().join("keys").exists());
        assert!(live(&context, &record).unwrap().is_none());
        for (path, bytes) in protected.iter().zip(before) {
            assert_eq!(fs::read(path).unwrap(), bytes, "{path:?}");
        }
        assert_eq!(
            activity::controller_state_for_record(&context, &record).unwrap(),
            activity_before,
        );
        if !matches!(scenario, Scenario::ReportedDialog) {
            activity::refuse_if_blocked(&context, &record, "resolve the provider prompt").unwrap();
        }
    } else {
        let result = result.unwrap();
        assert_eq!(result.new_provider_session_id, "new-conversation");
        assert_eq!(
            serde_json::to_value(&result.receipt).unwrap()["idle_diagnostic"],
            serde_json::Value::Null
        );
        if let Some((registry, before)) = registry.zip(registry_before) {
            assert_eq!(fs::read(registry).unwrap(), before);
        }
        let slash_command = if agent == AgentKind::Codex {
            "/new"
        } else {
            "/clear"
        };
        assert_eq!(
            fs::read_to_string(tmp.path().join("buffer")).unwrap(),
            slash_command
        );
    }
}

#[tokio::test]
async fn clear_admission_preserves_text_typed_after_native_command_paste() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(
            agent,
            Scenario::EditAfterPaste,
            false,
            Some("send-composer-mismatch"),
        )
        .await;
    }
}

#[tokio::test]
async fn clear_admission_refuses_human_drafts() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(
            agent,
            Scenario::Draft,
            false,
            Some("send-composer-not-empty"),
        )
        .await;
    }
}

#[tokio::test]
async fn clear_admission_refuses_visible_dialogs_before_reporting() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(
            agent,
            Scenario::VisibleDialog,
            false,
            Some("send-composer-unobservable"),
        )
        .await;
    }
}

#[tokio::test]
async fn clear_admission_refuses_reported_dialogs() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(
            agent,
            Scenario::ReportedDialog,
            false,
            Some("agent-blocked"),
        )
        .await;
    }
}

#[tokio::test]
async fn clear_admission_refuses_unread_mail() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(
            agent,
            Scenario::Unread,
            false,
            Some("session-mailbox-not-empty"),
        )
        .await;
    }
}

#[tokio::test]
async fn clear_admission_accepts_clean_session() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(agent, Scenario::Clean, false, None).await;
    }
}

#[tokio::test]
async fn clear_admission_override_preserves_unread_mail() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_clear(agent, Scenario::Unread, true, None).await;
    }
}

#[tokio::test]
async fn clear_admission_override_still_refuses_unsafe_sessions() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        for (scenario, code) in [
            (Scenario::Draft, "send-composer-not-empty"),
            (Scenario::VisibleDialog, "send-composer-unobservable"),
            (Scenario::ReportedDialog, "agent-blocked"),
            (Scenario::UnknownMailbox, "session-mailbox-unknown"),
        ] {
            check_clear(agent, scenario, true, Some(code)).await;
        }
    }
}

#[derive(Clone, Copy)]
enum InitialPrompt {
    Draft,
    Confirmed,
    /// The conversation is confirmed but the pasted prompt never reaches the provider.
    PasteFails,
    Unconfirmed,
    NeverIdle,
}

async fn check_initial_prompt(agent: AgentKind, scenario: InitialPrompt) {
    let lock = GlobalStateLock::new();
    let _broker = EnvGuard::remove(&lock, "AGENT_SESSION_CODEX_ACCOUNT_BROKER");
    let tmp = tempfile::TempDir::new().unwrap();
    let confirms = matches!(
        scenario,
        InitialPrompt::Confirmed | InitialPrompt::PasteFails
    );
    let (context, mut record, tmux) = tests::fixture(&tmp, agent);
    let _claude = (agent == AgentKind::Claude).then(|| {
        let bin = tmp.path().join("fake-claude");
        fs::write(
            &bin,
            "#!/bin/sh\n[ \"$*\" = 'agents --json' ] || exit 42\nexec cat \"${0%/*}/claude-agents.json\"\n",
        )
        .unwrap();
        nils_test_support::make_executable_and_warm(&bin);
        let status = if matches!(scenario, InitialPrompt::NeverIdle) {
            "busy"
        } else {
            "idle"
        };
        fs::write(
            tmp.path().join("claude-agents.json"),
            json!([{"sessionId": "old-conversation", "status": status}]).to_string(),
        )
        .unwrap();
        EnvGuard::set(&lock, "AGENT_SESSION_CLAUDE_BIN", bin.to_str().unwrap())
    });
    let (_socket_dir, socket) = short_socket_path("initial-prompt.sock");
    let (_proxy, server) = if agent == AgentKind::Codex {
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let proxy = prepare_clear_runtime(&context, &mut record, &socket);
        let server = tokio::spawn(answer_clear_idle_probe(listener, "old-conversation".into()));
        (Some(proxy), Some(server))
    } else {
        (None, None)
    };

    const PROMPT: &str = "Synthetic first prompt\nSecond line";
    let prompt = tmp.path().join("prompt.txt");
    // Editors end a file with a newline; the provider records the prompt without it,
    // so the sent text and both receipts cover the trimmed prompt (#4560).
    fs::write(&prompt, format!("{PROMPT}\n")).unwrap();
    fs::write(tmp.path().join("cursor"), "13 1\n").unwrap();
    install_fixture_tmux(&tmp, &context, &record, &tmux);
    let pane_before = pane(
        agent,
        if matches!(scenario, InitialPrompt::Draft) {
            Scenario::Draft
        } else {
            Scenario::Clean
        },
    );
    let pane_file = tmp.path().join("pane");
    fs::write(&pane_file, &pane_before).unwrap();
    unread_mail(&context, &record);
    let activity_path = session_dir(&context, &record.id).join("activity.json");
    let waiting = fs::read(&activity_path).unwrap();
    // Keep Claude's hook projection idle in its timeout case. Only the
    // shared native probe can then detect that the exact conversation is busy.
    if confirms || (agent == AgentKind::Codex && matches!(scenario, InitialPrompt::NeverIdle)) {
        let mut working: serde_json::Value = serde_json::from_slice(&waiting).unwrap();
        working["state"]["phase"] = json!("working");
        write_private_file(&activity_path, &serde_json::to_vec(&working).unwrap()).unwrap();
    }
    let submissions = tmp.path().join("submissions");
    let slash = if agent == AgentKind::Claude {
        "/clear"
    } else {
        "/new"
    };
    if matches!(scenario, InitialPrompt::PasteFails) {
        fs::write(tmp.path().join("fail-paste"), "").unwrap();
    }
    const OBSERVER_WAIT: Duration = Duration::from_secs(30);
    let observer = confirms.then(|| {
        let context = context.clone();
        let record = record.clone();
        let submissions = submissions.clone();
        let pane_file = pane_file.clone();
        let pane_before = pane_before.clone();
        let probes = tmp.path().join("status-probes");
        thread::spawn(move || {
            // Each transition is driven by observed state. Bound a stuck fixture
            // without assuming that the command has already started.
            let deadline = Instant::now() + OBSERVER_WAIT;
            loop {
                assert!(Instant::now() < deadline, "expected two status probes");
                if fs::read_to_string(&probes).is_ok_and(|calls| calls.lines().count() >= 2) {
                    assert!(
                        !submissions.exists(),
                        "working session was not yet safe to clear"
                    );
                    assert!(
                        coordination::wake_deferral::active(
                            &context,
                            &record.id,
                            &coordination::incarnation(&record).unwrap(),
                        ),
                        "mailbox wakes must be deferred while the clear waits for idle"
                    );
                    write_private_file(&activity_path, &waiting).unwrap();
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            let deadline = Instant::now() + OBSERVER_WAIT;
            loop {
                assert!(Instant::now() < deadline, "expected the native clear");
                if fs::read_to_string(&submissions).is_ok_and(|value| value == format!("{slash}\n"))
                {
                    let incarnation = coordination::incarnation(&record).unwrap();
                    let mut quiescence = coordination::lock_session_quiescence_observational(
                        &context,
                        &record.id,
                        &incarnation,
                    )
                    .unwrap();
                    // This fake receiver has no real broker. Hold all other
                    // wake predicates constant to test the actual input fence.
                    quiescence.broker_authoritative = true;
                    assert_eq!(quiescence.notification_block(false), Some("clear-fenced"));
                    drop(quiescence);
                    assert_eq!(
                        ensure_input_available(&context, &record)
                            .unwrap_err()
                            .code(),
                        "conversation-clear-in-progress",
                    );
                    fs::write(&pane_file, &pane_before).unwrap();
                    observe_native(&context, &record, "new-conversation").unwrap();
                    let deadline = Instant::now() + OBSERVER_WAIT;
                    while Instant::now() < deadline {
                        let mut quiescence = coordination::lock_session_quiescence_observational(
                            &context,
                            &record.id,
                            &incarnation,
                        )
                        .unwrap();
                        quiescence.broker_authoritative = true;
                        if quiescence.notification_block(false).is_none() {
                            assert_eq!(
                                fs::read_to_string(&submissions).unwrap(),
                                if matches!(scenario, InitialPrompt::PasteFails) {
                                    format!("{slash}\n")
                                } else {
                                    format!("{slash}\n{PROMPT}\n")
                                }
                            );
                            return;
                        }
                        drop(quiescence);
                        thread::sleep(Duration::from_millis(10));
                    }
                    panic!("mailbox wake remained fenced after clear");
                }
                thread::sleep(Duration::from_millis(10));
            }
        })
    });
    let observer_wait = OBSERVER_WAIT.as_secs().to_string();
    let args = [
        "agent-session",
        "clear",
        &record.id,
        "--state-dir",
        context.state_dir.to_str().unwrap(),
        "--tmux-bin",
        tmux.to_str().unwrap(),
        // The confirmation cases wait for the observer to publish both changes.
        // Keep short deadlines for the refusal and timeout scenarios.
        "--wait-idle",
        if confirms { &observer_wait } else { "2" },
        "--timeout",
        if confirms { &observer_wait } else { "1" },
        "--initial-prompt-file",
        prompt.to_str().unwrap(),
        "--format",
        "json",
    ]
    .map(str::to_owned);
    let result = tokio::task::spawn_blocking(move || crate::run_with_args(args))
        .await
        .unwrap();
    if let Some(server) = server {
        server.abort();
        let _ = server.await;
    }
    if let Some(observer) = observer {
        observer.join().unwrap();
    }
    assert!(
        !coordination::wake_deferral::active(
            &context,
            &record.id,
            &coordination::incarnation(&record).unwrap(),
        ),
        "the deferral must end with the clear, whatever its outcome"
    );
    if matches!(scenario, InitialPrompt::Draft | InitialPrompt::NeverIdle) {
        assert_eq!(
            result, 1,
            "clear must refuse at runtime, not at CLI parsing"
        );
        assert_eq!(fs::read_to_string(&pane_file).unwrap(), pane_before);
        assert!(!submissions.exists());
    } else {
        let expected = if matches!(scenario, InitialPrompt::Confirmed) {
            format!("{slash}\n{PROMPT}\n")
        } else {
            format!("{slash}\n")
        };
        assert_eq!(
            fs::read_to_string(&submissions).unwrap_or_default(),
            expected,
            "only the native clear and, after confirmation, exactly one first prompt may be submitted"
        );
        assert_eq!(
            result,
            i32::from(matches!(
                scenario,
                InitialPrompt::Unconfirmed | InitialPrompt::PasteFails
            ))
        );
    }

    let dir = session_dir(&context, &record.id).join("clear-receipts");
    let paths: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    assert_eq!(paths.len(), 1);
    let raw = fs::read_to_string(&paths[0]).unwrap();
    let receipt: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert!(!raw.contains("Synthetic first prompt"));
    assert_eq!(
        receipt["session_incarnation"],
        coordination::incarnation(&record).unwrap()
    );
    assert_eq!(
        receipt["prompt_sha256"],
        coordination::digest_bytes(PROMPT.as_bytes())
    );
    match scenario {
        InitialPrompt::Draft => assert_eq!(receipt["error_code"], "send-composer-not-empty"),
        InitialPrompt::Confirmed => {
            assert_eq!(receipt["new_provider_session_id"], "new-conversation");
            assert_eq!(receipt["prompt_sent"], true);
            let card: serde_json::Value = serde_json::from_slice(
                &fs::read(
                    session_dir(&context, &record.id).join("clear-cards/new-conversation.json"),
                )
                .unwrap(),
            )
            .unwrap();
            assert_eq!(
                card["sha256"],
                crate::send::claude_notice::sha256(PROMPT.as_bytes())
            );
            assert_eq!(card["bytes"], PROMPT.len());
            assert_eq!(card["clear_id"], receipt["clear_id"]);
            let store =
                crate::send::input_origin::Store::new(&context.state_dir.join("input-origin"));
            let entry = store
                .consume(
                    &record.id,
                    &coordination::incarnation(&record).unwrap(),
                    PROMPT.as_bytes(),
                    coordination::now_epoch().max(0) as u64,
                )
                .unwrap()
                .expect("clear prompt was injected");
            assert_eq!(entry.kind, crate::send::input_origin::Kind::Send);
        }
        InitialPrompt::PasteFails => {
            assert_eq!(receipt["new_provider_session_id"], "new-conversation");
            assert_eq!(
                receipt["error_code"],
                "conversation-initial-prompt-unconfirmed"
            );
            assert!(receipt["prompt_sent"].is_null());
        }
        InitialPrompt::NeverIdle => {
            assert_eq!(receipt["error_code"], "conversation-idle-timeout");
            assert_eq!(receipt["outcome"], "timed-out");
            assert!(receipt["clear_submitted_at"].is_null());
            assert_eq!(receipt["prompt_sent"], false);
        }
        InitialPrompt::Unconfirmed => {
            assert_eq!(receipt["error_code"], "conversation-clear-unconfirmed");
            assert_eq!(receipt["outcome"], "timed-out");
            assert!(receipt["new_provider_session_id"].is_null());
            assert_eq!(receipt["prompt_sent"], false);
        }
    }
    // Only a confirmed prompt keeps a card receipt; a failed paste removes it again.
    assert_eq!(
        session_dir(&context, &record.id)
            .join("clear-cards/new-conversation.json")
            .exists(),
        matches!(scenario, InitialPrompt::Confirmed)
    );
    assert_eq!(
        coordination::unread::check(&context, &record.id, false, "fixture")
            .unwrap_err()
            .code(),
        "session-mailbox-not-empty"
    );
}

#[tokio::test]
async fn clear_initial_prompt_refuses_and_preserves_a_draft() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_initial_prompt(agent, InitialPrompt::Draft).await;
    }
}

#[test]
fn clear_initial_prompt_preserves_text_typed_after_paste() {
    let lock = GlobalStateLock::new();
    let _broker = EnvGuard::remove(&lock, "AGENT_SESSION_CODEX_ACCOUNT_BROKER");
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record, tmux) = tests::fixture(&tmp, agent);
        install_fixture_tmux(&tmp, &context, &record, &tmux);
        let prompt = tmp.path().join("prompt");
        fs::write(&prompt, "Synthetic prompt").unwrap();
        let pane_file = tmp.path().join("pane");
        fs::write(&pane_file, pane(agent, Scenario::Clean)).unwrap();
        fs::write(tmp.path().join("typed"), format!(" {DRAFT}")).unwrap();
        let options = ClearOptions {
            initial_prompt_file: Some(prompt),
            ..Default::default()
        };
        let mut attempt = clear::Attempt::start(&context, &record, &options).unwrap();
        attempt.confirmed_clear("new-conversation").unwrap();
        let lock = acquire_session_record_lock(&context, &record.id).unwrap();
        let result = attempt.submit_prompt(&context, &record, &tmux, lock);
        assert!(!tmp.path().join("keys").exists());
        let err = attempt.finish(Err(result.unwrap_err())).unwrap_err();
        assert_eq!(err.code(), "send-composer-mismatch");
        let details = err.details().unwrap();
        assert_eq!(details["receipt"]["prompt_sent"], false);
        assert_eq!(details["receipt"]["outcome"], "clear-confirmed");
        assert_eq!(details["pasted"], true);
        assert_eq!(details["cleared"], false);
        assert_eq!(details["submitted"], false);
        assert_eq!(details["safe_to_retry"], false);
        let mut retry = clear::Attempt::start(&context, &record, &options).unwrap();
        let lock = acquire_session_record_lock(&context, &record.id).unwrap();
        assert_eq!(
            retry
                .submit_prompt(&context, &record, &tmux, lock)
                .unwrap_err()
                .code(),
            "send-composer-not-empty"
        );
        assert!(!tmp.path().join("keys").exists());
        assert_eq!(
            fs::read_to_string(&pane_file).unwrap(),
            pane(agent, Scenario::Draft).replace(DRAFT, &format!("Synthetic prompt {DRAFT}"))
        );
    }
}

#[tokio::test]
async fn clear_initial_prompt_is_submitted_exactly_once_after_confirmation() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_initial_prompt(agent, InitialPrompt::Confirmed).await;
    }
}

#[tokio::test]
async fn clear_initial_prompt_keeps_no_card_receipt_when_the_paste_fails() {
    for agent in [AgentKind::Claude, AgentKind::Codex] {
        check_initial_prompt(agent, InitialPrompt::PasteFails).await;
    }
}

#[tokio::test]
async fn clear_initial_prompt_is_not_submitted_on_confirmation_timeout() {
    for agent in [AgentKind::Codex, AgentKind::Claude] {
        check_initial_prompt(agent, InitialPrompt::Unconfirmed).await;
    }
}

#[tokio::test]
async fn clear_wait_idle_timeout_does_not_submit_clear() {
    check_initial_prompt(AgentKind::Codex, InitialPrompt::NeverIdle).await;
}

#[test]
fn clear_initial_prompt_rejects_nonregular_and_oversized_files_before_input() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux) = tests::fixture(&tmp, AgentKind::Claude);
    let oversized = tmp.path().join("oversized-prompt");
    fs::write(
        &oversized,
        vec![b'x'; crate::provider_prompt::MAX_PROVIDER_PROMPT_BYTES + 1],
    )
    .unwrap();
    for path in [tmp.path().to_owned(), oversized] {
        let result = operation(
            &context,
            ConversationArgs {
                id: record.id.clone(),
                expect_idle: true,
                timeout: 1,
                tmux_bin: Some(tmux.clone()),
                format: crate::OutputFormat::Json,
            },
            Operation::Clear(ClearOptions {
                initial_prompt_file: Some(path),
                ..Default::default()
            }),
        );
        assert_eq!(
            result.unwrap_err().code(),
            "conversation-initial-prompt-invalid"
        );
    }
    assert!(!tmp.path().join("tmux.calls").exists());
    assert!(
        !session_dir(&context, &record.id)
            .join("clear-receipts")
            .exists()
    );
}

#[tokio::test]
async fn clear_wait_idle_does_not_submit_while_native_claude_is_busy() {
    check_initial_prompt(AgentKind::Claude, InitialPrompt::NeverIdle).await;
}

#[test]
fn input_fence_probes_coexist_and_only_exclusive_hold_fences() {
    use std::os::fd::AsRawFd;
    let tmp = tempfile::tempdir().unwrap();
    let hold = |operation| {
        let file = fs::File::create(tmp.path().join("conversation-clear-input.lock")).unwrap();
        // SAFETY: flock borrows the valid descriptor owned by file.
        assert_eq!(
            unsafe { libc::flock(file.as_raw_fd(), operation | libc::LOCK_NB) },
            0
        );
        file
    };
    assert!(!input_fenced(tmp.path()));
    let probe = hold(libc::LOCK_SH);
    assert!(
        !input_fenced(tmp.path()),
        "a concurrent probe is not a clear"
    );
    drop(probe);
    let _clear = hold(libc::LOCK_EX);
    assert!(input_fenced(tmp.path()));
}

#[test]
fn a_wake_claim_made_after_the_deferral_is_blocked_only_by_the_deferral() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, _) = tests::fixture(&tmp, AgentKind::Claude);
    let incarnation = coordination::incarnation(&record).unwrap();
    let block = || {
        let mut quiescence =
            coordination::lock_session_quiescence_observational(&context, &record.id, &incarnation)
                .unwrap();
        // This fake receiver has no real broker; hold the other predicates constant.
        quiescence.broker_authoritative = true;
        quiescence.notification_block(false)
    };
    assert_eq!(block(), None);
    let deferral = coordination::wake_deferral::Guard::acquire(
        &context,
        &record.id,
        &incarnation,
        coordination::now_epoch() + 60,
    )
    .unwrap();
    assert_eq!(block(), Some("wake-deferred"));
    drop(deferral);
    assert_eq!(block(), None);
}

/// A Claude turn whose Stop has no native idle proof yet.
fn stop_without_idle_proof(context: &CliContext, record: &SessionRecord) {
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    for (id, kind) in [
        ("turn-start", "turn_started"),
        ("turn-stop", "stop_observed"),
    ] {
        let stop = kind == "stop_observed";
        let event: activity::TurnEvent = serde_json::from_value(json!({
            "schema_version": activity::TURN_EVENT_VERSION,
            "event_id": id,
            "runtime_id": runtime,
            "provider": "claude",
            "provider_session_id": "old-conversation",
            "provider_turn_id": "turn-1",
            "kind": kind,
            "completion_candidate": stop,
            "completion_candidate_reason": stop.then_some("candidate"),
            "confidence": "observed",
            "source_kind": "provider_hook",
        }))
        .unwrap();
        activity::ingest_event(context, &record.id, event).unwrap();
    }
}

/// A Claude session whose Stop has no native idle proof and whose provider
/// listing reports `status`; nothing polls serve.
fn claude_stop_fixture(
    lock: &GlobalStateLock,
    tmp: &tempfile::TempDir,
    status: &str,
) -> (CliContext, SessionRecord, std::path::PathBuf, EnvGuard) {
    let (context, record, tmux) = tests::fixture(tmp, AgentKind::Claude);
    let bin = tmp.path().join("fake-claude");
    fs::write(
        &bin,
        "#!/bin/sh\n[ \"$*\" = 'agents --json' ] || exit 42\nexec cat \"${0%/*}/claude-agents.json\"\n",
    )
    .unwrap();
    nils_test_support::make_executable_and_warm(&bin);
    fs::write(
        tmp.path().join("claude-agents.json"),
        json!([{"sessionId": "old-conversation", "status": status}]).to_string(),
    )
    .unwrap();
    let claude = EnvGuard::set(lock, "AGENT_SESSION_CLAUDE_BIN", bin.to_str().unwrap());
    install_fixture_tmux(tmp, &context, &record, &tmux);
    fs::write(
        tmp.path().join("pane"),
        pane(AgentKind::Claude, Scenario::Clean),
    )
    .unwrap();
    stop_without_idle_proof(&context, &record);
    (context, record, tmux, claude)
}

async fn clear_after_a_claude_stop(status: &str, wait: &str) -> (i32, String) {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, status);
    let args = [
        "agent-session",
        "clear",
        &record.id,
        "--state-dir",
        context.state_dir.to_str().unwrap(),
        "--tmux-bin",
        tmux.to_str().unwrap(),
        "--wait-idle",
        wait,
        "--timeout",
        "1",
        "--format",
        "json",
    ]
    .map(str::to_owned);
    let result = tokio::task::spawn_blocking(move || crate::run_with_args(args))
        .await
        .unwrap();
    let submissions = fs::read_to_string(tmp.path().join("submissions")).unwrap_or_default();
    (result, submissions)
}

#[test]
fn clear_wait_idle_accepts_quiet_blocking_stop_with_no_open_tool() {
    use crate::activity::state_view::claude_quiet::fixture::quiet_blocking_stop;

    let lock = GlobalStateLock::new();
    for (status, pending_tool, expected) in [
        ("idle", false, None),
        ("idle", true, Some("provider-tool-pending")),
        ("busy", false, Some("working")),
    ] {
        let tmp = tempfile::TempDir::new().unwrap();
        let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, status);
        quiet_blocking_stop(&context, &record, pending_tool);
        let error = operation(
            &context,
            ConversationArgs {
                id: record.id.clone(),
                expect_idle: true,
                timeout: 1,
                tmux_bin: Some(tmux),
                format: crate::OutputFormat::Json,
            },
            Operation::Clear(ClearOptions {
                wait_idle: Some(1),
                ..Default::default()
            }),
        )
        .unwrap_err();
        let submissions = fs::read_to_string(tmp.path().join("submissions")).unwrap_or_default();
        if let Some(state) = expected {
            assert_eq!(error.code(), "conversation-idle-timeout");
            assert_eq!(error.details().unwrap()["state"], state);
            assert_eq!(submissions, "");
        } else {
            // The fake provider never confirms a new conversation.
            assert_eq!(submissions, "/clear\n");
        }
    }
}

#[tokio::test]
async fn clear_wait_idle_samples_idle_itself_after_a_claude_stop() {
    // No serve poller and no hand-written proof: the clear takes its own sample,
    // waits out the missing proof instead of refusing, and submits exactly once.
    // Confirmation of a new conversation is not part of this fixture.
    let (result, submissions) = clear_after_a_claude_stop("idle", "5").await;
    assert_eq!(submissions, "/clear\n");
    // The fixture never reports a new conversation, so the clear ends unconfirmed.
    assert_eq!(result, 1);
}

#[tokio::test]
async fn clear_wait_idle_records_closure_of_an_interrupted_tool() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    for (id, kind, call, candidate) in [
        (
            "tool-start",
            "progress",
            Some(
                json!({"phase":"started", "call_id":format!("local:v1:{}", "a".repeat(64)), "input_digest":format!("local:v1:{}", "b".repeat(64))}),
            ),
            false,
        ),
        ("tool-stop", "stop_observed", None, true),
    ] {
        let event: activity::TurnEvent = serde_json::from_value(json!({
            "schema_version": activity::TURN_EVENT_VERSION, "event_id": id,
            "runtime_id": runtime, "provider": "claude", "provider_session_id": "old-conversation",
            "provider_turn_id": "turn-1", "kind": kind, "tool_call": call,
            "completion_candidate": candidate,
            "completion_candidate_reason": candidate.then_some("candidate"),
            "confidence": "observed", "source_kind": "provider_hook"
        }))
        .unwrap();
        activity::ingest_event(&context, &record.id, event).unwrap();
    }
    let args = [
        "agent-session",
        "clear",
        &record.id,
        "--state-dir",
        context.state_dir.to_str().unwrap(),
        "--tmux-bin",
        tmux.to_str().unwrap(),
        "--wait-idle",
        "5",
        "--timeout",
        "1",
        "--format",
        "json",
    ]
    .map(str::to_owned);
    let result = tokio::task::spawn_blocking(move || crate::run_with_args(args))
        .await
        .unwrap();
    assert_eq!(result, 1); // The fixture never confirms a new conversation.
    assert_eq!(
        fs::read_to_string(tmp.path().join("submissions")).unwrap(),
        "/clear\n"
    );
    let shadow: serde_json::Value = serde_json::from_slice(
        &fs::read(session_dir(&context, &record.id).join("activity.shadow.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        shadow["observation"]["tool_calls_closed"],
        "closed-at-turn-end"
    );
}

#[test]
fn idle_sampler_does_not_record_closure_for_background_stop() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, _tmux, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    let runtime = &record.runtime.as_ref().unwrap().launch_id;
    for (id, kind, call, reason) in [
        (
            "background-start",
            "progress",
            Some(
                json!({"phase":"started", "call_id":format!("local:v1:{}", "a".repeat(64)), "input_digest":format!("local:v1:{}", "b".repeat(64))}),
            ),
            None,
        ),
        (
            "background-stop",
            "stop_observed",
            None,
            Some("background_tasks_present"),
        ),
    ] {
        let event: activity::TurnEvent = serde_json::from_value(json!({
            "schema_version": activity::TURN_EVENT_VERSION, "event_id": id,
            "runtime_id": runtime, "provider": "claude", "provider_session_id": "old-conversation",
            "provider_turn_id": "turn-1", "kind": kind, "tool_call": call,
            "completion_candidate": false, "completion_candidate_reason": reason,
            "confidence": "observed", "source_kind": "provider_hook"
        }))
        .unwrap();
        activity::ingest_event(&context, &record.id, event).unwrap();
    }
    activity::shadow::sample_claude_idle(&context, &record);
    let dir = session_dir(&context, &record.id);
    let shadow: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("activity.shadow.json")).unwrap()).unwrap();
    assert_eq!(
        shadow["observation"]["tool_calls_closed"],
        serde_json::Value::Null
    );
    let snapshot: serde_json::Value =
        serde_json::from_slice(&fs::read(dir.join("activity.json")).unwrap()).unwrap();
    assert_eq!(
        snapshot["open_tool_calls"].as_array().map(Vec::len),
        Some(1)
    );
}

#[tokio::test]
async fn clear_wait_idle_times_out_while_the_provider_reports_busy() {
    let (result, submissions) = clear_after_a_claude_stop("busy", "2").await;
    assert_eq!(result, 1);
    assert_eq!(submissions, "");
}

#[test]
fn wait_idle_absorbs_only_states_that_settle_by_themselves() {
    let mismatch = |state: &str| {
        CliError::data(
            "session-state-mismatch",
            "session is not idle",
            Some(json!({"state": state})),
        )
    };
    for state in [
        "working",
        "provider-tool-pending",
        "provider-event-pending",
        "completion-evidence-pending",
    ] {
        assert!(waitable(&mismatch(state)), "{state} settles by itself");
    }
    for state in ["stopped", "permission-prompt", "needs-input"] {
        assert!(!waitable(&mismatch(state)), "{state} must refuse at once");
    }
}

#[test]
fn idle_timeout_reports_last_refusal() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "busy");
    let timeout = operation(
        &context,
        ConversationArgs {
            id: record.id.clone(),
            expect_idle: true,
            timeout: 1,
            tmux_bin: Some(tmux),
            format: crate::OutputFormat::Json,
        },
        Operation::Clear(ClearOptions {
            wait_idle: Some(1),
            ..Default::default()
        }),
    )
    .unwrap_err();
    assert_eq!(timeout.code(), "conversation-idle-timeout");
    assert_eq!(
        timeout.details().unwrap()["last_refusal_code"],
        "session-state-mismatch"
    );
    assert_eq!(
        timeout.details().unwrap()["state"],
        "completion-evidence-pending"
    );
}

#[test]
fn idle_timeout_explains_a_refusal_without_state() {
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, record, _) = tests::fixture(&tmp, AgentKind::Claude);
    let refusal = CliError::runtime("send-guard-observation-timeout", "timed out", None);
    let timeout = idle_timeout_with_refusal(&record, &refusal);
    assert_eq!(
        timeout.details().unwrap()["last_refusal_code"],
        "send-guard-observation-timeout"
    );
    assert_eq!(timeout.details().unwrap()["state"], serde_json::Value::Null);
    assert_eq!(
        timeout.details().unwrap()["state_reason"],
        "refusal-has-no-state"
    );
}

#[test]
fn idle_timeout_reports_a_timed_out_claude_probe() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    fs::write(tmp.path().join("fake-claude"), "#!/bin/sh\nsleep 4\n").unwrap();
    let timeout = operation(
        &context,
        ConversationArgs {
            id: record.id.clone(),
            expect_idle: true,
            timeout: 1,
            tmux_bin: Some(tmux),
            format: crate::OutputFormat::Json,
        },
        Operation::Clear(ClearOptions {
            wait_idle: Some(3),
            ..Default::default()
        }),
    )
    .unwrap_err();
    assert_eq!(timeout.code(), "conversation-idle-timeout");
    assert_eq!(
        timeout.details().unwrap()["last_refusal_code"],
        "session-status-unknown"
    );
    assert_eq!(timeout.details().unwrap()["probe"], "claude-agents");
    assert_eq!(timeout.details().unwrap()["outcome"], "timeout");
    assert_eq!(
        timeout.details().unwrap()["receipt"]["idle_diagnostic"]["probe"],
        "claude-agents"
    );
    assert_eq!(
        timeout.details().unwrap()["receipt"]["idle_diagnostic"]["outcome"],
        "timeout"
    );
    let path = timeout.details().unwrap()["receipt_path"].as_str().unwrap();
    let receipt: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(receipt["idle_diagnostic"]["probe"], "claude-agents");
    assert_eq!(receipt["idle_diagnostic"]["outcome"], "timeout");
    assert_eq!(
        fs::read_to_string(tmp.path().join("submissions")).unwrap_or_default(),
        ""
    );
}

#[test]
fn idle_wait_deadline_keeps_the_last_busy_refusal() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    activity::shadow::sample_claude_idle(&context, &record);
    fs::write(
        tmp.path().join("claude-agents.json"),
        json!([{"sessionId": "old-conversation", "status": "busy"}]).to_string(),
    )
    .unwrap();
    fs::write(
        tmp.path().join("fake-claude"),
        "#!/bin/sh\nsleep 0.2\nexec cat \"${0%/*}/claude-agents.json\"\n",
    )
    .unwrap();
    let timeout = operation(
        &context,
        ConversationArgs {
            id: record.id.clone(),
            expect_idle: true,
            timeout: 1,
            tmux_bin: Some(tmux),
            format: crate::OutputFormat::Json,
        },
        Operation::Clear(ClearOptions {
            wait_idle: Some(3),
            ..Default::default()
        }),
    )
    .unwrap_err();
    assert_eq!(timeout.code(), "conversation-idle-timeout");
    assert_eq!(
        timeout.details().unwrap()["last_refusal_code"],
        "session-state-mismatch"
    );
    assert_eq!(timeout.details().unwrap()["state"], "working");
    assert_eq!(timeout.details().unwrap()["probe"], serde_json::Value::Null);
}

#[test]
fn native_claude_probe_names_why_it_gave_no_state() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (_, record, _, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    fs::write(tmp.path().join("fake-claude"), "#!/bin/sh\nsleep 4\n").unwrap();
    let timeout = crate::delete_recovery::require_claude_native_idle(&record, None).unwrap_err();
    assert_eq!(timeout.code(), "session-status-unknown");
    assert_eq!(timeout.details().unwrap()["probe"], "claude-agents");
    assert_eq!(timeout.details().unwrap()["outcome"], "timeout");
    fs::write(
        tmp.path().join("fake-claude"),
        "#!/bin/sh\nprintf invalid\n",
    )
    .unwrap();
    let invalid = crate::delete_recovery::require_claude_native_idle(&record, None).unwrap_err();
    assert_eq!(invalid.code(), "session-status-unknown");
    assert_eq!(invalid.details().unwrap()["probe"], "claude-agents");
    assert_eq!(invalid.details().unwrap()["outcome"], "malformed");
    fs::write(tmp.path().join("fake-claude"), "#!/bin/sh\nprintf '[]'\n").unwrap();
    let unmatched = crate::delete_recovery::require_claude_native_idle(&record, None).unwrap_err();
    assert_eq!(unmatched.code(), "session-status-unknown");
    assert_eq!(unmatched.details().unwrap()["outcome"], "unmatched");
}

#[test]
fn auth_recovery_guard_samples_idle_itself_when_no_poller_stored_one() {
    // Verified recovery waits for the idle guard; with no serve poller the
    // stored post-Stop sample never appears, so the guard must take its own.
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "idle");
    crate::delete_recovery::idle::claude::acquire_sampled(&context, &record, &tmux)
        .expect("a provider that reports idle admits the recovery stop");
}

#[test]
fn auth_recovery_guard_keeps_deferring_while_the_provider_is_busy() {
    let lock = GlobalStateLock::new();
    let tmp = tempfile::TempDir::new().unwrap();
    let (context, record, tmux, _claude) = claude_stop_fixture(&lock, &tmp, "busy");
    let error = crate::delete_recovery::idle::claude::acquire_sampled(&context, &record, &tmux)
        .err()
        .expect("a busy provider stays deferred");
    // A busy sample stores no idle proof, so the recovery stays deferred.
    assert_eq!(
        error.details().unwrap()["state"],
        "completion-evidence-pending"
    );
}

#[path = "clear_relaunch_tests.rs"]
mod relaunch;

#[path = "rebind_link_tests.rs"]
mod rebind_link;
