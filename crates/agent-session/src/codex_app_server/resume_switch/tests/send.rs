use super::*;
use crate::SpecialKey;
use crate::send::{send_to_session, unguarded_args};
use crate::serve::tests::terminal_mailbox::fixture::Wake;
use pretty_assertions::assert_eq;

mod wake;

impl Fixture {
    fn send_args(&self, text: &str, pane: &str) -> crate::cli::SendArgs {
        let tmux = self._tmp.path().join("tmux");
        nils_test_support::fs::write_executable(
            &tmux,
            r#"#!/bin/sh
case "$1" in
  show-environment)
    echo AGENT_SESSION_ID=beta
    echo "AGENT_SESSION_STATE_DIR=${0%/*}/state"
    echo AGENT_SESSION_RUNTIME_ID=runtime-beta ;;
  capture-pane) cat "$0.pane" ;;
  paste-buffer) echo pasted >> "$0.pasted" ;;
  send-keys)
    echo enter >> "$0.keys"
    if [ -f "$0.after" ]; then cat "$0.after" > "$0.pane"; fi ;;
esac
"#,
        );
        fs::write(tmux.with_extension("pane"), pane).unwrap();
        unguarded_args(
            self.record.id.clone(),
            Some(text.into()),
            vec![SpecialKey::Enter],
            false,
            tmux,
        )
    }

    async fn start_resume(
        &self,
    ) -> tokio::task::JoinHandle<Result<crate::send::SendResult, CliError>> {
        let args = self.send_args("/resume other-thread", "› /resume other-thread\n");
        let context = self.context.clone();
        let send = tokio::task::spawn_blocking(move || send_to_session(&context, args));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !self.keys().exists() && !send.is_finished() && Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        if !self.keys().exists() && send.is_finished() {
            // The send ended before writing tmux.keys: report its error
            // instead of only the missing file.
            match send.await.unwrap() {
                Err(error) => panic!(
                    "resume send failed before writing tmux.keys: {} ({})",
                    error.code(),
                    error.message()
                ),
                Ok(_) => panic!("resume send completed without writing tmux.keys"),
            }
        }
        assert!(self.keys().exists());
        send
    }

    fn keys(&self) -> std::path::PathBuf {
        self._tmp.path().join("tmux.keys")
    }

    fn assert_input_released(&self) {
        fs::write(self._tmp.path().join("tmux.after"), "› \n").unwrap();
        let args = self.send_args("next prompt", "› next prompt\n");
        let result = send_to_session(&self.context, args).unwrap();
        assert_eq!(
            result.submission.unwrap().outcome,
            crate::send_submit::SubmitOutcome::Submitted
        );
        assert_eq!(fs::read_to_string(self.keys()).unwrap(), "enter\nenter\n");
    }
}

async fn refuses_conflict(app_server: bool) {
    let mut session = fixture();
    let _capability = if app_server {
        session.add_owner();
        session.refused_resume(1, OTHER).await;
        Some(begin_proxy_capability(&session.context, &session.record).unwrap())
    } else {
        session.record.runtime.as_mut().unwrap().kind = "tmux".into();
        crate::write_session_record(&session.context, &session.record).unwrap();
        None
    };
    let pane = if app_server {
        "  🔒  This conversation is open in another app      r to retry\n      Close it there and press R to continue here.\n\n   r retry   f fork"
    } else {
        "  🔒  This conversation is open\n  in another app\n  r to retry\n      Close it there and press R\n      to continue here.\n\n   r retry   f fork"
    };
    let args = session.send_args("a prompt", pane);
    let result = send_to_session(&session.context, args);
    assert_eq!(
        result.as_ref().err().map(|e| e.code()),
        Some("session-terminal-input-read-only")
    );
    let error = result.unwrap_err().into_inner();
    assert_eq!(error.exit_code, 1);
    let details = error.details.unwrap();
    assert_eq!(details["submitted"], false);
    assert_eq!(details["retryable"], false);
    assert_eq!(details["next_action"], "use_owning_session");
    assert!(!details.to_string().contains("a prompt"));
    assert!(!session._tmp.path().join("tmux.pasted").exists());
    assert!(!session.keys().exists());
}

#[tokio::test]
async fn app_server_refuses_read_only_input() {
    refuses_conflict(true).await;
}

#[tokio::test]
async fn tmux_refuses_read_only_input_without_a_proxy_observation() {
    refuses_conflict(false).await;
}

#[tokio::test]
async fn codex_readiness_waits_for_redraw_before_reporting_a_read_only_prompt() {
    let mut session = fixture();
    session.record.runtime.as_mut().unwrap().kind = "tmux".into();
    crate::write_session_record(&session.context, &session.record).unwrap();
    for (status, expected) in [
        ("  Resuming session…\n", "send-session-not-idle"),
        ("", "session-terminal-input-read-only"),
    ] {
        let pane = format!(
            "{status}────────────────────\n› \n  🔒 This conversation is open in another app  r to retry\n"
        );
        let mut args = session.send_args("a prompt", &pane);
        args.guards.require_empty_composer = true;
        let admission = crate::send_guard::Admission {
            stopped_idle: &Default::default(),
            context: &session.context,
            record: &session.record,
            args: &args.guards,
            tmux_bin: args.tmux_bin.as_deref().unwrap(),
            verify_composer: false,
            deadline: Instant::now() + Duration::from_secs(10),
        };
        let error = admission.check(None, "readiness").unwrap_err();
        assert_eq!(error.code(), expected);
    }
}

#[tokio::test]
async fn guarded_send_recognizes_the_styled_conflict_during_admission() {
    let session = fixture();
    let mut args = session.send_args(
        "a prompt",
        "  🔒  \x1b[1mThis conversation is open in another app\x1b[0m     r to retry\n",
    );
    args.guards.require_empty_composer = true;
    let error = send_to_session(&session.context, args).unwrap_err();
    assert_eq!(error.code(), "session-terminal-input-read-only");
    assert!(!session._tmp.path().join("tmux.pasted").exists());
    assert!(!session.keys().exists());
}

#[tokio::test]
async fn resume_waits_for_the_proxy_to_bind_before_reporting_success() {
    let mut session = fixture();
    let _capability = begin_proxy_capability(&session.context, &session.record).unwrap();
    let _writers =
        nils_test_support::EnvGuard::set(&session._lock, crate::notice::WRITERS_ENV, "1");
    let mut wake = Wake::queue(&session.context).await;
    let send = session.start_resume().await;
    // The proxy must acquire the record lock before it can forward the
    // response. Until then the TUI still displays the original command.
    assert!(session.keys().exists());
    let competing = unguarded_args(
        session.record.id.clone(),
        Some("competing prompt".into()),
        vec![SpecialKey::Enter],
        false,
        session._tmp.path().join("tmux"),
    );
    let result = send_to_session(&session.context, competing);
    assert_eq!(
        fs::read_to_string(session._tmp.path().join("tmux.pasted")).unwrap(),
        "pasted\n"
    );
    assert_eq!(fs::read_to_string(session.keys()).unwrap(), "enter\n");
    assert_eq!(
        result.unwrap_err().code(),
        "conversation-resume-in-progress"
    );
    assert!(!send.is_finished());
    wake.assert_blocked().await;
    assert!(!send.is_finished());
    session.resume(1, json!({"id": OTHER})).await;
    session.assert_bound(OTHER);
    let result = send.await.unwrap();
    assert_eq!(result.as_ref().err().map(|e| e.code()), None);
    let result = result.unwrap();
    let report = result.submission.unwrap();
    assert_eq!(report.outcome, crate::send_submit::SubmitOutcome::Submitted);
    assert_eq!(report.enter_presses, 1);
    assert_eq!(fs::read_to_string(session.keys()).unwrap(), "enter\n");
    wake.assert_delivered(OTHER).await;
    session.assert_input_released();
}

#[tokio::test]
async fn resume_without_a_switch_does_not_replay_or_claim_delivery() {
    let session = fixture();
    let _capability = begin_proxy_capability(&session.context, &session.record).unwrap();
    let _writers =
        nils_test_support::EnvGuard::set(&session._lock, crate::notice::WRITERS_ENV, "1");
    let mut wake = Wake::queue(&session.context).await;
    let send = session.start_resume().await;
    wake.assert_blocked().await;
    let error = send.await.unwrap().unwrap_err();
    assert_eq!(error.code(), "send-submit-unconfirmed");
    assert_eq!(fs::read_to_string(session.keys()).unwrap(), "enter\n");
    let details = error.details().unwrap();
    assert_eq!(details["outcome"], "unverified");
    assert_eq!(details["retryable"], false);
    assert_eq!(details["recovery"]["safe_to_retry"], false);
    assert!(!details.to_string().contains(OTHER));
    session.assert_bound(OLD);
    wake.assert_delivered(OLD).await;
    session.assert_input_released();
}

#[tokio::test]
async fn sender_exit_releases_resume_input_without_cleanup() {
    const CHILD_DIR: &str = "NILS_TEST_RESUME_FENCE_DIR";
    if let Some(dir) = std::env::var_os(CHILD_DIR) {
        let dir = std::path::Path::new(&dir);
        let _input = crate::conversation::fence_resume_input(dir).unwrap();
        fs::write(dir.join("fenced"), "").unwrap();
        // The parent closes the pipe after checking the blocked wake.
        std::io::Read::read_to_end(&mut std::io::stdin(), &mut Vec::new()).unwrap();
        // Skip destructors and distinguish this path from running zero tests.
        std::process::exit(42);
    }

    let session = fixture();
    let _writers =
        nils_test_support::EnvGuard::set(&session._lock, crate::notice::WRITERS_ENV, "1");
    let mut wake = Wake::queue(&session.context).await;
    let dir = crate::session_dir(&session.context, &session.record.id);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "codex_app_server::resume_switch::tests::send::sender_exit_releases_resume_input_without_cleanup",
        ])
        .env(CHILD_DIR, &dir)
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !dir.join("fenced").exists() {
        assert!(child.try_wait().unwrap().is_none() && Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    wake.assert_blocked().await;
    assert_eq!(child.wait().unwrap().code(), Some(42));
    wake.assert_delivered(OLD).await;
    let mut args = session.send_args("next draft", "› \n");
    args.keys.clear();
    send_to_session(&session.context, args).unwrap();
    assert!(session._tmp.path().join("tmux.pasted").exists());
}

#[tokio::test]
async fn writable_composer_after_conflict_keeps_ordinary_submission_results() {
    let session = fixture();
    let _capability = begin_proxy_capability(&session.context, &session.record).unwrap();
    fs::write(session._tmp.path().join("tmux.after"), "› \n").unwrap();
    for text in ["hello", "/clear", "/new"] {
        let pane =
            format!("  🔒  This conversation is open in another app   r to retry\n› {text}\n");
        let args = session.send_args(text, &pane);
        let report = send_to_session(&session.context, args)
            .unwrap()
            .submission
            .unwrap();
        assert_eq!(report.outcome, crate::send_submit::SubmitOutcome::Submitted);
        assert_eq!(report.enter_presses, 1);
    }
}
