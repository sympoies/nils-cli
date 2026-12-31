//! Read-only batch exchange. Configuration is resolved only after native
//! classification. Neither a session home nor a caller PATH is authoritative.
use super::*;
#[cfg(not(test))]
use std::ffi::{CStr, OsStr};
#[cfg(not(test))]
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::{fs, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const LIMIT: usize = 1 << 20;

#[derive(Clone)]
pub(super) struct Host {
    pub command: PathBuf,
    pub timeout: Duration,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    command: PathBuf,
    #[serde(default = "default_timeout")]
    timeout_seconds: u64,
}
fn default_timeout() -> u64 {
    5
}

fn config_error() -> Refusal {
    missing("authority-config")
}
fn invalid() -> Refusal {
    missing("authority-schema")
}

#[cfg(not(test))]
pub(super) fn account_home() -> Result<PathBuf> {
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buf = vec![0u8; 65536];
    let mut result = std::ptr::null_mut();
    let slot = entry.as_mut_ptr();
    // SAFETY: The output slot and scratch buffer are valid for the call.
    let status = unsafe {
        libc::getpwuid_r(
            libc::geteuid(),
            slot,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut result,
        )
    };
    if status != 0 || result != slot {
        return Err(config_error());
    }
    // SAFETY: getpwuid_r identified our initialized entry. Its strings
    // remain valid in buf until the path has been copied.
    let dir = unsafe { entry.assume_init_ref() }.pw_dir;
    if dir.is_null() {
        return Err(config_error());
    }
    let bytes = unsafe { CStr::from_ptr(dir) }.to_bytes();
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}

pub(super) fn trusted(path: &Path, root: &Path, executable: bool) -> Result<()> {
    if !path.is_absolute()
        || !path.starts_with(root)
        || path
            .components()
            .any(|part| part == std::path::Component::ParentDir)
    {
        return Err(config_error());
    }
    for p in path.ancestors() {
        let m = fs::symlink_metadata(p).map_err(|_| config_error())?;
        if (m.uid() != 0 && m.uid() != unsafe { libc::geteuid() })
            || m.mode() & 0o022 != 0
            || if p == path {
                !m.is_file() || (executable && (m.mode() & 0o111 == 0 || m.mode() & 0o6000 != 0))
            } else {
                !m.is_dir()
            }
        {
            return Err(config_error());
        }
        if p == root {
            break;
        }
    }
    Ok(())
}

// Only the fixed system location differs. Never follow links supplied
// by a configuration file or by a directory below this prefix.
pub(super) fn system_path(macos: bool) -> &'static Path {
    if macos {
        Path::new("/private/etc/agent-session/lifecycle-authority.json")
    } else {
        Path::new("/etc/agent-session/lifecycle-authority.json")
    }
}

impl Host {
    pub(super) fn resolve(_context: &CliContext) -> Result<Self> {
        #[cfg(test)]
        {
            let dir = &_context.state_dir;
            Self::load(
                &dir.join("system/lifecycle-authority.json"),
                &dir.join("lifecycle-authority.json"),
                dir,
            )
        }
        #[cfg(not(test))]
        Self::configured()
    }
    #[cfg(not(test))]
    pub(super) fn configured() -> Result<Self> {
        let user = account_home()?.join(".config/agent-session/lifecycle-authority.json");
        Self::load(
            system_path(cfg!(target_os = "macos")),
            &user,
            Path::new("/"),
        )
    }

    pub(super) fn load(system: &Path, user: &Path, root: &Path) -> Result<Self> {
        let exists = |path: &Path| match fs::symlink_metadata(path) {
            Ok(_) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(_) => Err(config_error()),
        };
        let path = match (exists(system)?, exists(user)?) {
            (true, false) => system,
            (false, true) => user,
            _ => return Err(config_error()),
        };
        trusted(path, root, false)?;
        let config: Config = serde_json::from_reader(std::io::Read::take(
            fs::File::open(path).map_err(|_| config_error())?,
            4097,
        ))
        .map_err(|_| config_error())?;
        if !(1..=10).contains(&config.timeout_seconds)
            || fs::metadata(path).map_err(|_| config_error())?.len() > 4096
        {
            return Err(config_error());
        }
        trusted(&config.command, root, true)?;
        Ok(Self {
            command: config.command,
            timeout: Duration::from_secs(config.timeout_seconds),
        })
    }

    async fn exchange(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        if bytes.len() > LIMIT {
            return Err(invalid());
        }
        let mut child = tokio::process::Command::new(&self.command)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| missing("authority-offline"))?;
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = child.stdout.take().unwrap().take((LIMIT + 1) as u64);
        let mut output = Vec::new();
        let run = async {
            let write = async move { stdin.write_all(bytes).await };
            tokio::try_join!(write, stdout.read_to_end(&mut output))
                .map_err(|_| missing("authority-io"))?;
            if output.len() > LIMIT {
                return Err(invalid());
            }
            if !child.wait().await.is_ok_and(|s| s.success()) {
                return Err(missing("authority-exit"));
            }
            Ok(output)
        };
        let result = tokio::time::timeout(self.timeout, run)
            .await
            .unwrap_or_else(|_| Err(missing("authority-timeout")));
        if result.is_err() {
            let _ = child.kill().await;
        }
        result
    }

    pub(super) async fn query(&self, op: &Operation, targets: &[Target]) -> Result<Vec<Answer>> {
        let mut items = Vec::new();
        for target in targets {
            items.push(Request {
                correlation_id: uuid::Uuid::new_v4().to_string(),
                request_id: op.request_id.clone(),
                actor: op.actor.clone(),
                target: target.clone(),
                action: op.action()?,
                mode: Mode::Manual,
                parameters_digest: digest(op),
                policy_revision: POLICY,
            });
        }
        let input = serde_json::to_vec(&serde_json::json!({
            "schema_version":"agent-session.lifecycle-authority.request.v1","items":items
        }))
        .map_err(|_| invalid())?;
        let output = self.exchange(&input).await?;
        let mut batch: Batch = serde_json::from_slice(&output).map_err(|_| invalid())?;
        if batch.schema_version != "agent-session.lifecycle-authority.response.v1"
            || batch.items.len() != items.len()
        {
            return Err(invalid());
        }
        items
            .into_iter()
            .map(|request| {
                let index = batch
                    .items
                    .iter()
                    .position(|a| a.request == request)
                    .ok_or_else(|| missing("authority-binding"))?;
                Ok(batch.items.swap_remove(index))
            })
            .collect()
    }
}

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
struct Request {
    correlation_id: String,
    request_id: String,
    actor: Identity,
    target: Target,
    action: Action,
    mode: Mode,
    parameters_digest: String,
    policy_revision: Revision,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    schema_version: String,
    items: Vec<Answer>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Answer {
    request: Request,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    generation: Option<u64>,
    missing: Option<Missing>,
    observed_at: i64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    expires_at: Option<i64>,
    source: String,
    revision: Revision,
    samples: Vec<Row>,
    exceptions: Vec<Grant>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    field: Field,
    unit: Unit,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    value: Option<i64>,
    missing: Option<Missing>,
    observed_at: i64,
    source: String,
    revision: Revision,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Grant {
    field: Field,
    reason_code: String,
}

pub(super) fn generations(answers: &[Answer], at: i64) -> Result<Vec<u64>> {
    answers
        .iter()
        .map(|a| {
            let (generation, expires_at) = match (a.generation, a.missing, a.expires_at) {
                (None, Some(_), _) => return Err(missing("authority-generation-missing")),
                (Some(generation), None, Some(expiry)) => (generation, expiry),
                _ => return Err(invalid()),
            };
            if generation == 0
                || !code(&a.source)
                || a.observed_at > at + 2
                // The clock truncates fractional seconds.
                || expires_at <= at + 2
                || !(1..=30).contains(&expires_at.saturating_sub(a.observed_at))
            {
                return Err(missing("authority-validity"));
            }
            for row in &a.samples {
                if row.observed_at > at
                    || at.saturating_sub(row.observed_at) > max_age(row.field)
                    || row.value.is_none_or(|value| value < 0)
                    || row.missing.is_some()
                {
                    return Err(missing("authority-sample"));
                }
            }
            Ok(generation)
        })
        .collect()
}

impl Answer {
    pub(super) fn target(&self) -> &Target {
        &self.request.target
    }

    pub(super) fn version(&self) -> (&str, Revision) {
        (&self.source, self.revision)
    }

    pub(super) fn project(
        &self,
        fields: &[Field],
        facts: &mut Facts,
        policy: &mut Policy,
        step: Step,
    ) -> Result<()> {
        if fields.len() != self.samples.len() {
            return Err(invalid());
        }
        for row in &self.samples {
            if !fields.contains(&row.field)
                || row.unit != row.field.unit()
                || !code(&row.source)
                || row.value.is_some() == row.missing.is_some()
            {
                return Err(invalid());
            }
            let sample = Sample {
                value: row.value,
                missing: row.missing,
                observed_at: row.observed_at,
                source: row.source.clone(),
                revision: row.revision,
                retry_at: None,
            };
            if facts
                .samples
                .insert((facts.target.clone(), row.field), sample)
                .is_some()
            {
                return Err(invalid());
            }
        }
        for grant in &self.exceptions {
            if !fields.contains(&grant.field)
                || !code(&grant.reason_code)
                || policy.exceptions.iter().any(|x| x.field == grant.field)
            {
                return Err(invalid());
            }
            policy.exceptions.push(Exception {
                actor: policy.actor.clone(),
                intent: policy.intent.clone(),
                step,
                field: grant.field,
                reason_code: grant.reason_code.clone(),
                // This policy lives for one decide call. generations checks
                // the real deadline before evaluation and again at effect
                // start. A rolling deadline is not part of grant identity.
                expires_at: i64::MAX,
                used: false,
            });
        }
        Ok(())
    }
}

fn max_age(field: Field) -> i64 {
    match field {
        Field::OpenPullRequests | Field::Outstanding(Obligation::Review) => 300,
        _ => 30,
    }
}
