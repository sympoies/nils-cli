// CLI process boundaries. Races requiring a paused synthetic exchange run in
// auth::refresh::writer_tests::remote so the shipped binary has no test endpoint.
use nils_test_support::{bin, write_exe};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Read;
use std::os::unix::{ffi::OsStrExt, fs::symlink};
use std::path::Path;
use std::process::{Command, Stdio};

const PULL: &[&str] = &[
    "auth",
    "remote",
    "pull",
    "--ssh",
    "authority",
    "--name",
    "a",
    "--access-only",
    "--write-active",
    "--format",
    "json",
];
const EXPORT: &[&str] = &["auth", "remote", "export", "--name", "a", "--access-only"];

fn cli(root: &Path, args: &[&str]) -> Command {
    let mut cmd = Command::new(bin::resolve("codex-cli"));
    cmd.args(args)
        .env_clear()
        .env("HOME", root)
        .env("PATH", root)
        .env("CODEX_AUTH_FILE", root.join("alias/auth.json"))
        .env("CODEX_SECRET_DIR", root.join("secrets"))
        .env("CODEX_SECRET_CACHE_DIR", root);
    cmd
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    symlink(root, root.join("alias")).unwrap();
    fs::create_dir(root.join("secrets")).unwrap();
    fs::write(
        root.join("auth.json"),
        r#"{"tokens":{"access_token":"local"}}"#,
    )
    .unwrap();
    fs::write(root.join("auth.json.timestamp"), "original").unwrap();
    fs::write(
        root.join("secrets/a.json"),
        r#"{"tokens":{"access_token":"saved","refresh_token":"private"}}"#,
    )
    .unwrap();
    write_exe(
        root,
        "ssh",
        r#"#!/bin/sh
set -eu
if [ -n "${USE_BIN:-}" ]; then
    "$USE_BIN" auth use a >/dev/null
    read -r login < "$CODEX_AUTH_FILE" || [ -n "$login" ]
    printf '%s' "$login" > "$HOME/during-ssh"
fi
printf '%s\n' '{"tokens":{"access_token":"remote"},"last_refresh":"2025-01-01T00:00:00Z"}'
"#,
    );
    dir
}

#[test]
fn pull_allows_use_to_finish_inside_fake_ssh() {
    let dir = setup();
    let root = dir.path();
    let result = cli(root, PULL)
        .env("USE_BIN", bin::resolve("codex-cli"))
        .output()
        .unwrap();
    assert!(result.status.success());
    assert!(
        fs::read(root.join("during-ssh")).unwrap()
            == fs::read(root.join("secrets/a.json")).unwrap()
    );
    let active = codex_cli::json::read_json(&root.join("auth.json")).unwrap();
    assert!(active["tokens"]["access_token"] == "remote");
    assert!(!codex_cli::runtime::auth::auth_json_has_real_refresh_token(
        &active
    ));
    assert_eq!(
        fs::read_to_string(root.join("auth.json.timestamp")).unwrap(),
        "2025-01-01T00:00:00Z"
    );
}

fn external_holder(configured: bool) {
    let dir = setup();
    let root = dir.path();
    let active = root.join("auth.json");
    let before = fs::read(&active).unwrap();
    let mut pull = cli(root, PULL);
    // Resolve independently of the library. The CLI sees an aliased parent.
    let path = if configured {
        let locks = root.join("locks");
        fs::create_dir(&locks).unwrap();
        pull.env("CODEX_AUTH_LOCK_DIR", &locks);
        let digest = Sha256::digest(active.canonicalize().unwrap().as_os_str().as_bytes());
        let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
        locks.join(format!("{hex}.lock"))
    } else {
        root.join("auth.json.lock")
    };
    let holder = fs::File::create(&path).unwrap();
    holder.lock().unwrap();
    let result = pull.output().unwrap();
    assert_eq!(result.status.code(), Some(1));
    assert!(result.stderr.is_empty());
    let error = &serde_json::from_slice::<Value>(&result.stdout).unwrap()["error"];
    assert_eq!(error["code"], "active-auth-write-failed");
    assert_eq!(error["details"]["auth_written"], false);
    assert_eq!(error["details"]["phase"], "auth-file");
    assert!(
        error["message"]
            .as_str()
            .unwrap()
            .contains("another writer holds")
    );
    assert!(fs::read(&active).unwrap() == before);
    assert_eq!(
        fs::read_to_string(root.join("auth.json.timestamp")).unwrap(),
        "original"
    );
    drop(holder);
    assert!(pull.output().unwrap().status.success());
    assert!(path.is_file());
    assert!(codex_cli::json::read_json(&active).unwrap()["tokens"]["access_token"] == "remote");
}

#[test]
fn sibling_flock_excludes_pull() {
    external_holder(false);
}

#[test]
fn configured_flock_excludes_pull() {
    external_holder(true);
}

#[test]
fn export_fails_closed_and_releases_before_blocked_stdout() {
    let dir = setup();
    let root = dir.path();
    let failed = cli(root, EXPORT)
        .env("CODEX_AUTH_LOCK_DIR", root.join("missing"))
        .output()
        .unwrap();
    assert_eq!(failed.status.code(), Some(1));
    assert!(failed.stdout.is_empty());
    assert!(
        String::from_utf8(failed.stderr)
            .unwrap()
            .contains("credential lock")
    );

    // Larger than a pipe. Once the first byte arrives, the rest cannot drain
    // until this process reads again.
    let original = "x".repeat(2 * 1024 * 1024);
    let stored = root.join("secrets/a.json");
    fs::write(
        &stored,
        json!({"tokens":{"access_token":original}}).to_string(),
    )
    .unwrap();
    let mut child = cli(root, EXPORT).stdout(Stdio::piped()).spawn().unwrap();
    let mut bytes = vec![0];
    let mut pipe = child.stdout.take().unwrap();
    pipe.read_exact(&mut bytes).unwrap();
    let holder = fs::File::open(root.join("secrets/a.json.lock")).unwrap();
    holder.try_lock().unwrap();
    fs::write(stored, r#"{"tokens":{"access_token":"replacement"}}"#).unwrap();
    pipe.read_to_end(&mut bytes).unwrap();
    assert!(child.wait().unwrap().success());
    assert!(serde_json::from_slice::<Value>(&bytes).unwrap()["tokens"]["access_token"] == original);
}
