use super::*;
use pretty_assertions::assert_eq;
use std::os::unix::fs::PermissionsExt;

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
        launch_args(dir.path(), &session, &args).unwrap().as_ref(),
        [
            "--settings",
            r#"{"crossSessionInbound":"refuse"}"#,
            "--",
            "--settings"
        ]
    );
    session.agent = "codex".into();
    assert_eq!(
        launch_args(dir.path(), &session, &args).unwrap().as_ref(),
        args
    );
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
    assert_eq!(
        launch_args(dir.path(), &session, &args).unwrap().as_ref(),
        args
    );
}

#[test]
fn file_settings_stay_off_argv_and_are_reread_on_relaunch() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let session = record(root);
    fs::create_dir_all(root.join("sessions/fixture")).unwrap();
    let args = [
        "--settings",
        r#"{"crossSessionInbound":"accept"}"#,
        "--settings=caller.json",
    ]
    .map(String::from);
    for model in ["first", "second"] {
        let input = json!({"model":model});
        fs::write(root.join("caller.json"), input.to_string()).unwrap();
        let launch = launch_args(root, &session, &args).unwrap();
        assert_eq!(launch[..2], args[..2]);
        let file = Path::new(launch[2].strip_prefix("--settings=").unwrap());
        assert!(file.starts_with(root.join("sessions/fixture")));
        assert_eq!(
            fs::metadata(file).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&fs::read(file).unwrap()).unwrap(),
            json!({"model":model,"crossSessionInbound":"refuse"})
        );
        assert_eq!(
            fs::read_to_string(root.join("caller.json")).unwrap(),
            input.to_string()
        );
    }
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
        let error = launch_args(dir.path(), &session, &args).unwrap_err();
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
    let launch = launch_args(dir.path(), &session, &args);
    assert!(launch.is_ok());
    let launch = launch.unwrap();
    assert_eq!(launch[..2], args[..2]);
    assert_eq!(
        serde_json::from_str::<Value>(&launch[2]).unwrap(),
        json!({"model":"last","crossSessionInbound":"refuse"})
    );
}
