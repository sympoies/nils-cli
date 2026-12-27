//! Starts `archive reconcile` at an interval. A child process keeps large
//! transcripts out of the daemon, and its failure cannot stop the daemon.
//! Without an interval the daemon only removes the old notes of deleted sessions.

use std::path::Path;
use std::process::Output;
use std::time::Duration;

use serde_json::Value;

use crate::CliContext;
use crate::cli::archive::deleted;

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

pub(super) fn start(context: &CliContext, tmux_bin: &Path) {
    // The executable of an in-process test is the test binary.
    if cfg!(test) {
        return;
    }
    let minutes = agent_memory::ArchiveConfig::from_env().reconcile_minutes;
    let (context, tmux) = (context.clone(), tmux_bin.to_owned());
    // A thread of its own does not delay the end of the daemon.
    std::thread::spawn(move || {
        if minutes == 0 {
            return repeat(DAY, || {
                let count = deleted::remove_expired(&context);
                if count > 0 {
                    eprintln!("warning: archive-delete-note-expired: count={count}");
                }
                true
            });
        }
        repeat(Duration::from_secs(u64::from(minutes) * 60), || {
            eprintln!("{}", summary(run(&context, &tmux)));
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

fn run(context: &CliContext, tmux: &Path) -> std::io::Result<Output> {
    crate::cli::archive::transition::command(context, tmux)?
        .args(["--changed", "--format", "json"])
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
