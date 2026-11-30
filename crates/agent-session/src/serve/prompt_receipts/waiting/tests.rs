use super::*;
use pretty_assertions::assert_eq;

fn context(temp: &tempfile::TempDir) -> CliContext {
    CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    }
}

fn claim(context: &CliContext, key: &str) -> Receipt {
    fs::create_dir_all(session_dir(context, "waiting-session")).unwrap();
    let receipt = Receipt::unknown("waiting-session".into(), "launch-1".into(), key.into());
    let payload = store::Payload::new("prompt text", false, None);
    store::claim(context, receipt.clone(), &payload).unwrap();
    receipt
}

#[test]
fn restart_turns_a_waiting_claim_into_a_terminal_refusal_without_a_paste() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "restarted");
    Marker::new(&context, "waiting-session", "launch-1", "restarted")
        .begin()
        .unwrap();
    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Pending
    );

    assert_eq!(abandon_unfinished(&context), 1);

    let result = store::lookup(&context, &receipt).unwrap().unwrap();
    assert_eq!(result.receipt.outcome, Outcome::Refused);
    assert_eq!(result.receipt.code.as_deref(), Some(ABANDONED_CODE));
    assert!(!active(&context, &receipt));
}

#[test]
fn a_claim_without_a_marker_stays_unknown_after_a_restart() {
    let temp = tempfile::tempdir().unwrap();
    let context = context(&temp);
    let receipt = claim(&context, "dispatching");

    assert_eq!(abandon_unfinished(&context), 0);

    assert_eq!(
        store::lookup(&context, &receipt)
            .unwrap()
            .unwrap()
            .receipt
            .outcome,
        Outcome::Unknown,
        "a prompt that may have been pasted is never reported as refused"
    );
}

#[test]
fn a_session_holds_a_bounded_number_of_detached_attempts() {
    let slots: Vec<_> = (0..MAX_ATTEMPTS_PER_SESSION)
        .map(|_| acquire("bounded-session").expect("within the bound"))
        .collect();
    assert!(acquire("bounded-session").is_none());
    assert!(acquire("another-session").is_some());
    drop(slots);
    assert!(acquire("bounded-session").is_some());
}
