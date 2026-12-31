use nils_common::secret_file_lock;
use nils_test_support::{EnvGuard, GlobalStateLock};
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::json;
use std::cell::RefCell;
use std::fs;
use std::sync::{Arc, Barrier};

type Exchange = Box<dyn FnOnce(&str) -> Result<String, ()>>;
thread_local! {
    static EXCHANGE: RefCell<Option<Exchange>> = const { RefCell::new(None) };
}

pub(super) fn exchange(token: &str) -> Result<(reqwest::StatusCode, String), ()> {
    EXCHANGE.take().expect("unexpected token request")(token)
        .map(|response| (reqwest::StatusCode::OK, response))
}

fn login(token: &str, when: &str) -> String {
    json!({
        "tokens": {"id_token":"e30.eyJzdWIiOiJhIn0.sig", "access_token":"old", "refresh_token":token},
        "last_refresh":when
    }).to_string()
}

fn fixture(
    lock: &GlobalStateLock,
) -> (
    tempfile::TempDir,
    Vec<EnvGuard>,
    std::path::PathBuf,
    std::path::PathBuf,
) {
    let dir = tempfile::tempdir().unwrap();
    let active = dir.path().join("auth.json");
    let secrets = dir.path().join("secrets");
    fs::create_dir(&secrets).unwrap();
    let stored = secrets.join("a.json");
    let auth = EnvGuard::set(lock, "CODEX_AUTH_FILE", active.to_str().unwrap());
    let profiles = EnvGuard::set(lock, "CODEX_SECRET_DIR", secrets.to_str().unwrap());
    let cache = EnvGuard::set(lock, "CODEX_SECRET_CACHE_DIR", dir.path().to_str().unwrap());
    let locks = EnvGuard::remove(lock, "CODEX_AUTH_LOCK_DIR");
    let ssh = EnvGuard::remove(lock, "CODEX_AUTH_REMOTE_SSH");
    let name = EnvGuard::remove(lock, "CODEX_AUTH_REMOTE_NAME");
    (
        dir,
        vec![auth, profiles, cache, locks, ssh, name],
        active,
        stored,
    )
}

#[test]
fn sync_rotation_survives_in_flight_refresh() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    fs::write(&stored, login("initial", "2000-01-01T00:00:00Z")).unwrap();
    fs::write(&active, login("rotated", "2099-01-01T00:00:00Z")).unwrap();

    let entered = Arc::new(Barrier::new(2));
    let release = Arc::new(Barrier::new(2));
    let worker = std::thread::spawn({
        let entered = entered.clone();
        let release = release.clone();
        move || {
            EXCHANGE.set(Some(Box::new(move |token| {
                entered.wait();
                release.wait();
                assert!(token == "initial");
                Ok(json!({"access_token":"fresh"}).to_string())
            })));
            super::run_silent(&["a.json".into()]).unwrap()
        }
    });
    entered.wait();
    // Probe the same advisory lock without a timing assumption. With exclusion
    // sync must wait for the exchange. Without it, finish sync before resuming.
    let probe = fs::File::create(secret_file_lock::lock_path(&stored).unwrap()).unwrap();
    let excluded = matches!(probe.try_lock(), Err(fs::TryLockError::WouldBlock));
    drop(probe);
    if excluded {
        release.wait();
    }
    let synced = crate::auth::sync::run();
    if !excluded {
        release.wait();
    }
    assert_eq!(synced.unwrap(), 0);
    assert_eq!(worker.join().unwrap(), 0);
    let saved = crate::json::read_json(&stored).unwrap();
    assert!(saved["tokens"]["refresh_token"] == "rotated");
    assert!(excluded);
}

#[test]
fn lost_response_fails_once_and_releases_the_writer_lock() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    let initial = login("initial", "2000-01-01T00:00:00Z");
    fs::write(&stored, &initial).unwrap();
    fs::write(&active, &initial).unwrap();
    EXCHANGE.set(Some(Box::new(|_| Err(()))));
    assert_eq!(super::run_silent(&[]).unwrap(), 3);
    assert!(EXCHANGE.take().is_none());
    assert!(fs::read(&active).unwrap() == initial.as_bytes());
    assert!(fs::read(&stored).unwrap() == initial.as_bytes());
    let _held = secret_file_lock::lock_many(&[&active, &stored]).unwrap();
}

#[test]
fn refresh_uses_the_latest_merge_base_and_protects_changed_inputs() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    let initial = login("initial", "2000-01-01T00:00:00Z");
    for change in ["metadata", "account_id", "refresh_token"] {
        fs::write(&active, &initial).unwrap();
        fs::write(&stored, &initial).unwrap();
        let path = active.clone();
        EXCHANGE.set(Some(Box::new(move |_| {
            let mut updated = crate::json::read_json(&path).unwrap();
            updated["tokens"][change] = "changed".into();
            fs::write(&path, updated.to_string()).unwrap();
            Ok(json!({"refresh_token":"rotated","access_token":"fresh"}).to_string())
        })));
        let code = super::run_silent(&[]).unwrap();
        let result = crate::json::read_json(&active).unwrap();
        assert!(result["tokens"][change] == "changed");
        if change == "metadata" {
            assert_eq!(code, 0);
            assert!(result["tokens"]["refresh_token"] == "rotated");
            assert!(fs::read(&active).unwrap() == fs::read(&stored).unwrap());
        } else {
            assert_ne!(code, 0);
            assert!(result["tokens"]["access_token"] == "old");
            assert!(fs::read(&stored).unwrap() == initial.as_bytes());
        }
    }
}

#[test]
fn waiting_refresh_rechecks_the_login_and_eligibility() {
    let lock = GlobalStateLock::new();
    let _enabled = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_ENABLED", "true");
    let _age = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_MIN_DAYS", "5");
    let args = ["a.json".to_string()];
    for reason in ["manual", "unauthorized", "auto"] {
        let (dir, _env, _active, stored) = fixture(&lock);
        fs::write(dir.path().join("a.json.timestamp"), "2000-01-01T00:00:00Z").unwrap();
        let held = secret_file_lock::lock(&stored).unwrap();
        fs::write(&stored, login("initial", "2000-01-01T00:00:00Z")).unwrap();
        let path = stored.clone();
        crate::auth::writer::BEFORE_LOCK.set(Some(Box::new(move || {
            let when = chrono::Utc::now().to_rfc3339();
            let updated = login("rotated", &when).replace("old", "fresh");
            fs::write(path, updated).unwrap();
            drop(held);
        })));
        let rc = match reason {
            "auto" => crate::auth::auto_refresh::run_with_json(true),
            "unauthorized" => super::after_unauthorized(&args, true, "old"),
            _ => {
                EXCHANGE.set(Some(Box::new(|token| {
                    assert!(token == "rotated");
                    Ok(json!({"refresh_token":"next"}).to_string())
                })));
                super::run_silent(&args)
            }
        };
        assert_eq!(rc.unwrap(), 0);
        assert!(crate::auth::writer::BEFORE_LOCK.take().is_none());
        let result = crate::json::read_json(&stored).unwrap();
        let expected = if reason == "manual" {
            "next"
        } else {
            "rotated"
        };
        assert!(result["tokens"]["refresh_token"] == expected);
    }
}

#[test]
fn waiting_active_refresh_does_not_replay_a_token_rotated_in_a_matching_profile() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    let initial = login("initial", "2000-01-01T00:00:00Z");
    fs::write(&active, &initial).unwrap();
    fs::write(&stored, &initial).unwrap();
    let held = secret_file_lock::lock(&stored).unwrap();
    crate::auth::writer::BEFORE_LOCK.set(Some(Box::new(move || {
        fs::write(stored, login("rotated", "2026-01-01T00:00:00Z")).unwrap();
        drop(held);
    })));
    assert_ne!(super::run_silent(&[]).unwrap(), 0);
    assert!(fs::read(&active).unwrap() == initial.as_bytes());
}

#[test]
fn unrelated_profile_refresh_proceeds_while_active_account_is_locked() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    let first = login("first", "2000-01-01T00:00:00Z");
    fs::write(&active, &first).unwrap();
    let mut other: serde_json::Value = serde_json::from_str(&first).unwrap();
    other["tokens"]["account_id"] = "other".into();
    other["tokens"]["refresh_token"] = "second".into();
    fs::write(&stored, other.to_string()).unwrap();
    let _held = secret_file_lock::lock(&active).unwrap();
    EXCHANGE.set(Some(Box::new(|token| {
        assert!(token == "second");
        Ok(json!({"refresh_token":"next"}).to_string())
    })));
    assert_eq!(super::run_silent(&["a.json".into()]).unwrap(), 0);
    assert!(fs::read(&active).unwrap() == first.as_bytes());
    assert!(crate::json::read_json(&stored).unwrap()["tokens"]["refresh_token"] == "next");
}

#[test]
fn auto_refresh_does_not_replay_a_lost_exchange_through_another_copy() {
    let lock = GlobalStateLock::new();
    let (_dir, _env, active, stored) = fixture(&lock);
    let _enabled = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_ENABLED", "true");
    let _age = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_MIN_DAYS", "5");
    let initial = login("initial", "2000-01-01T00:00:00Z");
    fs::write(&active, &initial).unwrap();
    fs::write(&stored, &initial).unwrap();
    EXCHANGE.set(Some(Box::new(|_| Err(()))));
    assert_eq!(crate::auth::auto_refresh::run_with_json(true).unwrap(), 1);
    assert!(EXCHANGE.take().is_none());
    assert!(fs::read(&active).unwrap() == initial.as_bytes());
    assert!(fs::read(&stored).unwrap() == initial.as_bytes());
}

#[test]
fn timestamp_failure_keeps_rotation_and_releases_locks() {
    let lock = GlobalStateLock::new();
    let (dir, _env, active, stored) = fixture(&lock);
    let initial = login("initial", "2000-01-01T00:00:00Z");
    fs::write(&active, &initial).unwrap();
    fs::write(&stored, &initial).unwrap();
    fs::create_dir(dir.path().join("auth.json.timestamp")).unwrap();
    EXCHANGE.set(Some(Box::new(|_| {
        Ok(json!({"refresh_token":"rotated"}).to_string())
    })));
    assert_eq!(super::run_silent(&[]).unwrap(), 6);
    assert!(crate::json::read_json(&active).unwrap()["tokens"]["refresh_token"] == "rotated");
    let _released = secret_file_lock::lock_many(&[&active, &stored]).unwrap();
}

#[test]
fn sync_timeout_leaves_the_entire_matching_set_untouched() {
    let lock = GlobalStateLock::new();
    let (dir, _env, active, stored) = fixture(&lock);
    let duplicate = stored.with_file_name("b.json");
    let old = login("initial", "2000-01-01T00:00:00Z");
    let rotated = login("rotated", "2001-01-01T00:00:00Z");
    fs::write(&active, &rotated).unwrap();
    fs::write(&stored, &old).unwrap();
    fs::write(&duplicate, &old).unwrap();
    let _held = secret_file_lock::lock(&duplicate).unwrap();
    let start = std::time::Instant::now();
    let error = crate::auth::sync::sync(&active).unwrap_err();
    assert!(error.to_string().contains("another writer holds"));
    assert!(start.elapsed() < std::time::Duration::from_secs(20));
    for file in [&stored, &duplicate] {
        assert!(fs::read(file).unwrap() == old.as_bytes());
    }
    for name in [
        "a.json.timestamp",
        "b.json.timestamp",
        "auth.json.timestamp",
    ] {
        assert!(!dir.path().join(name).exists());
    }
    let _released = secret_file_lock::lock_many(&[&active, &stored]).unwrap();
}

#[test]
fn malformed_exchange_cannot_mark_the_login_refreshed() {
    let lock = GlobalStateLock::new();
    let (dir, _env, active, _stored) = fixture(&lock);
    let initial = login("initial", "2000-01-01T00:00:00Z");
    fs::write(&active, &initial).unwrap();
    for body in ["{", "{}"] {
        EXCHANGE.set(Some(Box::new(move |_| Ok(body.into()))));
        assert_eq!(super::run_silent(&[]).unwrap(), 4);
        assert!(fs::read(&active).unwrap() == initial.as_bytes());
        assert!(!dir.path().join("auth.json.timestamp").exists());
    }
}

#[test]
fn refresh_json_reports_nested_sync_refusal() {
    // Run the test-only exchange in a child so the parent can inspect the
    // actual command envelope without redirecting other tests' stdout.
    const CHILD: &str = "NILS_TEST_REFRESH_REFUSAL";
    if let Ok(action) = std::env::var(CHILD) {
        let lock = GlobalStateLock::new();
        let (dir, _env, active, stored) = fixture(&lock);
        let _enabled = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_ENABLED", "true");
        let _age = EnvGuard::set(&lock, "CODEX_AUTO_REFRESH_MIN_DAYS", "5");
        let initial = login("synthetic-initial", "invalid");
        fs::write(&active, &initial).unwrap();
        fs::write(&stored, &initial).unwrap();
        fs::write(dir.path().join("a.json.timestamp"), "2099-01-01T00:00:00Z").unwrap();
        EXCHANGE.set(Some(Box::new(|_| {
            Ok(json!({"refresh_token":"synthetic-new"}).to_string())
        })));
        let rc = if action == "refresh" {
            super::run_with_json(&[], true)
        } else {
            crate::auth::auto_refresh::run_with_json(true)
        };
        assert_eq!(rc.unwrap(), 0);
        assert!(EXCHANGE.take().is_none());
        assert!(fs::read(&stored).unwrap() == initial.as_bytes());
        return;
    }
    for action in ["refresh", "auto-refresh"] {
        let child = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "auth::refresh::writer_tests::refresh_json_reports_nested_sync_refusal",
                "--nocapture",
                "--quiet",
            ])
            .env(CHILD, action)
            .output()
            .unwrap();
        assert!(child.status.success());
        assert!(child.stderr.is_empty());
        let text = String::from_utf8(child.stdout).unwrap();
        assert!(!text.contains("synthetic-"));
        let envelopes: Vec<serde_json::Value> = text
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect();
        assert_eq!(envelopes.len(), 1);
        let payload = &envelopes[0];
        assert_eq!(payload["command"], format!("auth {action}"));
        assert_eq!(payload["ok"], true);
        let refused = &payload["result"]["refused"];
        assert!(refused.is_array());
        assert_eq!(refused.as_array().unwrap().len(), 1);
        assert_eq!(refused[0]["reason"], "refresh-order-unknown");
        assert!(refused[0]["file"].as_str().unwrap().ends_with("/a.json"));
    }
}
