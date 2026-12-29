//! A local list can verify the launch observation without executing a path
//! supplied by a session record or inspecting the provider's environment.
use crate::{SessionRecord, run_output_with_timeout_and_strict_cap, stable_executable};
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

const KEY: &str = "nils_cli_bundle";

#[derive(Serialize)]
pub(crate) struct Bundle<'a> {
    version: &'a str,
    agent_hook: &'a Path,
}

#[derive(Debug, Deserialize, Serialize)]
pub(crate) struct Launch {
    launch_id: String,
    helper: PathBuf,
    hook: Hook,
    version: String,
}

#[derive(Debug, Deserialize, PartialEq, Serialize)]
struct Hook {
    path: PathBuf,
    device: u64,
    inode: u64,
    modified: (i64, i64),
}

impl Hook {
    fn resolve(helper: &Path) -> Option<Self> {
        if !helper.is_absolute() || helper.file_name()? != nils_common::session_binary::NAME {
            return None;
        }
        let session = fs::metadata(helper).ok()?;
        if !session.is_file() || session.mode() & 0o111 == 0 {
            return None;
        }
        let path = stable_executable::sibling_hook(helper)?;
        path.to_str()?;
        let file = fs::metadata(&path).ok()?;
        Some(Self {
            path,
            device: file.dev(),
            inode: file.ino(),
            modified: (file.mtime(), file.mtime_nsec()),
        })
    }
}

fn valid_version(version: &str) -> bool {
    let mut parts = version.split('.');
    (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
    }) && parts.next().is_none()
}

impl Launch {
    fn observe(launch_id: &str) -> Option<Self> {
        // Keep the same unresolved pin as add_runtime_tmux_environment. An
        // upgrade can move a package link without restarting the provider.
        let helper = stable_executable::resolve_agent_session_executable().ok()?;
        helper.to_str()?;
        let hook = Hook::resolve(&helper)?;
        let mut command = Command::new(&hook.path);
        command.env_clear().arg("--version");
        let output =
            run_output_with_timeout_and_strict_cap(command, Duration::from_secs(2), 512).ok()?;
        if !output.status.success() || Hook::resolve(&helper)? != hook {
            return None;
        }
        let banner = std::str::from_utf8(&output.stdout).ok()?;
        let version = banner
            .strip_prefix("agent-hook ")?
            .split_ascii_whitespace()
            .next()?;
        valid_version(version).then(|| Self {
            launch_id: launch_id.to_owned(),
            helper,
            hook,
            version: version.to_owned(),
        })
    }

    pub(crate) fn for_record(record: &SessionRecord) -> Option<Self> {
        let launch: Self = serde_json::from_value(record.extra.get(KEY)?.clone()).ok()?;
        (record.launch_id()? == launch.launch_id && valid_version(&launch.version))
            .then_some(launch)
    }

    pub(crate) fn current(&self, status: &str) -> Option<Bundle<'_>> {
        (status == "running" && Hook::resolve(&self.helper)? == self.hook).then_some(Bundle {
            version: &self.version,
            agent_hook: &self.hook.path,
        })
    }
}

pub(crate) fn capture(record: &mut SessionRecord) {
    record.extra.remove(KEY);
    if let Some(launch) = record.launch_id().and_then(Launch::observe) {
        record.extra.insert(KEY.into(), serde_json::json!(launch));
    }
}
