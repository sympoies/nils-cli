use super::*;
use pretty_assertions::assert_eq;

fn record(root: &Path) -> SessionRecord {
    serde_json::from_value(json!({
        "schema_version": crate::SESSION_DOCUMENT_VERSION, "id":"fixture", "agent":"claude",
        "mode":"interactive", "cwd":root, "tmux_session":"fixture",
        "created_at":"2030-01-01T00:00:00Z", "updated_at":"2030-01-01T00:00:00Z"
    }))
    .unwrap()
}

#[test]
fn only_claude_gets_a_default_before_the_argument_terminator() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = record(dir.path());
    let args = ["--", "--settings"].map(String::from);
    assert_eq!(
        launch_args(&session, &args, None).unwrap().as_ref(),
        [
            "--settings",
            r#"{"crossSessionInbound":"refuse"}"#,
            "--",
            "--settings"
        ]
    );
    session.agent = "codex".into();
    assert_eq!(launch_args(&session, &args, None).unwrap().as_ref(), args);
}

#[test]
fn explicit_inbound_choice_is_per_session() {
    let dir = tempfile::tempdir().unwrap();
    let session = record(dir.path());
    let args = [
        "--settings",
        "unused.json",
        r#"--settings={"crossSessionInbound":"accept","model":"example"}"#,
    ]
    .map(String::from);
    assert_eq!(launch_args(&session, &args, None).unwrap().as_ref(), args);
}

#[test]
fn file_settings_stay_off_argv_and_are_reread_on_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let session = record(root);
    let args = [
        "--settings",
        r#"{"crossSessionInbound":"accept"}"#,
        "--settings=caller.json",
    ]
    .map(String::from);
    let path = root.join("caller.json");
    let original = r#"{"model":"example","crossSessionInbound":"hold"}"#;
    fs::write(&path, original).unwrap();
    assert_eq!(launch_args(&session, &args, None).unwrap().as_ref(), args);
    assert_eq!(fs::read_to_string(&path).unwrap(), original);

    fs::write(&path, r#"{"model":"example"}"#).unwrap();
    let result = launch_args(&session, &args, None);
    assert!(result.is_err());
    let error = result.unwrap_err();
    assert_eq!(error.code(), "invalid-claude-settings");
    let message = format!("{error:?}");
    for word in ["crossSessionInbound", "accept", "hold", "refuse"] {
        assert!(message.contains(word));
    }
    assert!(!message.contains("example"));
    assert!(!message.contains("caller.json"));
}

#[test]
fn unusable_settings_fail_without_echoing_input() {
    let dir = tempfile::tempdir().unwrap();
    let session = record(dir.path());
    for value in [
        "missing-example.json",
        "{broken-example",
        r#"{"crossSessionInbound":"example"}"#,
    ] {
        let args = ["--settings".into(), value.to_owned()];
        let error = launch_args(&session, &args, None).unwrap_err();
        assert_eq!(error.code(), "invalid-claude-settings");
        assert!(!format!("{error:?}").contains("example"));
    }
}

#[test]
fn repeated_settings_apply_the_default_only_to_the_last_source() {
    let dir = tempfile::tempdir().unwrap();
    let session = record(dir.path());
    let args = [
        "--settings=unused.json",
        "--settings",
        r#"{"model":"last"}"#,
    ]
    .map(String::from);
    let launch = launch_args(&session, &args, None);
    assert!(launch.is_ok());
    let launch = launch.unwrap();
    assert_eq!(launch[..2], args[..2]);
    assert_eq!(
        serde_json::from_str::<Value>(&launch[2]).unwrap(),
        json!({"model":"last","crossSessionInbound":"refuse"})
    );
}
