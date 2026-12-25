//! Starts `archive reconcile` at an interval. A child process keeps large
//! transcripts out of the daemon, and its failure cannot stop the daemon.

use std::ffi::OsString;
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use serde_json::Value;

use crate::CliContext;

pub(super) fn start(context: &CliContext, tmux_bin: &Path) {
    // The executable of an in-process test is the test binary.
    if cfg!(test) {
        return;
    }
    let minutes = agent_memory::ArchiveConfig::from_env().reconcile_minutes;
    if minutes == 0 {
        return;
    }
    let args = [
        "--state-dir".into(),
        context.state_dir.clone().into_os_string(),
    ];
    let tmux = tmux_bin.as_os_str().to_owned();
    // A thread of its own does not delay the end of the daemon.
    std::thread::spawn(move || {
        repeat(Duration::from_secs(u64::from(minutes) * 60), || {
            eprintln!("{}", summary(run(&args, &tmux)));
            true
        });
    });
}

/// Run at once and then at each interval. A run that takes longer moves the
/// next one, so two runs never overlap.
fn repeat(interval: Duration, mut run: impl FnMut() -> bool) {
    while run() {
        std::thread::sleep(interval);
    }
}

fn run(args: &[OsString], tmux: &OsString) -> std::io::Result<Output> {
    Command::new(std::env::current_exe()?)
        .args(args)
        .args(["archive", "reconcile", "--changed", "--format", "json"])
        .env("AGENT_SESSION_TMUX_BIN", tmux)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
}

/// Counts and codes only. A failure can name a private path.
fn summary(output: std::io::Result<Output>) -> String {
    let reply = output
        .ok()
        .and_then(|output| serde_json::from_slice::<Value>(&output.stdout).ok())
        .unwrap_or_default();
    let counts = |data: &Value| {
        format!(
            "written={} spooled={}",
            data["written"].as_u64().unwrap_or(0),
            data["spool"]["drained"].as_u64().unwrap_or(0)
        )
    };
    if reply["ok"] == true {
        return format!("archive-reconcile: {}", counts(&reply["data"]));
    }
    let error = &reply["error"];
    format!(
        "warning: archive-reconcile-failed: code={} failures={} {}",
        error["code"].as_str().unwrap_or("no-reply"),
        error["details"]["failures"].as_array().map_or(0, Vec::len),
        counts(&error["details"])
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::process::ExitStatusExt;

    #[test]
    fn a_run_starts_only_after_the_one_before_it_ended() {
        let (mut runs, mut ended) = (0, std::time::Instant::now());
        let interval = Duration::from_millis(20);
        repeat(interval, || {
            assert!(runs == 0 || ended.elapsed() >= interval);
            std::thread::sleep(interval * 2);
            ended = std::time::Instant::now();
            runs += 1;
            runs < 3
        });
        assert_eq!(runs, 3);
    }

    #[test]
    fn the_log_has_counts_and_codes_but_no_failure_text() {
        let reply = |stdout: &str| {
            summary(Ok(Output {
                status: std::process::ExitStatus::from_raw(0),
                stdout: stdout.into(),
                stderr: Vec::new(),
            }))
        };
        assert_eq!(
            reply(r#"{"ok":true,"data":{"written":2,"spool":{"drained":1}}}"#),
            "archive-reconcile: written=2 spooled=1"
        );
        assert_eq!(
            reply(
                r#"{"ok":false,"error":{"code":"archive-reconcile-incomplete","details":
                {"written":3,"spool":{"drained":0},"failures":["/private/path: denied"]}}}"#
            ),
            "warning: archive-reconcile-failed: code=archive-reconcile-incomplete failures=1 \
             written=3 spooled=0"
        );
        assert_eq!(
            reply(""),
            "warning: archive-reconcile-failed: code=no-reply failures=0 written=0 spooled=0"
        );
    }
}
