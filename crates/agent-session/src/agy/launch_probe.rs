//! Cheap, cached check that agy can be launched on this machine.
//!
//! The probe applies the same executable resolution and version check as the
//! managed launch, so an advertised capability is one a create can use.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::AgentKind;

/// How long one probe result answers repeated `/sessions` calls.
const TTL: Duration = Duration::from_secs(30);

struct Entry {
    agent_bin: PathBuf,
    probed_at: Instant,
    usable: bool,
}

pub(crate) struct LaunchProbe {
    cache: Mutex<Option<Entry>>,
}

impl LaunchProbe {
    const fn new() -> Self {
        Self {
            cache: Mutex::new(None),
        }
    }

    /// Whether `agent_bin` passes the launch version check, reusing a result
    /// for the same binary younger than the TTL.
    fn usable(&self, agent_bin: &Path, now: Instant, probe: impl FnOnce(&Path) -> bool) -> bool {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.as_ref()
            && entry.agent_bin == agent_bin
            && now.saturating_duration_since(entry.probed_at) < TTL
        {
            return entry.usable;
        }
        let usable = probe(agent_bin);
        *cache = Some(Entry {
            agent_bin: agent_bin.to_path_buf(),
            probed_at: now,
            usable,
        });
        usable
    }
}

static SERVE_PROBE: LaunchProbe = LaunchProbe::new();

fn run_probe(agent_bin: &Path) -> bool {
    let Ok(home) = super::provider_home() else {
        return false;
    };
    super::verified_binary_path(agent_bin)
        .and_then(|path| super::verify_version(&path, &home, &home))
        .is_ok()
}

/// The `agy_create` capability for the current agy binary resolution.
pub(crate) async fn advertised() -> bool {
    tokio::task::spawn_blocking(|| {
        let agent_bin = crate::resolve_agent_bin(AgentKind::Agy, None);
        SERVE_PROBE.usable(&agent_bin, Instant::now(), run_probe)
    })
    .await
    .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;

    fn fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn usable_only_for_a_version_verified_binary() {
        let tmp = tempfile::tempdir().unwrap();
        let good = fixture(
            tmp.path(),
            "good",
            &format!("echo 'agy {}'", super::super::PINNED_VERSION),
        );
        let wrong = fixture(tmp.path(), "wrong", "echo 'agy 9.9.9'");
        let failing = fixture(tmp.path(), "failing", "exit 3");
        assert_eq!(run_probe(&good), true);
        assert_eq!(run_probe(&wrong), false);
        assert_eq!(run_probe(&failing), false);
        assert_eq!(run_probe(&tmp.path().join("missing")), false);
    }

    #[test]
    fn caches_within_the_ttl_and_reprobes_after_it_or_for_another_binary() {
        let probe = LaunchProbe::new();
        let calls = Cell::new(0);
        let count = |_: &Path| {
            calls.set(calls.get() + 1);
            true
        };
        let start = Instant::now();
        let bin = Path::new("/fixture/agy");
        assert_eq!(probe.usable(bin, start, count), true);
        assert_eq!(probe.usable(bin, start + TTL / 2, count), true);
        assert_eq!(calls.get(), 1, "a fresh result is reused");
        assert_eq!(probe.usable(bin, start + TTL, count), true);
        assert_eq!(calls.get(), 2, "an expired result is probed again");
        assert_eq!(
            probe.usable(Path::new("/fixture/other"), start + TTL, count),
            true
        );
        assert_eq!(calls.get(), 3, "a different binary is probed again");
    }

    #[tokio::test]
    async fn advertised_follows_the_pinned_agy_binary() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let good = fixture(
            tmp.path(),
            "good",
            &format!("echo 'agy {}'", super::super::PINNED_VERSION),
        );
        let bad = fixture(tmp.path(), "bad", "exit 1");
        let _env = EnvGuard::set(&lock, "AGENT_SESSION_AGY_BIN", good.to_str().unwrap());
        assert_eq!(advertised().await, true);
        let _env = EnvGuard::set(&lock, "AGENT_SESSION_AGY_BIN", bad.to_str().unwrap());
        assert_eq!(advertised().await, false);
        let _env = EnvGuard::remove(&lock, "AGENT_SESSION_AGY_BIN");
        assert_eq!(advertised().await, false);
    }
}
