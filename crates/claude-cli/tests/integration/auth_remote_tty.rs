//! Terminal guard for `auth remote export`.
//!
//! The export payload carries live access tokens, and its only destination is
//! stdout. An operator who mistypes a redirect therefore watches the tokens
//! scroll past into the terminal and into whatever records it, so a terminal
//! stdout is refused unless the operator asks for it explicitly.

use crate::support::*;
use nils_test_support::cmd::CmdOptions;
use pretty_assertions::{assert_eq, assert_ne};
use serde_json::{Value, json};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::thread;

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
struct TerminalRun {
    code: i32,
    /// Everything the child wrote to its terminal, as the terminal saw it.
    terminal: String,
    stderr: String,
}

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

/// Run `claude-cli` with stdout attached to a pseudo-terminal.
///
/// A PTY is the only faithful way to observe the guard: `is_terminal` is a
/// property of the descriptor the process inherits, so neither a pipe nor a
/// redirected file can reproduce the mistyped redirect this protects against.
fn run_on_terminal(args: &[&str], options: &CmdOptions) -> TerminalRun {
    let mut master_fd = -1;
    let mut slave_fd = -1;
    // SAFETY: `openpty` writes two fresh descriptors into these owned locals.
    let opened = unsafe {
        libc::openpty(
            &mut master_fd,
            &mut slave_fd,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    assert_eq!(opened, 0, "openpty: {}", io::Error::last_os_error());
    // SAFETY: each descriptor `openpty` returned is owned here exactly once.
    let master = unsafe { File::from_raw_fd(master_fd) };
    // SAFETY: as above.
    let slave = unsafe { File::from_raw_fd(slave_fd) };

    let home = nils_test_support::hermetic::HermeticHome::new();
    let mut command = fixture_command(&home, args, options);
    command.stdout(Stdio::from(slave.try_clone().expect("clone pty slave")));

    let child = command.spawn().expect("spawn claude-cli on a pty");
    // Both parent copies of the slave have to go: the master reports end of
    // output only once no descriptor holds the slave open.
    drop(command);
    drop(slave);

    // Drain on another thread. The PTY buffer is small, so a child that blocks
    // writing would deadlock a wait-then-read order.
    let reader = thread::spawn(move || drain(master));
    let output = child.wait_with_output().expect("wait claude-cli");
    let terminal = reader.join().expect("pty reader");

    TerminalRun {
        code: output.status.code().unwrap_or(-1),
        terminal,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    }
}

/// Read the master until the pty reports end of output.
fn drain(master: File) -> String {
    let mut captured = Vec::new();
    let mut buffer = [0u8; 4096];
    loop {
        // SAFETY: `buffer` outlives the call and `master` owns the descriptor.
        let read =
            unsafe { libc::read(master.as_raw_fd(), buffer.as_mut_ptr().cast(), buffer.len()) };
        if read > 0 {
            captured.extend_from_slice(&buffer[..read as usize]);
            continue;
        }
        // A pty whose last slave descriptor closed reports EIO on Linux and 0
        // elsewhere; both end the run. Retrying EAGAIN keeps a momentarily
        // empty buffer from truncating the capture, which would let a leaked
        // payload slip past the assertions below.
        let error = io::Error::last_os_error();
        if read < 0 && error.raw_os_error() == Some(libc::EAGAIN) {
            thread::sleep(std::time::Duration::from_millis(5));
            continue;
        }
        break;
    }
    String::from_utf8_lossy(&captured).into_owned()
}

/// The refusal is the guard, not some other failure: exit `64` is the usage
/// exit this command returns for it, and stderr has to name the escape hatch so
/// an operator who means the terminal knows what to pass.
fn assert_refusal(run: &TerminalRun) {
    assert_eq!(run.code, 64, "stderr: {}", run.stderr);
    assert!(
        run.stderr.contains("claude-remote-export:"),
        "stderr does not name the command: {}",
        run.stderr
    );
    assert!(
        run.stderr.contains("--allow-tty"),
        "stderr does not name the escape hatch: {}",
        run.stderr
    );
}

/// Neither stream may carry the payload, in any of its shapes.
fn assert_no_payload(run: &TerminalRun, secrets: &[&str]) {
    for stream in [
        ("stdout", run.terminal.as_str()),
        ("stderr", run.stderr.as_str()),
    ] {
        for secret in secrets {
            assert!(
                !stream.1.contains(secret),
                "{} holds {secret}: {}",
                stream.0,
                stream.1
            );
        }
        assert!(
            !stream.1.contains("claudeAiOauth"),
            "{} holds the payload: {}",
            stream.0,
            stream.1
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

    assert_ne!(run.code, 0, "stdout: {}", run.terminal);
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
        assert_ne!(run.code, 0, "{args:?} stdout: {}", run.terminal);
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

    assert_eq!(run.code, 0, "stderr: {}", run.stderr);
    assert!(run.terminal.contains(ACCESS));
    assert!(!run.terminal.contains(REFRESH));
}

#[test]
fn auth_remote_export_piped_and_file_stdout_are_unchanged() {
    let fx = Fixture::new();
    fx.write_profile("max", ACCESS, REFRESH);

    let piped = run(
        &["auth", "remote", "export", "--name", "max", "--access-only"],
        &fx.options(),
    );
    assert_exit(&piped, 0);
    let payload: Value = serde_json::from_str(&stdout(&piped)).expect("json");
    assert_eq!(payload["profile"], "max");
    assert_eq!(payload["claudeAiOauth"]["accessToken"], ACCESS);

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
    assert_eq!(
        std::fs::read_to_string(&target).expect("read payload file"),
        stdout(&piped)
    );
}
