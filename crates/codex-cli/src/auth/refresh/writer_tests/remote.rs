// The exchange substitute only exists in the library test binary. Run the
// actual command handlers in separate copies, with pipes as barriers.
use super::{EXCHANGE, login};
use crate::auth;
use nils_test_support::http::{HttpResponse, LoopbackServer};
use nils_test_support::{EnvGuard, GlobalStateLock, write_exe};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, Command, Stdio};

const ACTION: &str = "NILS_TEST_WRITER_ACTION";
const OLD: &str = "2000-01-01T00:00:00Z";

fn contended() {
    let active = crate::paths::resolve_auth_file().unwrap();
    let file = fs::File::open(nils_common::secret_file_lock::lock_path(&active).unwrap()).unwrap();
    assert!(matches!(file.try_lock(), Err(fs::TryLockError::WouldBlock)));
    eprintln!("locking");
}

fn worker(action: &str) {
    match action {
        "active" | "rotate-export" | "shared-stamp" => {
            EXCHANGE.set(Some(Box::new(|token| {
                assert!(token == "initial");
                eprintln!("exchange");
                std::io::stdin().read_exact(&mut [0]).unwrap();
                Ok(json!({"refresh_token":"rotated"}).to_string())
            })));
            let rc = if action == "active" {
                auth::refresh::run_with_json(&[], false, true)
            } else {
                auth::remote::export("a", true, true, false)
            }
            .unwrap();
            assert_eq!(rc, 0);
        }
        "pull" | "pull-first" => {
            if action == "pull" {
                auth::writer::BEFORE_LOCK.set(Some(Box::new(contended)));
            }
            let rc = auth::remote::pull_with_json(
                Some("authority"),
                Some("a"),
                true,
                true,
                false,
                false,
                true,
            );
            assert_eq!(rc.unwrap(), 0);
        }
        "use" => {
            auth::writer::BEFORE_LOCK.set(Some(Box::new(contended)));
            assert_eq!(auth::use_secret::run("a").unwrap(), 0);
        }
        "refresh" | "stored" | "export" => {
            auth::writer::BEFORE_LOCK.set(Some(Box::new(contended)));
            EXCHANGE.set(Some(Box::new(|token| {
                assert!(token == "rotated");
                Ok(json!({"access_token":"second"}).to_string())
            })));
            let rc = match action {
                "refresh" => auth::refresh::run_silent(&[]),
                "stored" => auth::refresh::run_silent(&["a.json".into()]),
                _ => auth::remote::export("a", true, true, false),
            };
            assert_eq!(rc.unwrap(), 0);
            assert!(EXCHANGE.take().is_none());
        }
        "other" => {
            EXCHANGE.set(Some(Box::new(|token| {
                assert!(token == "independent");
                Ok(json!({"refresh_token":"other-rotation"}).to_string())
            })));
            assert_eq!(auth::refresh::run_silent(&["b.json".into()]).unwrap(), 0);
        }
        "mirror" => {
            let state = GlobalStateLock::new();
            let server = LoopbackServer::new().unwrap();
            server.add_route("GET", "/wham/usage", HttpResponse::new(200,
                r#"{"rate_limit":{"secondary_window":{"limit_window_seconds":604800,"used_percent":12,"reset_at":2000500000}}}"#));
            let _url = EnvGuard::set(&state, "CODEX_CHATGPT_BASE_URL", &server.url());
            contended();
            let options = crate::rate_limits::RateLimitsOptions {
                all: true,
                json: true,
                usage_only: true,
                ..Default::default()
            };
            assert_eq!(crate::rate_limits::run(&options).unwrap(), 0);
        }
        "access-only" => {
            // Pause after discovery. A stale exchange would panic because no
            // handler is installed.
            auth::writer::BEFORE_LOCK.set(Some(Box::new(|| {
                eprintln!("discovered");
                std::io::stdin().read_exact(&mut [0]).unwrap();
            })));
            assert_eq!(auth::refresh::run_with_json(&[], false, true).unwrap(), 2);
        }
        _ => unreachable!(),
    }
}

fn start(root: &Path, action: &str) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "auth::refresh::writer_tests::remote::pull_during_active_refresh",
            "--nocapture",
            "--quiet",
        ])
        .env_clear()
        .env(ACTION, action)
        .env("PATH", root)
        .env("HOME", root)
        .env(
            "CODEX_AUTH_FILE",
            root.join(if action == "shared-stamp" {
                "a.json"
            } else {
                "auth.json"
            }),
        )
        .env("CODEX_SECRET_DIR", root.join("secrets"))
        .env("CODEX_SECRET_CACHE_DIR", root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

fn signal(child: &mut Child) -> String {
    let mut line = String::new();
    BufReader::new(child.stderr.as_mut().unwrap())
        .read_line(&mut line)
        .unwrap();
    line
}

fn payload(bytes: &[u8]) -> Value {
    std::str::from_utf8(bytes)
        .unwrap()
        .lines()
        .find_map(|line| serde_json::from_str(line).ok())
        .unwrap()
}

fn document(path: &Path) -> Value {
    crate::json::read_json(path).unwrap()
}

#[test]
fn pull_during_active_refresh() {
    if let Ok(action) = std::env::var(ACTION) {
        return worker(&action);
    }
    let dir = setup();
    let root = dir.path();
    let active = root.join("auth.json");
    let stored = root.join("secrets/a.json");
    let mut refresh = start(root, "active");
    assert_eq!(signal(&mut refresh), "exchange\n");
    let mut pull = start(root, "pull");
    // An unlocked pull closes the pipe after replacing the login. A guarded
    // pull reaches the acquisition barrier while the exchange is in flight.
    let barrier = signal(&mut pull);
    let result = resume(refresh);
    assert!(pull.wait().unwrap().success());
    let envelope = payload(&result.stdout);
    assert_eq!(envelope["error"]["code"].as_str(), None);
    assert!(result.status.success());
    assert_eq!(barrier, "locking\n");
    assert!(document(&stored)["tokens"]["refresh_token"] == "rotated");
    assert!(document(&active)["tokens"]["access_token"] == "remote");
    assert_eq!(
        fs::read_to_string(root.join("auth.json.timestamp")).unwrap(),
        "2025-01-01T00:00:00Z"
    );
}

#[test]
fn pull_before_active_refresh_discards_stale_input() {
    let dir = setup();
    let root = dir.path();
    let stored = root.join("secrets/a.json");
    let mut refresh = start(root, "access-only");
    assert_eq!(signal(&mut refresh), "discovered\n");
    assert!(start(root, "pull-first").wait().unwrap().success());
    let after = resume(refresh);
    assert!(after.status.success());
    assert_eq!(
        payload(&after.stdout)["error"]["code"],
        "refresh-token-missing"
    );
    assert!(document(&stored)["tokens"]["refresh_token"] == "initial");
    assert!(document(&root.join("auth.json"))["tokens"]["access_token"] == "remote");
}

fn resume(mut child: Child) -> std::process::Output {
    child.stdin.take().unwrap().write_all(&[1]).unwrap();
    child.wait_with_output().unwrap()
}

fn setup() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("secrets")).unwrap();
    let active = root.join("auth.json");
    let stored = root.join("secrets/a.json");
    fs::write(&active, login("initial", OLD)).unwrap();
    fs::copy(&active, &stored).unwrap();
    write_exe(
        root,
        "ssh",
        r#"#!/bin/sh
printf '%s\n' '{"tokens":{"access_token":"remote","id_token":"e30.eyJzdWIiOiJhIn0.sig"},"last_refresh":"2025-01-01T00:00:00Z"}'
"#,
    );

    dir
}

#[test]
fn competing_processes_reread_after_rotation() {
    for action in ["refresh", "stored", "use", "export", "mirror"] {
        let dir = setup();
        let root = dir.path();
        let first_action = if action == "mirror" {
            // Export updates a and active. Only the rate-limit mirror can
            // propagate the new token to the second matching profile.
            fs::copy(root.join("auth.json"), root.join("secrets/c.json")).unwrap();
            "rotate-export"
        } else {
            "active"
        };
        let mut first = start(root, first_action);
        assert_eq!(signal(&mut first), "exchange\n");
        let mut second = start(root, action);
        let barrier = signal(&mut second);
        assert!(resume(first).status.success());
        let result = second.wait_with_output().unwrap();
        assert_eq!(barrier, "locking\n", "{action}");
        assert!(result.status.success(), "{action}");
        let active = document(&root.join("auth.json"));
        let stored = document(&root.join("secrets/a.json"));
        assert!(active["tokens"]["refresh_token"] == "rotated", "{action}");
        assert!(stored["tokens"]["refresh_token"] == "rotated", "{action}");
        if matches!(action, "refresh" | "stored" | "export") {
            assert!(stored["tokens"]["access_token"] == "second");
        }
        if action == "mirror" {
            assert!(document(&root.join("secrets/c.json"))["tokens"]["refresh_token"] == "rotated");
        }
        if action == "export" {
            let value = payload(&result.stdout);
            assert!(active["tokens"]["access_token"] == "second");
            assert!(value["tokens"]["access_token"] == "second");
            assert!(value["tokens"].get("refresh_token").is_none());
        }
    }
}

#[test]
fn unrelated_export_account_can_refresh_during_exchange() {
    let dir = setup();
    let root = dir.path();
    let other = root.join("secrets/b.json");
    fs::write(
        &other,
        login("independent", OLD).replace("eyJzdWIiOiJhIn0", "eyJzdWIiOiJiIn0"),
    )
    .unwrap();
    let mut export = start(root, "rotate-export");
    assert_eq!(signal(&mut export), "exchange\n");
    let other_result = start(root, "other").wait_with_output().unwrap();
    let result = resume(export);
    assert!(other_result.status.success() && result.status.success());
    assert!(document(&other)["tokens"]["refresh_token"] == "other-rotation");
    for path in ["auth.json", "secrets/a.json"] {
        assert!(document(&root.join(path))["tokens"]["refresh_token"] == "rotated");
    }
}

#[test]
fn export_refusal_preserves_active_and_still_returns_access_only() {
    for (when, reason, action, name) in [
        (
            "invalid",
            "refresh-order-unknown",
            "rotate-export",
            "auth.json",
        ),
        ("invalid", "refresh-order-unknown", "shared-stamp", "a.json"),
        (
            "2099-01-01T00:00:00Z",
            "secret-older-than-active",
            "rotate-export",
            "auth.json",
        ),
    ] {
        let dir = setup();
        let root = dir.path();
        let active = root.join(name);
        let previous = login("protected", when);
        fs::write(&active, &previous).unwrap();
        let stamp = root.join(format!("{name}.timestamp"));
        fs::write(&stamp, "unchanged").unwrap();
        let mut export = start(root, action);
        assert_eq!(signal(&mut export), "exchange\n");
        let result = resume(export);
        assert!(result.status.success());
        let stderr = std::str::from_utf8(&result.stderr).unwrap();
        assert!(stderr.contains(reason));
        assert!(!stderr.contains("protected") && !stderr.contains("rotated"));
        let value = payload(&result.stdout);
        assert!(value["tokens"]["access_token"] == "old");
        assert!(value["tokens"].get("refresh_token").is_none());
        assert!(fs::read(&active).unwrap() == previous.as_bytes());
        assert_eq!(fs::read_to_string(stamp).unwrap(), "unchanged");
        assert!(document(&root.join("secrets/a.json"))["tokens"]["refresh_token"] == "rotated");
    }
}
