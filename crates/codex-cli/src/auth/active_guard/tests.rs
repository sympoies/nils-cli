use super::*;
use crate::auth::{use_secret, writer::BEFORE_LOCK};
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::assert_eq;
use serde_json::json;
use std::cell::RefCell;

thread_local! {
    pub(super) static AFTER_PROTECT: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

fn login(account: &str, refresh: &str) -> String {
    json!({"tokens": {
        // {"sub":"a"}
        "id_token": "e30.eyJzdWIiOiJhIn0.sig",
        "account_id": account,
        "refresh_token": refresh,
    }})
    .to_string()
}

/// An unsaved active login and one saved login, `next.json`.
fn fixture(lock: &GlobalStateLock) -> (tempfile::TempDir, Vec<EnvGuard>, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let active = root.join("auth.json");
    let secrets = root.join("secrets");
    fs::create_dir(&secrets).unwrap();
    fs::write(secrets.join("next.json"), login("next", "next")).unwrap();
    fs::write(&active, login("a", "first")).unwrap();
    let mut env: Vec<_> = [
        ("CODEX_AUTH_FILE", &active),
        ("CODEX_SECRET_DIR", &secrets),
        ("CODEX_SECRET_CACHE_DIR", &root.join("cache")),
        ("CODEX_HOME", &root.join("upstream")),
    ]
    .into_iter()
    .map(|(key, path)| EnvGuard::set(lock, key, path.to_str().unwrap()))
    .collect();
    env.push(EnvGuard::remove(lock, "CODEX_AUTH_LOCK_DIR"));
    (dir, env, active)
}

fn archived(dir: &tempfile::TempDir) -> Vec<String> {
    fs::read_dir(dir.path().join("secrets/recovery"))
        .into_iter()
        .flatten()
        .map(|entry| fs::read_to_string(entry.unwrap().path()).unwrap())
        .collect()
}

fn write_later(path: &Path, contents: String) -> Box<dyn FnOnce()> {
    let path = path.to_owned();
    Box::new(move || fs::write(path, contents).unwrap())
}

#[test]
fn a_token_rotated_while_waiting_for_the_lock_is_the_one_archived() {
    let lock = GlobalStateLock::new();
    for command in ["use", "login"] {
        let (dir, _env, active) = fixture(&lock);
        BEFORE_LOCK.set(Some(write_later(&active, login("a", "rotated"))));
        if command == "use" {
            assert_eq!(use_secret::run("next").unwrap(), 0);
        } else {
            assert_eq!(before_upstream_login().unwrap().len(), 1);
        }
        assert_eq!(archived(&dir), [login("a", "rotated")]);
    }
}

#[test]
fn another_account_that_appears_while_waiting_stops_the_replacement() {
    let lock = GlobalStateLock::new();
    for command in ["use", "login"] {
        let (dir, _env, active) = fixture(&lock);
        let other = login("other", "other");
        BEFORE_LOCK.set(Some(write_later(&active, other.clone())));
        if command == "use" {
            assert_eq!(use_secret::run("next").unwrap(), 1);
        } else {
            before_upstream_login().unwrap_err();
        }
        assert_eq!(fs::read_to_string(&active).unwrap(), other);
        assert!(archived(&dir).is_empty());
    }
}

#[test]
fn a_login_written_by_an_outside_program_after_the_archive_is_kept() {
    let lock = GlobalStateLock::new();
    let (dir, _env, active) = fixture(&lock);
    let outside = login("a", "outside");
    AFTER_PROTECT.set(Some(write_later(&active, outside.clone())));
    assert_eq!(use_secret::run("next").unwrap(), 1);
    assert_eq!(fs::read_to_string(&active).unwrap(), outside);
    assert_eq!(archived(&dir), [login("a", "first")]);
}

#[test]
fn remote_pull_protects_the_locked_snapshot_and_rechecks_before_writing() {
    let lock = GlobalStateLock::new();
    let (dir, _env, active) = fixture(&lock);
    nils_test_support::write_exe(
        dir.path(),
        "ssh",
        r#"#!/bin/sh
echo '{"tokens":{"access_token":"incoming"}}'
"#,
    );
    let _path = nils_test_support::prepend_path(&lock, dir.path());
    BEFORE_LOCK.set(Some(write_later(&active, login("a", "rotated"))));
    AFTER_PROTECT.set(Some(write_later(&active, login("a", "outside"))));
    let failure =
        crate::auth::remote::pull_access_only_to_active("authority", "next", false, false)
            .unwrap_err();
    assert_eq!(failure.code, "login-protection-failed");
    assert_eq!(failure.details.unwrap()["auth_written"], false);
    assert!(fs::read_to_string(&active).unwrap() == login("a", "outside"));
    assert!(archived(&dir) == [login("a", "rotated")]);
}
