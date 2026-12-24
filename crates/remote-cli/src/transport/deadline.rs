//! Terminates the remote command after the local deadline.
//!
//! Stopping local OpenSSH leaves the remote command running, because sshd runs
//! it in its own session without a terminal. One more ssh request finds that
//! process group by the random marker in its leader's arguments, signals it
//! and reports whether it is gone.

use std::io;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use nils_common::shell::quote_posix_single as quote;
use serde::Serialize;

use super::{EndReason, MARKER_PREFIX, captured_bytes, spawn, wait};
use crate::interrupt::Interrupts;

/// Bounds the whole request, connection included.
const BUDGET: Duration = Duration::from_secs(10);

/// `$1` and `$2` are the two halves of the marker. They stay separate
/// arguments so that this script's own processes never match it. Only a group
/// whose leader carries the marker is signaled.
///
/// The confirmation needs a process list that no longer shows a live member.
/// It also needs `contained` to hold before the first signal: no process of
/// the run has another process group, as GNU `timeout` creates, and the list
/// shows init, so the host does not hide the processes of other users. The run
/// is the leader's descendants and, where `ps` reports it, the leader's
/// session, which also holds orphans. macOS reports every session as 0.
const SCRIPT: &str = r#"
marker=$1$2
leader() {
  ps -A -ww -o pid= -o pgid= -o args= | while read -r pid pgid args; do
    [ "$pid" = "$pgid" ] || continue
    case $args in *"$marker"*) echo "$pid"; break ;; esac
  done
}
contained() {
  ps -A -o pid= -o ppid= -o pgid= -o sess= | awk -v leader="$group" '
    { parent[$1] = $2; pgid[$1] = $3; session[$1] = $4 }
    END {
      if (!(1 in parent) || pgid[leader] != leader) exit 1
      for (pid in parent) {
        if (pgid[pid] == leader) continue
        if (session[pid] == leader) exit 1
        up = pid
        for (hops = 0; hops < 1000 && up != leader && up + 0 > 1 && (up in parent); hops++)
          up = parent[up]
        if (up == leader) exit 1
      }
    }'
}
members() {
  all=$(ps -A -o pgid= -o stat=) && [ -n "$all" ] || { echo unknown; return; }
  printf '%s\n' "$all" | while read -r pgid stat; do
    case $pgid:$stat in "$group":Z*) ;; "$group":*) echo "$pgid"; break ;; esac
  done
}
group=$(leader)
[ -n "$group" ] || exit 1
contained && provable=yes || provable=no
for signal in TERM KILL; do
  kill -s "$signal" -- "-$group"
  for _ in 1 2 3 4 5; do
    sleep 0.2
    [ -z "$(members)" ] || continue
    [ "$provable" = yes ] || exit 1
    echo "remote-cli-terminated-$2"
    exit 0
  done
done
exit 1
"#;

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Termination {
    Confirmed,
    Unconfirmed,
}

/// The remote command that terminates the run identified by `nonce`.
pub(super) fn command(nonce: &str) -> String {
    format!(
        "exec /bin/sh -c {} remote-cli {MARKER_PREFIX} {nonce}",
        quote(SCRIPT)
    )
}

/// Run `ssh`, which carries [`command`], and look for its confirmation.
pub(super) fn terminate(ssh: Command, nonce: &str, interrupts: &Interrupts) -> Termination {
    match request(ssh, nonce, interrupts) {
        Ok(true) => Termination::Confirmed,
        Ok(false) | Err(_) => Termination::Unconfirmed,
    }
}

fn request(mut ssh: Command, nonce: &str, interrupts: &Interrupts) -> io::Result<bool> {
    let stdout = tempfile::tempfile()?;
    ssh.stdin(Stdio::null())
        .stdout(stdout.try_clone()?)
        .stderr(Stdio::null());
    let mut child = spawn(&mut ssh)?;
    let (status, end_reason) = wait(&mut child, Instant::now(), BUDGET, interrupts)?;
    // A login shell may print its own lines first, so look for the exact line.
    let confirmation = format!("remote-cli-terminated-{nonce}");
    Ok(matches!(end_reason, EndReason::Completed)
        && status.success()
        && captured_bytes(&stdout)?
            .split(|byte| *byte == b'\n')
            .any(|line| line == confirmation.as_bytes()))
}
