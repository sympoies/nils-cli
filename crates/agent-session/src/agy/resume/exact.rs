//! Exact-ID admission for a new managed launch. Only a published binding or
//! its private archive can select the workspace and provider home.
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use crate::agy::{self, account, control, protocol};
use crate::history_archive::ArchivedAccount;
use crate::provider_history::{self, HistoryError, agy as history};
use crate::start_resume::{self, Request, refusal};
use crate::{AgentKind, CliContext, CliError, SessionRecord, cli};

pub(crate) const LOAD_KEY: &str = "agy_acp_load";

#[derive(Debug)]
pub(crate) struct Load {
    id: String,
    home: PathBuf,
}

impl Load {
    // A provider_resume binding would prematurely advertise a successful
    // launch and require published process evidence during the handshake.
    pub(crate) fn stage(&self, record: &mut SessionRecord, home: &Path) -> Result<(), CliError> {
        if home != self.home {
            return Err(refusal("resume-account-mismatch"));
        }
        record
            .runtime
            .as_mut()
            .ok_or_else(control::invalid_binding)?
            .extra
            .insert(LOAD_KEY.into(), serde_json::json!(self.id));
        Ok(())
    }
}

pub(crate) fn pending(record: &SessionRecord) -> bool {
    record
        .runtime
        .as_ref()
        .is_some_and(|rt| rt.extra.contains_key(LOAD_KEY))
}

pub(crate) fn requested(record: &SessionRecord) -> Result<Option<&str>, CliError> {
    if pending(record) {
        return crate::runtime_extra_string(record, LOAD_KEY)
            .filter(|id| record.provider_resume.is_none() && protocol::valid_conversation_id(id))
            .map(Some)
            .ok_or_else(super::conversation_mismatch);
    }
    record
        .provider_resume
        .as_ref()
        .map(|_| super::conversation(record))
        .transpose()
}

pub(crate) struct Admission {
    pub(crate) account: Option<String>,
    cwd: PathBuf,
    load: Load,
    _guards: Vec<File>,
}

fn unknown() -> CliError {
    refusal("resume-source-unknown")
}

pub(crate) fn prove_processes(record: &SessionRecord) -> Result<(), CliError> {
    // The import path checks stopped records from any harness.
    let Some(runtime) = crate::structured_runtime::for_record(record) else {
        return Ok(());
    };
    runtime
        .verify_stopped(record)
        .map_err(|reason| match reason {
            crate::SessionTerminationFailure::ProcessStillRunning => refusal("resume-source-live"),
            _ => unknown(),
        })
}

// Preflight must not create a lock or change permissions. The bridge takes
// the real writer lock before spawning the child, including racing imports.
fn check_writer(context: &CliContext, id: &str) -> Result<(), CliError> {
    let path = context
        .state_dir
        .join("coordination")
        .join(start_resume::conversation_lock_name(AgentKind::Agy, id));
    let lock = match File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(unknown()),
    };
    lock.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => refusal("agy-resume-writer-live"),
        fs::TryLockError::Error(_) => unknown(),
    })
}

pub(crate) fn admit(
    context: &CliContext,
    request: &Request,
    tmux: &Path,
) -> Result<Admission, CliError> {
    if request.validate()? != AgentKind::Agy {
        return Err(refusal("resume-unsupported"));
    }
    let id = &request.resume;
    let (records, guards) = start_resume::matching_sources(context, AgentKind::Agy, id, None)?;
    let mut binding = None;
    for record in &records {
        start_resume::prove_stopped(context, record, tmux)?;
        prove_processes(record)?;
        if super::launch_plan(record).is_err() || crate::session_agent_profile(record).is_some() {
            return Err(refusal("resume-unsupported"));
        }
        let (_, home) = history::binding(record).ok_or_else(unknown)?;
        let current = (Path::new(&record.cwd), home);
        if binding
            .replace(current)
            .is_some_and(|prior| prior != current)
        {
            return Err(unknown());
        }
    }
    let key = provider_history::stable_history_id("agy", None, id);
    let archive = provider_history::read_archive_for_resume(
        &provider_history::archive_root(&context.state_dir),
        &key,
    )
    .map_err(|_| unknown())?;
    let mismatch = || refusal("resume-account-mismatch");
    if let Some(archive) = &archive {
        let home = history::archived_home(archive)
            .filter(|_| archive.provider_session_id == *id && archive.agent_profile.is_none())
            .ok_or_else(unknown)?;
        let archived = (Path::new(&archive.cwd), home);
        if binding
            .replace(archived)
            .is_some_and(|prior| prior != archived)
        {
            return Err(unknown());
        }
    }
    let (cwd, home) = binding.ok_or_else(|| refusal("resume-history-missing"))?;
    if !cwd.is_absolute()
        || cwd.canonicalize().ok().as_deref() != Some(cwd)
        || !cwd.is_dir()
        || request
            .cwd
            .as_ref()
            .is_some_and(|path| path.canonicalize().ok().as_deref() != Some(cwd))
    {
        return Err(unknown());
    }
    let account = account::nickname_for_home(home)?;
    if let Some(archive) = &archive {
        let original = match &archive.account {
            ArchivedAccount::Unknown => return Err(unknown()),
            ArchivedAccount::Default => None,
            ArchivedAccount::Named(name) => Some(name.as_str()),
        };
        if original != account {
            return Err(mismatch());
        }
    }
    if records.iter().any(|record| agy::bound(record) != account)
        || request
            .account
            .as_deref()
            .is_some_and(|name| Some(name) != account)
    {
        return Err(mismatch());
    }
    let selected = match account {
        Some(name) => account::home_for(name).map_err(|_| mismatch())?,
        None => agy::provider_home()?,
    };
    if selected.canonicalize().ok().as_deref() != Some(home) {
        return Err(mismatch());
    }
    history::verify_transcript(home, id).map_err(|error| match error {
        HistoryError::NotFound => refusal("resume-history-missing"),
        _ => unknown(),
    })?;
    check_writer(context, id)?;
    Ok(Admission {
        account: account.map(str::to_owned),
        cwd: cwd.to_owned(),
        load: Load {
            id: id.clone(),
            home: home.to_owned(),
        },
        _guards: guards,
    })
}

pub(crate) fn start(
    context: &CliContext,
    mut args: cli::StartArgs,
) -> Result<start_resume::StartView, CliError> {
    let request = Request::from_args(&args);
    let tmux = crate::resolve_tmux_bin(args.tmux_bin.as_deref());
    let admitted = admit(context, &request, &tmux)?;
    args.cwd = Some(admitted.cwd);
    args.agy_account = admitted.account;
    let plan = crate::InitialProviderPlan {
        agy_load: Some(admitted.load),
        ..Default::default()
    };
    let journal_id = crate::lifecycle::start_id(
        context,
        args.id.as_deref(),
        args.agent,
        args.title.as_deref(),
    )?;
    crate::lifecycle::attempt_created(context, &journal_id, "start", || {
        crate::start_session_inner_unjournaled(
            context,
            args,
            crate::StartFailureDisposition::ReturnError,
            None,
            Some(plan),
        )
    })
}
