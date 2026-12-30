use super::*;
use pretty_assertions::assert_eq;

const NEXT: &str = "cleared-conversation";

#[test]
fn fresh_records_and_noop_resume_do_not_mint_continuity_but_an_in_tui_clear_does() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let fresh = seed_exited_session(&context, tmp.path());
    assert!(!fresh.extra.contains_key("provider_continuity"));
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let before = snapshot(&context, &tmux);
    crate::resume_session_by_id(&context, ID, &tmux).unwrap();
    assert_eq!(
        snapshot(&context, &tmux)["provider_continuity"],
        before["provider_continuity"]
    );
    // A clear typed in the provider UI carries clear-origin evidence from the
    // same runtime, so it extends the chain exactly as the CLI clear does.
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"SessionStart","source":"clear","session_id":NEXT}),
    );
    let links = snapshot(&context, &tmux)["provider_continuity"]["links"].clone();
    let link = links.as_array().unwrap().last().unwrap();
    assert_eq!(link["kind"], "clear");
    assert_eq!(link["from_conversation"], CONVERSATION);
    assert_eq!(link["to_conversation"], NEXT);
}

#[test]
fn failed_relaunch_restores_the_previous_continuity_chain() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let before = snapshot(&context, &tmux);
    fs::write(tmp.path().join("fail-launch"), "").unwrap();
    assert_eq!(
        restart(&context, &restart_args(&tmux, false, 1))
            .unwrap_err()
            .code(),
        "restart-relaunch-failed"
    );
    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(
        record.extra["provider_continuity"],
        before["provider_continuity"]
    );
    assert_eq!(record.runtime.unwrap().launch_id, launch);
}

#[test]
fn a_switch_that_was_not_followed_refuses_a_restart_before_anything_is_typed() {
    let lock = nils_test_support::GlobalStateLock::new();
    let _provider = nils_test_support::EnvGuard::remove(&lock, "CLAUDE_PID");
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    let digest =
        crate::activity::projected_provider_identifier(&launch, AgentKind::Claude, "session", NEXT)
            .unwrap();
    claude_hook(
        &context,
        &launch,
        json!({"hook_event_name":"SessionStart","source":"resume","session_id":digest}),
    );

    for force in [false, true] {
        let error = restart(&context, &restart_args(&tmux, force, 1)).unwrap_err();
        assert_eq!(error.code(), "conversation-switch-unfollowed");
        assert_eq!(
            details(&error)["conversation_switch"]["reason"],
            "conversation-identity-hidden"
        );
        let message = error.message().to_string();
        assert!(
            message.contains("resume the previous conversation in the provider")
                && message.contains("resume the current one again"),
            "the refusal does not name both ways out"
        );
    }

    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).as_deref(), Some(launch.as_str()));
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    let log = log(tmp.path());
    assert!(
        !log.contains("send-keys") && !log.contains("if-shell") && !log.contains("paste-buffer"),
        "{log}"
    );
}

#[test]
fn a_conversation_with_another_writer_refuses_a_restart_before_anything_is_typed() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    seed_exited_session(&context, tmp.path());
    let tmux = fake_tmux(tmp.path());
    let launch = running_session(&context, &tmux);
    session_ready(&context, &launch);
    // A second record is bound to the same conversation and is not stopped.
    let mut other = load_session_record(&context, ID).unwrap();
    other.id = "other-writer".into();
    std::fs::create_dir_all(crate::session_dir(&context, &other.id)).unwrap();
    crate::write_session_record(&context, &other).unwrap();
    drop(crate::acquire_session_record_lock(&context, &other.id).unwrap());

    for force in [false, true] {
        let error = restart(&context, &restart_args(&tmux, force, 1)).unwrap_err();
        assert_eq!(error.code(), "resume-source-live");
    }

    let record = load_session_record(&context, ID).unwrap();
    assert_eq!(launch_id(&record).as_deref(), Some(launch.as_str()));
    assert_eq!(crate::session_status(&context, &tmux, &record), "running");
    let log = log(tmp.path());
    assert!(
        !log.contains("send-keys") && !log.contains("if-shell") && !log.contains("paste-buffer"),
        "{log}"
    );
}

#[test]
fn a_resume_says_that_it_did_not_open_the_conversation_the_user_switched_to() {
    let tmp = tempfile::tempdir().unwrap();
    let context = context(tmp.path());
    let stopped = seed_exited_session(&context, tmp.path());
    crate::conversation::retain_observation(&context, &stopped, NEXT).unwrap();
    let tmux = fake_tmux(tmp.path());

    on_relaunch(&context, OLD, session_ready);
    let view = crate::resume_session_by_id(&context, ID, &tmux).unwrap();

    let text = crate::resume_session::render_resumed_text(&view);
    assert!(
        text.contains(CONVERSATION) && text.contains(NEXT) && text.contains("not opened"),
        "{text}"
    );
    let view = serde_json::to_value(view).unwrap();
    assert_eq!(view["provider_resume"]["session_id"], CONVERSATION);
    assert_eq!(
        view["conversation_not_opened"]["observed_provider_session_id"],
        NEXT
    );
    // The new runtime is on the bound conversation, so nothing is pending.
    assert_eq!(view["conversation_switch"], Value::Null);
    let again = crate::resume_session_by_id(&context, ID, &tmux).unwrap();
    let again = serde_json::to_value(again).unwrap();
    assert_eq!(again["conversation_not_opened"], Value::Null);
}

fn snapshot(context: &CliContext, tmux: &Path) -> Value {
    let record = load_session_record(context, ID).unwrap();
    serde_json::to_value(crate::session_view(
        context,
        &record,
        Some("running".into()),
        Some(tmux),
    ))
    .unwrap()
}

#[test]
fn two_root_clear_restart_snapshot_carries_owned_provider_continuity() {
    let recipient = tempfile::tempdir().unwrap();
    let sender = tempfile::tempdir().unwrap();
    let recipient_context = context(recipient.path());
    let sender_context = context(sender.path());
    seed_exited_session(&recipient_context, recipient.path());
    seed_exited_session(&sender_context, sender.path());
    let tmux = fake_tmux(recipient.path());
    let original_launch = running_session(&recipient_context, &tmux);
    session_ready(&recipient_context, &original_launch);
    let before = snapshot(&recipient_context, &tmux);

    // Only this synthetic recipient receives the clear; the other root has
    // the same managed id and must not acquire its continuity evidence.
    fs::write(recipient.path().join("clear-requested"), "").unwrap();
    let observer = test_control::on(
        &recipient_context,
        test_control::Phase::ClearSubmitted,
        "",
        move |context, launch| {
            claude_hook(
                context,
                launch,
                json!({"hook_event_name":"SessionStart","source":"clear","session_id":NEXT}),
            );
        },
    );
    let clear_status = crate::conversation::run(
        &recipient_context,
        crate::cli::ConversationArgs {
            id: ID.into(),
            expect_idle: true,
            timeout: 10,
            tmux_bin: Some((*tmux).clone()),
            format: nils_common::cli_contract::OutputFormat::Json,
        },
        crate::conversation::Operation::Clear(Default::default()),
    );
    observer.join().unwrap();
    assert_eq!(clear_status, 0);
    let after_clear = snapshot(&recipient_context, &tmux);

    let ready = on_relaunch(&recipient_context, &original_launch, |context, launch| {
        claude_hook(
            context,
            launch,
            json!({"hook_event_name":"SessionStart","source":"resume","session_id":NEXT}),
        );
    });
    let restarted = restart(&recipient_context, &restart_args(&tmux, false, 30));
    ready.join().unwrap();
    restarted.unwrap();
    let after = snapshot(&recipient_context, &tmux);
    let chain = &after["provider_continuity"];
    assert_eq!(
        chain["schema_version"],
        "agent-session.provider-continuity.v1"
    );
    assert_eq!(chain["provider"], "claude");
    let links = chain["links"].as_array().unwrap();
    assert_eq!(links.len(), 3);
    assert_eq!(links[0]["kind"], "resume");
    assert_eq!(links[1]["kind"], "clear");
    assert_eq!(links[1]["from_incarnation"], before["session_incarnation"]);
    assert_eq!(
        links[1]["to_incarnation"],
        after_clear["session_incarnation"]
    );
    assert_eq!(links[1]["from_conversation"], CONVERSATION);
    assert_eq!(links[1]["to_conversation"], NEXT);
    assert_eq!(links[2]["kind"], "restart");
    assert_eq!(
        links[2]["from_incarnation"],
        after_clear["session_incarnation"]
    );
    assert_eq!(links[2]["to_incarnation"], after["session_incarnation"]);
    assert_eq!(links[2]["from_conversation"], NEXT);
    assert_eq!(
        links[2]["to_conversation"],
        after["provider_resume"]["session_id"]
    );
    assert!(
        links
            .windows(2)
            .all(|pair| pair[0]["at_epoch"].as_i64() <= pair[1]["at_epoch"].as_i64())
    );
    assert!(
        !load_session_record(&sender_context, ID)
            .unwrap()
            .extra
            .contains_key("provider_continuity")
    );
    // Evidence survives re-reading the durable record; a stopped snapshot does
    // not offer a proof to the relay.
    let persisted = load_session_record(&recipient_context, ID).unwrap();
    assert_eq!(persisted.extra["provider_continuity"], *chain);
    let stopped = serde_json::to_value(crate::session_view(
        &recipient_context,
        &persisted,
        Some("stopped".into()),
        Some(&tmux),
    ))
    .unwrap();
    assert!(stopped.get("provider_continuity").is_none());
}
