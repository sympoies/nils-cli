//! Terminal guard for `auth remote export`.
//!
//! The export payload carries live access tokens, and its only destination is
//! stdout. An operator who mistypes a redirect therefore watches the tokens
//! scroll past into the terminal and into whatever records it, so a terminal
//! stdout is refused unless the operator asks for it explicitly.

use crate::support::*;
use nils_common::provider_runtime::remote::TTY_REFUSAL;
use nils_test_support::cmd::CmdOptions;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::fs::File;
use std::path::PathBuf;
use std::process::{Command, Stdio};

const FUTURE_MS: i64 = 4_102_444_800_000; // 2100-01-01

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(root.join("claude-secrets")).expect("secret dir");
        Self {
            _tmp: tmp,
            root: root.clone(),
        }
    }

    fn secret_dir(&self) -> PathBuf {
        self.root.join("claude-secrets")
    }

    fn options(&self) -> CmdOptions {
        base_options(&self.root)
            .with_env("CLAUDE_SECRET_DIR", &path_str(&self.secret_dir()))
            .with_env("CLAUDE_AUTH_KEYCHAIN", "off")
    }

    fn write_profile(&self, name: &str, access: &str, refresh: &str) {
        std::fs::write(
            self.secret_dir().join(format!("{name}.json")),
            serde_json::to_vec(&json!({
                "claudeAiOauth": {
                    "accessToken": access,
                    "refreshToken": refresh,
                    "expiresAt": FUTURE_MS
                },
                "oauthAccount": { "accountUuid": format!("{name}-uuid") }
            }))
            .expect("json"),
        )
        .expect("write profile");
    }
}

/// One run whose stdout was a pseudo-terminal.
type TerminalRun = nils_test_support::pty::TerminalOutput;

/// A `claude-cli` command on the same hermetic baseline as every other child
/// this crate spawns, so neither run can read or damage the caller's real home.
///
/// The caller keeps `home` alive until the child has exited: the child's `HOME`
/// and config roots live inside it.
fn fixture_command(
    home: &nils_test_support::hermetic::HermeticHome,
    args: &[&str],
    options: &CmdOptions,
) -> Command {
    let mut command = Command::new(claude_cli_bin());
    command
        .args(args)
        .stderr(Stdio::piped())
        .stdin(Stdio::null());
    nils_test_support::hermetic::apply(&mut command, home, &options.env_passthrough);
    for key in &options.env_remove {
        command.env_remove(key);
    }
    for (key, value) in &options.envs {
        command.env(key, value);
    }
    for (key, value) in &options.envs_os {
        command.env(key, value);
    }
    command
}

/// Run `claude-cli` with stdout attached to a pseudo-terminal, on the same
/// hermetic baseline as every other child this crate spawns.
fn run_on_terminal(args: &[&str], options: &CmdOptions) -> TerminalRun {
    // The home has to outlive the child: its HOME and config roots live inside
    // it, and the run only returns once the child has exited.
    let home = nils_test_support::hermetic::HermeticHome::new();
    let run = nils_test_support::pty::run_on_terminal(fixture_command(&home, args, options));
    drop(home);
    run
}

// Only report known hints. Even stderr could carry credentials on a regression.
fn terminal_summary(run: &TerminalRun) -> String {
    let hint = if run.stderr.contains(TTY_REFUSAL) {
        TTY_REFUSAL
    } else if run.stderr.contains("--allow-tty") {
        "--allow-tty"
    } else {
        "absent"
    };
    format!(
        "exit {}, stdout {} bytes, stderr {} bytes, refusal hint: {hint}",
        run.code,
        run.terminal.len(),
        run.stderr.len()
    )
}

/// The refusal is the guard, not some other failure: exit `64` is the usage
/// exit this command returns for it, and stderr has to name the escape hatch so
/// an operator who means the terminal knows what to pass.
fn assert_refusal(run: &TerminalRun) {
    assert_eq!(run.code, 64, "{}", terminal_summary(run));
    assert!(
        run.stderr.contains("claude-remote-export:"),
        "stderr does not name the command: {}",
        terminal_summary(run)
    );
    assert!(
        run.stderr.contains("--allow-tty"),
        "stderr does not name the escape hatch: {}",
        terminal_summary(run)
    );
}

/// Neither stream may carry the payload, in any of its shapes.
fn assert_no_payload(run: &TerminalRun, secrets: &[&str]) {
    for (stream, text) in [
        ("stdout", run.terminal.as_str()),
        ("stderr", run.stderr.as_str()),
    ] {
        for (index, secret) in secrets.iter().enumerate() {
            assert!(
                !text.contains(secret),
                "{stream} holds secret #{index}, captured {} bytes",
                text.len()
            );
        }
        assert!(
            !text.contains("claudeAiOauth"),
            "{stream} holds the payload key, captured {} bytes",
            text.len()
        );
    }
}

const ACCESS: &str = "access-terminal-max";
const REFRESH: &str = "refresh-terminal-max";

#[test]
fn auth_remote_export_all_refuses_a_terminal_stdout() {
    let fx = Fixture::new();
    fx.write_profile("max", ACCESS, REFRESH);

    let run = run_on_terminal(
        &["auth", "remote", "export", "--all", "--access-only"],
        &fx.options(),
    );

    assert_ne!(run.code, 0, "{}", terminal_summary(&run));
    assert_refusal(&run);
    assert_no_payload(&run, &[ACCESS, REFRESH]);
}

#[test]
fn auth_remote_export_current_and_named_refuse_a_terminal_stdout() {
    let fx = Fixture::new();
    fx.write_profile("max", ACCESS, REFRESH);
    std::fs::write(fx.secret_dir().join("current"), "max\n").expect("current");

    for args in [
        vec!["auth", "remote", "export", "--current", "--access-only"],
        vec!["auth", "remote", "export", "--name", "max", "--access-only"],
    ] {
        let run = run_on_terminal(&args, &fx.options());
        assert_ne!(run.code, 0, "{args:?} {}", terminal_summary(&run));
        assert_refusal(&run);
        assert_no_payload(&run, &[ACCESS, REFRESH]);
    }
}

#[test]
fn auth_remote_export_allow_tty_prints_the_payload_to_a_terminal() {
    let fx = Fixture::new();
    fx.write_profile("max", ACCESS, REFRESH);

    let run = run_on_terminal(
        &[
            "auth",
            "remote",
            "export",
            "--name",
            "max",
            "--access-only",
            "--allow-tty",
        ],
        &fx.options(),
    );

    assert_eq!(run.code, 0, "{}", terminal_summary(&run));
    assert!(
        run.terminal.contains(ACCESS),
        "missing access token: {}",
        terminal_summary(&run)
    );
    assert!(
        !run.terminal.contains(REFRESH),
        "unexpected refresh token: {}",
        terminal_summary(&run)
    );
}

#[test]
fn auth_remote_export_piped_and_file_stdout_are_unchanged() {
    let fx = Fixture::new();
    fx.write_profile("max", ACCESS, REFRESH);

    let piped = run(
        &["auth", "remote", "export", "--name", "max", "--access-only"],
        &fx.options(),
    );
    assert_eq!(
        piped.code,
        0,
        "piped stdout {} bytes, stderr {} bytes",
        piped.stdout.len(),
        piped.stderr.len()
    );
    let stdout = stdout(&piped);
    let payload: Value = serde_json::from_str(&stdout).unwrap_or_else(|err| {
        panic!(
            "invalid JSON on piped stdout ({} bytes) at line {}, column {}",
            stdout.len(),
            err.line(),
            err.column()
        )
    });
    assert!(
        payload["profile"] == "max",
        "wrong profile on piped stdout ({} bytes)",
        stdout.len()
    );
    assert!(
        payload["claudeAiOauth"]["accessToken"] == ACCESS,
        "wrong access token on piped stdout ({} bytes)",
        stdout.len()
    );

    let target = fx.root.join("payload.json");
    let home = nils_test_support::hermetic::HermeticHome::new();
    let mut redirected = fixture_command(
        &home,
        &["auth", "remote", "export", "--name", "max", "--access-only"],
        &fx.options(),
    );
    redirected.stdout(Stdio::from(
        File::create(&target).expect("create payload file"),
    ));
    let redirected = redirected.output().expect("run redirect");
    assert_eq!(redirected.status.code(), Some(0));
    let file = std::fs::read_to_string(&target).expect("read payload file");
    assert!(
        file == stdout,
        "redirected file ({} bytes) differs from piped stdout ({} bytes)",
        file.len(),
        stdout.len()
    );
}
