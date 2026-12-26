//! Cheap, cached check that agy can be launched on this machine.
//!
//! The probe applies the same executable resolution and version check as the
//! managed launch, so an advertised capability is one a create can use.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use super::launch;
use crate::AgentKind;

/// How long one probe result answers repeated `/sessions` calls.
const TTL: Duration = Duration::from_secs(30);

/// What one probe learned about the resolved agy executable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Advertised {
    /// The version the executable reported.
    pub(crate) version: Option<String>,
    /// The refusal code of the first failed launch check; `None` when creation
    /// is advertised.
    pub(crate) refusal: Option<&'static str>,
}

impl Advertised {
    pub(crate) fn create(&self) -> bool {
        self.refusal.is_none()
    }
}

struct Entry {
    agent_bin: PathBuf,
    probed_at: Instant,
    result: Advertised,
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

    /// The launch check result for `agent_bin`, reusing a result for the same
    /// binary younger than the TTL.
    fn usable(
        &self,
        agent_bin: &Path,
        now: Instant,
        probe: impl FnOnce(&Path) -> Advertised,
    ) -> Advertised {
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(entry) = cache.as_ref()
            && entry.agent_bin == agent_bin
            && now.saturating_duration_since(entry.probed_at) < TTL
        {
            return entry.result.clone();
        }
        let result = probe(agent_bin);
        *cache = Some(Entry {
            agent_bin: agent_bin.to_path_buf(),
            probed_at: now,
            result: result.clone(),
        });
        result
    }
}

static SERVE_PROBE: LaunchProbe = LaunchProbe::new();

fn run_probe(agent_bin: &Path) -> Advertised {
    let refused = |version| Advertised {
        version,
        refusal: Some(launch::EXECUTABLE_UNAVAILABLE_CODE),
    };
    let Ok(home) = super::provider_home() else {
        return refused(None);
    };
    let Ok(path) = super::verified_binary_path(agent_bin) else {
        return refused(None);
    };
    if launch::verify_binary_trust(&path).is_err() {
        return Advertised {
            version: None,
            refusal: Some(launch::EXECUTABLE_UNTRUSTED_CODE),
        };
    }
    let Ok(version) = super::installed_version(&path, &home, &home) else {
        return refused(None);
    };
    let refusal = if launch::verify_version(&version).is_err() {
        Some(launch::VERSION_UNSUPPORTED_CODE)
    } else if super::check_launch_flag(&path, &home, &home).is_err() {
        Some(launch::FLAGS_UNVERIFIED_CODE)
    } else {
        None
    };
    Advertised {
        refusal,
        version: Some(version),
    }
}

/// The launch check for `agent_bin`, at most [`TTL`] old.
pub(super) fn cached(agent_bin: Option<&Path>) -> Advertised {
    let agent_bin = crate::resolve_agent_bin(AgentKind::Agy, agent_bin);
    SERVE_PROBE.usable(&agent_bin, Instant::now(), run_probe)
}

/// The `agy_create` capability for the current agy binary resolution.
pub(crate) async fn advertised() -> Advertised {
    tokio::task::spawn_blocking(|| cached(None))
        .await
        .unwrap_or(Advertised {
            version: None,
            refusal: Some(launch::EXECUTABLE_UNAVAILABLE_CODE),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::cell::Cell;
    use std::os::unix::fs::PermissionsExt;

    /// A fake agy that reports a version and lists the launch flag.
    const GOOD_AGY: &str =
        "[ \"$1\" = acp ] && { echo '  --stdio  x' >&2; exit 0; }\necho 'agy 1.5.32'";

    fn fixture(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn usable_only_for_a_supported_binary_with_the_launch_flag() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _home = EnvGuard::set(&lock, "HOME", tmp.path().to_str().unwrap());
        let good = fixture(tmp.path(), "good", GOOD_AGY);
        let newer = fixture(tmp.path(), "newer", &GOOD_AGY.replace("1.5.32", "9.9.9"));
        let older = fixture(tmp.path(), "older", &GOOD_AGY.replace("1.5.32", "1.5.31"));
        let no_flag = fixture(
            tmp.path(),
            "no-flag",
            "[ \"$1\" = acp ] && { echo '  --sandbox  x' >&2; exit 0; }\necho 'agy 1.5.32'",
        );
        let failing = fixture(tmp.path(), "failing", "exit 3");
        assert_eq!(run_probe(&good).create(), true);
        let newer = run_probe(&newer);
        assert_eq!(newer.create(), true);
        assert_eq!(newer.version.as_deref(), Some("9.9.9"));
        let older = run_probe(&older);
        assert_eq!(older.refusal, Some(launch::VERSION_UNSUPPORTED_CODE));
        assert_eq!(older.version.as_deref(), Some("1.5.31"));
        let no_flag = run_probe(&no_flag);
        assert_eq!(no_flag.refusal, Some(launch::FLAGS_UNVERIFIED_CODE));
        assert_eq!(no_flag.version.as_deref(), Some("1.5.32"));
        assert_eq!(run_probe(&failing).create(), false);
        let shared = tmp.path().join("shared");
        std::fs::create_dir(&shared).unwrap();
        std::fs::set_permissions(&shared, std::fs::Permissions::from_mode(0o775)).unwrap();
        let untrusted = run_probe(&fixture(&shared, "agy", GOOD_AGY));
        assert_eq!(untrusted.refusal, Some(launch::EXECUTABLE_UNTRUSTED_CODE));
        assert_eq!(untrusted.create(), false);
        assert_eq!(run_probe(&tmp.path().join("missing")).create(), false);

        let login = tmp
            .path()
            .join(".gemini/antigravity-cli/antigravity-oauth-token");
        crate::write_private_file(
            &login,
            br#"{"token":{"access_token":"fixture","expiry":"2099-01-01T00:00:00Z"}}"#,
        )
        .unwrap();
        assert_eq!(
            run_probe(&good).refusal,
            Some(launch::FLAGS_UNVERIFIED_CODE)
        );
        let isolated = fixture(
            tmp.path(),
            "isolated",
            &GOOD_AGY.replace("--stdio", "--process-per-session x\n  --stdio"),
        );
        assert_eq!(run_probe(&isolated).create(), true);
    }

    #[test]
    fn caches_within_the_ttl_and_reprobes_after_it_or_for_another_binary() {
        let probe = LaunchProbe::new();
        let calls = Cell::new(0);
        let count = |_: &Path| {
            calls.set(calls.get() + 1);
            Advertised {
                version: None,
                refusal: None,
            }
        };
        let start = Instant::now();
        let bin = Path::new("/fixture/agy");
        assert_eq!(probe.usable(bin, start, count).create(), true);
        assert_eq!(probe.usable(bin, start + TTL / 2, count).create(), true);
        assert_eq!(calls.get(), 1, "a fresh result is reused");
        assert_eq!(probe.usable(bin, start + TTL, count).create(), true);
        assert_eq!(calls.get(), 2, "an expired result is probed again");
        assert_eq!(
            probe
                .usable(Path::new("/fixture/other"), start + TTL, count)
                .create(),
            true
        );
        assert_eq!(calls.get(), 3, "a different binary is probed again");
    }

    #[tokio::test]
    async fn advertised_follows_the_pinned_agy_binary() {
        let lock = GlobalStateLock::new();
        let tmp = tempfile::tempdir().unwrap();
        let _home = EnvGuard::set(&lock, "HOME", tmp.path().to_str().unwrap());
        let good = fixture(tmp.path(), "good", GOOD_AGY);
        let bad = fixture(tmp.path(), "bad", "exit 1");
        let _env = EnvGuard::set(&lock, "AGENT_SESSION_AGY_BIN", good.to_str().unwrap());
        assert_eq!(advertised().await.create(), true);
        let _env = EnvGuard::set(&lock, "AGENT_SESSION_AGY_BIN", bad.to_str().unwrap());
        assert_eq!(advertised().await.create(), false);
        let _env = EnvGuard::remove(&lock, "AGENT_SESSION_AGY_BIN");
        assert_eq!(advertised().await.create(), false);
    }
}
