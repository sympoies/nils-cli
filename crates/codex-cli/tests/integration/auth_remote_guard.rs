use super::{CmdOutput, Fixture, fs, json, login, write_exe};
use pretty_assertions::{assert_eq, assert_ne};

const PULL: &[&str] = &[
    "auth",
    "remote",
    "pull",
    "--ssh",
    "authority",
    "--name",
    "next",
    "--access-only",
    "--write-active",
    "--format",
    "json",
];
const REFRESH: &[&str] = &["auth", "refresh", "--format", "json"];
const AUTO: &[&str] = &["auth", "auto-refresh", "--format", "json"];
const EXEC: &[&str] = &["agent", "prompt", "--runtime", "inherited", "example"];

fn remote() -> Fixture {
    let fx = Fixture::new();
    fs::write(fx.active(), login("a", "canary-outgoing")).unwrap();
    write_exe(
        &fx.path("bin"),
        "ssh",
        r#"#!/bin/sh
printf '%s\n' "$*" > "$STUB_LOG.ssh"
printf '%s\n' '{"tokens":{"access_token":"canary-imported"}}'
"#,
    );
    write_exe(
        &fx.path("bin"),
        "codex",
        r#"#!/bin/sh
case "$*" in
  "exec --help") echo '--ignore-user-config --ignore-rules --ephemeral --skip-git-repo-check --disable'; exit 0 ;;
  "features list"*) echo 'hooks plugins remote_plugin apps memories goals multi_agent workspace_dependencies'; exit 0 ;;
esac
printf '%s\n' "$*" > "$STUB_LOG"
"#,
    );
    fx
}

fn invoke(fx: &Fixture, args: &[&str]) -> CmdOutput {
    let output = fx.run_with(
        args,
        &[
            ("CODEX_AUTH_REMOTE_SSH", "authority"),
            ("CODEX_AUTH_REMOTE_NAME", "next"),
            ("CODEX_AUTO_REFRESH_ENABLED", "true"),
            ("CODEX_AUTO_REFRESH_MIN_DAYS", "0"),
            ("CODEX_ALLOW_DANGEROUS_ENABLED", "true"),
        ],
    );
    let ssh = fs::read_to_string(fx.path("codex.log.ssh")).unwrap();
    assert!(!ssh.contains("canary") && !fx.launches().contains("canary"));
    output
}

fn check_replacement(args: &[&str]) {
    let fx = remote();
    let output = invoke(&fx, args);
    assert_eq!(output.code, 0);
    assert!(
        fs::read_to_string(fx.active())
            .unwrap()
            .contains("canary-imported")
    );
    assert_eq!(!fx.launches().is_empty(), args == EXEC);
    assert!(
        fx.archived() == [login("a", "canary-outgoing")],
        "missing outgoing login"
    );
    let archives = fx.archives();
    assert_eq!(
        output.stderr_text(),
        format!(
            "codex: archived the unsaved login {} to {}\n",
            fx.active().display(),
            archives[0].display()
        )
    );
    if args != EXEC {
        let result = &output.stdout_json()["result"];
        assert_eq!(result["archived_files"], json!(archives));
        assert!(result.get("refreshed_at").is_none());
    }
    assert!(!fx.path("cache/auth.json.timestamp").exists());
    fs::write(fx.active(), login("a", "canary-outgoing")).unwrap();
    let again = invoke(&fx, args);
    assert_eq!(again.code, 0);
    assert!(again.stderr_text().is_empty());
    assert_eq!(fx.archives(), archives);
    if args != EXEC {
        assert!(
            again.stdout_json()["result"]
                .get("archived_files")
                .is_none()
        );
    }
}

#[test]
fn pull_preserves_unsaved_login() {
    check_replacement(PULL);
}
#[test]
fn configured_refresh_preserves_unsaved_login() {
    check_replacement(REFRESH);
}
#[test]
fn auto_refresh_preserves_unsaved_login() {
    check_replacement(AUTO);
}
#[test]
fn before_exec_preserves_unsaved_login() {
    check_replacement(EXEC);
}

#[test]
fn protection_failure_stops_exec_but_transport_failure_does_not() {
    let fx = remote();
    fs::write(fx.path("secrets/recovery"), "blocked").unwrap();
    for mode in ["inherited", "isolated"] {
        let output = invoke(&fx, &["agent", "prompt", "--runtime", mode, "example"]);
        assert!(fx.launches().is_empty(), "ran under a different login");
        assert_ne!(output.code, 0);
        assert!(output.stderr_text().contains("kept the current login"));
        assert!(fs::read_to_string(fx.active()).unwrap() == login("a", "canary-outgoing"));
    }
    write_exe(&fx.path("bin"), "ssh", "#!/bin/sh\nexit 1\n");
    assert_eq!(invoke(&fx, EXEC).code, 0);
    assert!(!fx.launches().is_empty());
}

#[test]
fn protection_errors_and_explicit_discard() {
    for args in [PULL, REFRESH, AUTO] {
        let fx = remote();
        fs::write(fx.path("secrets/recovery"), "blocked").unwrap();
        let output = invoke(&fx, args);
        assert_eq!(output.code, 1);
        let error = &output.stdout_json()["error"];
        assert_eq!(error["code"], "login-protection-failed");
        assert_eq!(error["details"]["auth_written"], false);
        assert!(fs::read_to_string(fx.active()).unwrap() == login("a", "canary-outgoing"));
        let discard = [args, &["--discard-unsaved"]].concat();
        if args == AUTO {
            assert_ne!(fx.run(&discard).code, 0);
        } else {
            assert_eq!(invoke(&fx, &discard).code, 0);
            assert!(
                fs::read_to_string(fx.active())
                    .unwrap()
                    .contains("canary-imported")
            );
        }
    }
}

#[test]
fn pull_compares_the_saved_token_and_refresh_order() {
    let active = login("a", "canary-outgoing");
    let different = login("a", "canary-saved");
    for (saved, archive) in [
        (active.clone(), false),
        (different.replace("2025-", "2026-"), false),
        (different.replace("2025-", "2024-"), true),
        (different.replace("2025-", "unknown-"), true),
        (login("other", "canary-outgoing"), true),
        (login("a", ""), true),
    ] {
        let fx = remote();
        fs::write(fx.path("secrets/saved.json"), &saved).unwrap();
        let output = invoke(&fx, PULL);
        assert_eq!(output.code, 0);
        assert_eq!(fx.archives().len(), usize::from(archive));
        assert_eq!(output.stderr_text().is_empty(), !archive);
        assert!(fs::read_to_string(fx.path("secrets/saved.json")).unwrap() == saved);
        let next = invoke(&fx, PULL);
        assert_eq!(next.code, 0);
        assert!(next.stderr_text().is_empty());
    }
}

#[test]
fn pull_refuses_unreadable_login_and_failed_lock() {
    let fx = remote();
    fs::create_dir(fx.path("auth.json.lock")).unwrap();
    let failure = invoke(&fx, PULL);
    assert_eq!(failure.code, 1);
    assert_eq!(
        failure.stdout_json()["error"]["details"]["auth_written"],
        false
    );
    assert!(fs::read_to_string(fx.active()).unwrap() == login("a", "canary-outgoing"));
    let fx = remote();
    fs::remove_file(fx.active()).unwrap();
    fs::create_dir(fx.active()).unwrap();
    let failure = invoke(&fx, PULL);
    assert_eq!(failure.code, 1);
    assert_eq!(
        failure.stdout_json()["error"]["code"],
        "login-protection-failed"
    );
    assert!(fx.active().is_dir());
}

#[test]
fn interrupted_exec_leaves_the_login_recoverable() {
    let fx = remote();
    write_exe(&fx.path("bin"), "codex", "#!/bin/sh\nkill -TERM $$\n");
    assert_ne!(invoke(&fx, EXEC).code, 0);
    assert!(fx.archived() == [login("a", "canary-outgoing")]);
}
