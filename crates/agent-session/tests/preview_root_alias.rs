use std::fs;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::Path;
use std::process::Command;

use pretty_assertions::assert_eq;
use serde_json::{Value, json};

fn write_transcript(home: &Path, id: &str, text: &str) {
    let sessions = home.join("sessions");
    fs::create_dir_all(&sessions).unwrap();
    let rows = [
        json!({"type":"session_meta","payload":{"id":id,"cwd":"/work/example",
            "source":"cli","timestamp":"2026-01-01T00:00:00Z"}}),
        json!({"type":"event_msg","payload":{"type":"user_message","message":text}}),
        json!({"type":"response_item","payload":{"type":"message","role":"user",
            "content":[{"type":"input_text","text":text}]}}),
    ];
    fs::write(
        sessions.join(format!("{id}.jsonl")),
        rows.map(|row| row.to_string()).join("\n") + "\n",
    )
    .unwrap();
}

#[test]
fn previews_reuses_selection_across_symlinked_roots() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let state = root.join("state");
    let session = state.join("sessions/target");
    for dir in [&state, &state.join("sessions"), &session] {
        fs::create_dir(dir).unwrap();
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    let home = root.join("codex");
    let alias = root.join("linked-codex");
    let other = root.join("other-codex");
    let target_id = "11111111-1111-4111-8111-111111111111";
    write_transcript(&home, target_id, "target prompt");
    write_transcript(
        &other,
        "22222222-2222-4222-8222-222222222222",
        "other prompt",
    );
    symlink(&home, &alias).unwrap();

    fs::write(
        session.join("session.json"),
        json!({"schema_version":"agent-session.session.v1","id":"target","agent":"codex",
            "mode":"interactive","cwd":"/work/example","tmux_session":"hs-preview",
            "created_at":"2000-01-01T00:00:00Z","updated_at":"2000-01-01T00:00:00Z",
            "runtime":{"kind":"tmux","tmux_session":"hs-preview","generation":1,
                "started_at":"2000-01-01T00:00:00Z","launch_id":"launch-target",
                "agent_profile_provider_config_dir":home},
            "provider_resume":{"provider":"codex","session_id":target_id,
                "captured_at":"2026-01-01T00:00:00Z","capture_method":"synthetic",
                "resume_args":["resume",target_id]}})
        .to_string(),
    )
    .unwrap();
    let tmux = root.join("tmux-fixture");
    fs::write(&tmux, "#!/bin/sh\n[ \"$1\" = has-session ]\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();

    let preview = |codex_home: &Path| {
        let output = Command::new(env!("CARGO_BIN_EXE_agent-session"))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", &root)
            .env("CODEX_HOME", codex_home)
            .env("AGENT_SESSION_STATE_DIR", &state)
            .env("AGENT_SESSION_TMUX_BIN", &tmux)
            .args(["previews", "target", "--format", "json"])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let mut data = serde_json::from_slice::<Value>(&output.stdout).unwrap()["data"].clone();
        data.as_object_mut()
            .unwrap()
            .remove("last_prompt_continuity");
        data
    };
    let cache = session.join("preview-source.json");
    let expected = preview(&home);
    assert_eq!(expected["last_prompt"]["text"], "target prompt");
    assert_eq!(expected["latest"][0]["text"], "target prompt");
    assert!(
        cache.is_file(),
        "canonical root should establish preview selection"
    );
    fs::remove_file(&cache).unwrap();

    assert_eq!(preview(&alias), expected);
    assert!(cache.is_file());
    let cached_inode = fs::metadata(&cache).unwrap().ino();
    assert_eq!(preview(&alias), expected);
    assert_eq!(fs::metadata(&cache).unwrap().ino(), cached_inode);

    fs::remove_file(&alias).unwrap();
    symlink(&other, &alias).unwrap();
    let retargeted = preview(&alias);
    assert_eq!(retargeted["history_error"], "history-not-found");
    assert_eq!(retargeted["start"], json!([]));
    assert_eq!(retargeted["latest"], json!([]));
}
