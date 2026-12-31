//! Enforcement is an operator decision. No environment or request can select
//! the policy path. Tests use their own isolated state as the trust root.
use super::*;
use crate::{CliError, OutputFormat, coordination};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Debug, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Settings {
    pub enabled: bool,
    pub managed_by_default: bool,
    operator: Identity,
}

impl Settings {
    pub(crate) fn operator(&self) -> Principal {
        Principal(self.operator.clone())
    }

    pub(crate) fn cli_actor(&self, context: &CliContext, file: Option<&Path>) -> Result<Principal> {
        if std::env::var_os("AGENT_SESSION_ID").is_none() {
            return Ok(self.operator());
        }
        let denied = || Refusal {
            outcome: Outcome::Denied,
            code: "actor-unauthenticated",
        };
        let id = crate::non_empty_env("AGENT_SESSION_ID").ok_or_else(denied)?;
        let token = coordination::capability_token_from_file(file).map_err(|_| denied())?;
        Principal::session(context, &id, &token)
    }
}

fn invalid() -> Refusal {
    missing("lifecycle-policy")
}

pub(crate) fn read(_context: &CliContext) -> Result<Option<Settings>> {
    const NAME: &str = "lifecycle-policy.json";
    #[cfg(test)]
    let (system, user, root) = (
        _context.state_dir.join("system").join(NAME),
        _context.state_dir.join(NAME),
        _context.state_dir.as_path(),
    );
    #[cfg(not(test))]
    let (system, user, root) = (
        authority::system_path(cfg!(target_os = "macos")).with_file_name(NAME),
        authority::account_home()?
            .join(".config/agent-session")
            .join(NAME),
        Path::new("/"),
    );
    let mut selected = None;
    for path in [system, user] {
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Ok(meta) if selected.is_none() && meta.len() <= 4096 => {
                authority::trusted(&path, root, false).map_err(|_| invalid())?;
                selected = Some(path);
            }
            _ => return Err(invalid()),
        }
    }
    let Some(file) = selected else {
        return Ok(None);
    };
    let settings: Settings =
        serde_json::from_slice(&fs::read(file).map_err(|_| invalid())?).map_err(|_| invalid())?;
    let id = &settings.operator;
    if !code(&id.machine) || !code(&id.session_id) || !code(&id.incarnation) || id.created_at <= 0 {
        return Err(invalid());
    }
    Ok(Some(settings))
}

pub(crate) fn mutation_lock(context: &CliContext) -> Result<fs::File> {
    coordination::lock_private_store(context, "session-lineage.lock")
        .map_err(|_| missing("lineage-busy"))
}

#[derive(Debug, clap::Args)]
#[command(group(clap::ArgGroup::new("mode").required(true).args(["check","apply"])))]
pub struct Args {
    /// Report policy state and verify classifications without writing session records.
    #[arg(long)]
    check: bool,
    /// Classify every session in the manifest while enforcement is explicitly disabled.
    #[arg(long, requires = "manifest")]
    apply: bool,
    /// JSON array of exact id, created_at and managed values.
    #[arg(long)]
    manifest: Option<PathBuf>,
    /// Also verify the authority configuration and executable without executing it.
    #[arg(long, requires = "check")]
    check_authority: bool,
    #[arg(long,value_enum,default_value_t=OutputFormat::Text)]
    pub format: OutputFormat,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    id: String,
    created_at: String,
    managed: bool,
}

fn sessions(context: &CliContext) -> Result<Vec<String>> {
    let entries = match fs::read_dir(context.state_dir.join("sessions")) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        result => result.map_err(|_| invalid())?,
    };
    let mut ids = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|_| invalid())?;
        if !entry.file_type().map_err(|_| invalid())?.is_dir()
            || !fs::symlink_metadata(entry.path().join("session.json"))
                .map_err(|_| invalid())?
                .is_file()
        {
            return Err(invalid());
        }
        let id = entry.file_name().into_string().map_err(|_| invalid())?;
        crate::validate_id(&id).map_err(|_| invalid())?;
        ids.push(id);
    }
    ids.sort();
    Ok(ids)
}

fn inspect(context: &CliContext, args: &Args) -> Result<Value> {
    let settings = read(context)?;
    let state = match &settings {
        None => "missing",
        Some(s) if s.enabled => "enabled",
        Some(_) => "disabled",
    };
    if args.check_authority {
        authority::Host::resolve(context)?;
    }
    let mut plan = BTreeMap::new();
    if let Some(path) = &args.manifest {
        let entries: Vec<Entry> = serde_json::from_slice(&fs::read(path).map_err(|_| invalid())?)
            .map_err(|_| invalid())?;
        for entry in entries {
            if plan
                .insert(entry.id, (entry.created_at, entry.managed))
                .is_some()
            {
                return Err(changed());
            }
        }
    }
    let mut locks = Vec::new();
    let _exclusive = if args.apply {
        if state != "disabled" || std::env::var_os("AGENT_SESSION_ID").is_some() {
            return Err(Refusal {
                outcome: Outcome::Denied,
                code: "migration-requires-disabled-operator",
            });
        }
        Some((
            coordination::lock_private_store(context, "session-admission.lock")
                .map_err(|_| invalid())?,
            mutation_lock(context)?,
        ))
    } else {
        None
    };
    let ids = sessions(context)?;
    if args.manifest.is_some() && plan.keys().ne(ids.iter()) {
        return Err(changed());
    }
    let mut changes = Vec::new();
    let mut unclassified = 0;
    for id in &ids {
        if args.apply {
            locks.push(
                crate::try_acquire_session_record_lock(context, id)
                    .map_err(|_| invalid())?
                    .ok_or_else(|| missing("record-busy"))?,
            );
        }
        let mut record = crate::load_session_record(context, id).map_err(|_| invalid())?;
        if record.id != *id {
            return Err(changed());
        }
        let current = record.extra.get("lifecycle_managed");
        if let Some((timestamp, managed)) = plan.get(id) {
            if record.created_at != *timestamp
                || current.is_some_and(|v| v.as_bool() != Some(*managed))
            {
                return Err(changed());
            }
            if current.is_none() {
                record
                    .extra
                    .insert("lifecycle_managed".into(), json!(managed));
                changes.push(record);
            }
        } else if current.and_then(Value::as_bool).is_none() {
            unclassified += 1;
        }
    }
    if ids != sessions(context)? || settings != read(context)? {
        return Err(changed());
    }
    if args.apply {
        for record in &changes {
            crate::write_session_document(context, record).map_err(|_| uncertain())?;
        }
    } else {
        unclassified += changes.len();
    }
    Ok(
        json!({"policy":state,"records":ids.len(),"unclassified":unclassified,"classified":if args.apply{changes.len()}else{0},"authority_checked":args.check_authority}),
    )
}

pub(crate) fn run(context: &CliContext, args: Args) -> i32 {
    const NAME: &str = "lifecycle-policy";
    match inspect(context, &args) {
        Ok(data) => {
            let status = crate::render_single_success(NAME, args.format, &data, |data| {
                format!("{}\n", data)
            });
            if data["unclassified"] == 0 { status } else { 1 }
        }
        Err(e) => crate::render_error(NAME, args.format, CliError::from(e)),
    }
}
