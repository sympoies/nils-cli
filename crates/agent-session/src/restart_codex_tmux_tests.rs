use super::*;
use pretty_assertions::{assert_eq, assert_ne};

const PROMPT: &str = "› \x1b[2mAsk Codex to do anything\x1b[22m\n\n  100% left\n";
const RESUMING: &str = "\x1b[2m  Resuming session…\x1b[0m\n────────────────────\n\
    › \x1b[2mAsk Codex to do anything\x1b[0m\n────────────────────\n  ? for shortcuts\n";

fn restart_idle_codex(
    screen: Option<&'static str>,
    next: Option<&'static str>,
) -> Result<Receipt, CliError> {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let context = context(root);
    let mut record = seed_exited_session(&context, root);
    record.agent = "codex".into();
    record.provider_resume = Some(crate::codex_provider_resume(&record, CONVERSATION));
    crate::write_session_record(&context, &record).unwrap();
    let tmux = fake_tmux(root);
    let launch = running_session(&context, &tmux);
    fs::write(root.join("screen"), PROMPT).unwrap();
    for kind in ["turn_started", "turn_completed"] {
        crate::activity::ingest_event(
            &context,
            ID,
            serde_json::from_value(json!({
                "schema_version": "agent-session.turn-event.v1", "event_id": kind,
                "runtime_id": launch, "provider": "codex", "provider_session_id": CONVERSATION,
                "provider_turn_id": "before-restart", "kind": kind,
                "confidence": "authoritative", "source_kind": "provider_hook"
            }))
            .unwrap(),
        )
        .unwrap();
    }

    // No hook or turn on the replacement. Only its terminal changes.
    let root = root.to_path_buf();
    let watcher = on_relaunch(&context, &launch, move |_, _| match screen {
        Some(pane) => {
            fs::write(root.join("screen"), pane).unwrap();
            if let Some(next) = next {
                fs::write(root.join("next-screen"), next).unwrap();
            }
        }
        None => fs::remove_file(root.join("running")).unwrap(),
    });
    let result = restart(&context, &restart_args(&tmux, false, 2));
    watcher.join().unwrap();
    assert_eq!(
        fs::read_to_string(tmp.path().join("pasted-input")).unwrap(),
        "/quit"
    );
    if let Some(next) = next {
        assert_eq!(
            fs::read_to_string(tmp.path().join("last-capture")).unwrap(),
            next
        );
    }
    result
}

#[test]
fn idle_codex_restart_recognizes_the_prompt_without_a_new_turn() {
    let result = restart_idle_codex(Some(PROMPT), None);
    assert!(
        result.is_ok(),
        "expected a ready tmux restart, got {result:?}"
    );
    let receipt = result.unwrap();
    assert_eq!(receipt.outcome, "ready");
    assert_eq!(receipt.provider_session_id.as_deref(), Some(CONVERSATION));
    assert_ne!(
        receipt.old.session_incarnation,
        receipt.new.session_incarnation
    );
}

#[test]
fn codex_restart_waits_for_the_complete_prompt() {
    let receipt = restart_idle_codex(Some("›\n"), Some(PROMPT)).unwrap();
    assert_eq!(receipt.outcome, "ready");
}

#[test]
fn codex_restart_requires_a_live_prompt() {
    for (screen, outcome) in [
        (Some("›\n"), "not-ready"),
        (Some("Loading…\n"), "not-ready"),
        (Some(RESUMING), "not-ready"),
        (Some("› draft\n\n  100% left\n"), "not-ready"),
        (None, "relaunch-exited"),
    ] {
        let result = restart_idle_codex(screen, None);
        assert!(result.is_err());
        let error = result.unwrap_err();
        assert_eq!(error.code(), "restart-not-ready");
        assert_eq!(details(&error)["receipt"]["outcome"], outcome);
    }
}
