use super::*;
use pretty_assertions::assert_eq;

fn refuse_without_capture(input: &[&str]) {
    let fixture = Fixture::new("claude");
    fs::write(fixture.root().join("capture-fails"), "").unwrap();
    let root = fixture.root();
    let state = root.join("state");
    let tmux = root.join("tmux");
    let mut args = vec![
        "--state-dir",
        state.to_str().unwrap(),
        "send",
        "guarded",
        "--tmux-bin",
        tmux.to_str().unwrap(),
        "--format",
        "json",
        "--require-idle",
    ];
    args.extend_from_slice(input);
    let output = run_fixture(root, &args);
    let value = fixture.refused(&output, "send-composer-unobservable");
    let details = &value["error"]["details"];
    assert_eq!(details["observation"], "capture-failed");
    assert_eq!(details["pasted"], false);
    assert_eq!(details["submitted"], false);
    fixture.no_delivery();
}

#[test]
fn key_only_requires_a_fork_check() {
    refuse_without_capture(&["--key", "x"]);
}

#[test]
fn paste_only_requires_a_fork_check() {
    refuse_without_capture(&["--text", "synthetic"]);
}
