//! New managed records from an exact, account-bound provider conversation.
use super::*;

mod codex;
pub(crate) mod deleted_codex;
mod history;
use history::resolve_history;
pub(crate) use history::{import_source, missing_history, root_error};
mod source_evidence;
pub(crate) use source_evidence::valid_stop_gaps;
use source_evidence::{StopGaps, observe_sources, report_gaps};
mod source_lock;
use source_lock::lock_source;

pub(crate) struct ProviderResumeImportArgs {
    pub(crate) lifecycle: lifecycle::writer::start::Creation,
    pub(crate) history_account: Option<history_archive::ResumeAccount>,
    pub(crate) ordinary_start: Option<Box<cli::StartArgs>>,
    pub(crate) launch_env: launch_env::LaunchEnv,
    pub(crate) agent: AgentKind,
    pub(crate) title_mode: display_metadata::TitleMode,
    pub(crate) provider_resume_id: String,
    pub(crate) title: Option<String>,
    pub(crate) title_state: Option<SessionTitleState>,
    pub(crate) id: Option<String>,
    pub(crate) replaces: Option<String>,
    pub(crate) coordination_mode: cli::CoordinationMode,
    pub(crate) tmux_bin: Option<PathBuf>,
    pub(crate) agent_bin: Option<PathBuf>,
    pub(crate) agent_profile: Option<String>,
    pub(crate) provider_config_dir: Option<PathBuf>,
    pub(crate) profile_auto_resume_supported: Option<bool>,
    pub(crate) profile_graceful_shutdown: Option<String>,
    pub(crate) codex_usage_account: Option<String>,
    pub(crate) agent_args: Vec<String>,
    pub(crate) initial_lineage: InitialLineage,
    pub(crate) format: OutputFormat,
}

#[derive(Debug)]
pub struct StartView {
    pub(crate) replayed: bool,
    pub(crate) pending_launch: Option<crate::lifecycle::writer::start::PendingLaunch>,
    pub(crate) stop_gaps: StopGaps,
    /// Where the resumed conversation's model came from, when the resume
    /// inherits one at all (#5681). Absent for a resume that selects its own.
    pub(crate) model_source: Option<ModelSource>,
    pub(crate) format: OutputFormat,
    pub result: SessionView,
    pub prompt_delivery_observation: Option<PromptDeliveryObservation>,
}

/// The provenance of the model a resumed conversation runs under.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelSource {
    /// The source conversation's own recorded model, which the launch bound.
    Source,
    /// Neither the source nor a request named one, so the provider default
    /// applies. The result says so rather than leaving it implicit (#5681).
    Unknown,
}

impl ModelSource {
    fn label(self) -> &'static str {
        match self {
            Self::Source => "source",
            Self::Unknown => "unknown",
        }
    }
}

impl StartView {
    pub(crate) fn new(
        format: OutputFormat,
        result: SessionView,
        prompt_delivery_observation: Option<PromptDeliveryObservation>,
    ) -> Self {
        Self {
            format,
            result,
            prompt_delivery_observation,
            replayed: false,
            pending_launch: None,
            stop_gaps: StopGaps::new(),
            model_source: None,
        }
    }

    pub(crate) fn resume_data(&self) -> Value {
        let mut data = json!({"session":self.result});
        if let Some(source) = self.model_source {
            data["model_source"] = json!(source.label());
        }
        report_gaps(&mut data, &self.stop_gaps);
        data
    }
}

/// The warning a rendered resume result carries about its model, if any.
fn model_source_notice(value: &Value) -> &'static str {
    match value["model_source"].as_str() {
        Some("unknown") => {
            "the resumed conversation recorded no model, so this launch runs on the provider default\n"
        }
        _ => "",
    }
}

pub(super) fn run_start(context: &CliContext, mut args: cli::StartArgs) -> i32 {
    let format = args.format;
    let start_command = if args.check_resume {
        CHECK_COMMAND
    } else {
        START_COMMAND
    };
    if let Some(id) = &args.replaces
        && let Err(error) = validate_id(id)
    {
        return render_error(start_command, format, error);
    }
    if let Some(model) = args.model.take() {
        if args.agent != AgentKind::Agy || args.resume.is_some() || args.console_operation.reconcile
        {
            return render_error(start_command, format, agy::model_unsupported());
        }
        // The shared flag parser checks duplicates and the allowlist before relay or launch.
        args.launch_env.push(format!("{}={model}", agy::MODEL_ENV));
    }
    if let Err(error) = agy::select_account(&mut args) {
        return render_error(start_command, format, error);
    }
    if let Err(error) = session_mode::check_start(&args) {
        return render_error(start_command, format, error);
    }
    if args.agent == AgentKind::Agy && args.move_id.is_some() {
        return render_error(start_command, format, agy::resume_unsupported());
    }
    if args.move_id.is_some() && args.via_console {
        if args.check_resume {
            return render_error(CHECK_COMMAND, format, refusal("resume-move-unavailable"));
        }
        return match coordination::console_resume_move::client::run_start(context, &args) {
            Ok(result) => render_single_success(START_COMMAND, format, &result, |data| {
                format!(
                    "started resumed session {} on {}\n",
                    data["session_id"], data["machine"]
                )
            }),
            Err(error) => render_error(START_COMMAND, format, error),
        };
    }
    if args.check_resume {
        return run_check(context, &args);
    }
    if args.account.is_some() && args.resume.is_none() && !args.via_console {
        return render_error(
            START_COMMAND,
            format,
            CliError::usage(
                "start-account-unsupported",
                "--account is only supported with --via-console or --resume",
                Some(json!({"session_created":false,"safe_to_retry":false})),
            ),
        );
    }
    if let Err(error) = notice::prepare_start(&mut args) {
        return render_error(START_COMMAND, format, error);
    }
    if let Err(error) = launch_env::from_flags(&args.launch_env) {
        return render_error(START_COMMAND, format, error);
    }
    if args.attest_role && non_empty_env("AGENT_SESSION_ID").is_some() {
        return render_error(
            START_COMMAND,
            format,
            CliError::data(
                "role-attestation-forbidden",
                "only a non-session operator launcher may attest a role",
                None,
            ),
        );
    }
    if args.forge_initiator.is_some() && non_empty_env("AGENT_SESSION_ID").is_some() {
        return render_error(
            START_COMMAND,
            format,
            CliError::data(
                "forge-initiator-rebind-forbidden",
                "managed sessions cannot replace their launch initiator",
                None,
            ),
        );
    }
    if let Err(err) = lineage::role_from_request(args.role.as_deref()) {
        return render_error(START_COMMAND, format, err);
    }
    let work = match lineage::WorkRequest::from_flags(
        args.program.as_deref(),
        &args.issues,
        args.no_inherit_work,
    ) {
        Ok(work) => work,
        Err(err) => {
            let command = if args.via_console {
                CONSOLE_START_COMMAND
            } else {
                START_COMMAND
            };
            return render_error(command, format, err);
        }
    };
    if args.via_console {
        if let Err(err) = lineage::require_root_for_role(args.role.as_deref(), !args.no_parent) {
            return render_error(CONSOLE_START_COMMAND, format, err);
        }
        let command = if args.resume.is_some() {
            START_COMMAND
        } else {
            CONSOLE_START_COMMAND
        };
        return match start_via_console(context, args, &work) {
            Ok(result) => render_single_success(command, format, &result, |value| {
                let mut text = render_console_started_text(value);
                if source_evidence::valid_stop_gaps(&value["stop_gaps"]) {
                    text.push_str(&source_evidence::gap_text(value));
                }
                text
            }),
            Err(err) => render_error(command, format, err),
        };
    }
    let (mut initial_lineage, warning) = match lineage::resolve_cli_start_named(
        context,
        args.no_parent,
        &args.parent,
        args.role.as_deref(),
        &work,
    ) {
        Ok(resolved) => resolved,
        Err(err) => return render_error(START_COMMAND, format, err),
    };
    if let Some(warning) = warning {
        eprintln!("warning: {warning}");
    }
    if let Err(err) =
        lineage::require_root_for_role(args.role.as_deref(), initial_lineage.seed.has_parent())
    {
        return render_error(START_COMMAND, format, err);
    }
    if let Some(initiator) = &args.forge_initiator {
        let context = nils_common::forge_identity::session::LaunchContext {
            initiator: initiator.clone(),
            role: args.role.clone(),
            attested_role: args.attest_role.then(|| args.role.clone()).flatten(),
        };
        let validation = if initiator == forge_identity::CONSOLE_RELAY_INITIATOR {
            Err(nils_common::forge_identity::Error::new(
                "identity_session_binding_invalid",
            ))
        } else {
            context.validate()
        };
        if let Err(err) = validation {
            return render_error(START_COMMAND, format, forge_identity::error(err));
        }
        initial_lineage.seed.set_forge_context(Some(context));
    }
    args.initial_lineage = Some(crate::InitialLineage {
        role: args.role.clone(),
        ..initial_lineage
    });
    let resuming = args.resume.is_some();
    let move_id = args.move_id.clone();
    match start_session(context, args, StartFailureDisposition::ReturnError) {
        Ok(view) if resuming => render_single_success(
            START_COMMAND,
            view.format,
            &match move_id {
                Some(id) => json!({"session":view.result,"move_id":id,"admission":"created"}),
                None => view.resume_data(),
            },
            |value| {
                format!(
                    "started resumed session {}\n{}{}",
                    value["session"]["id"],
                    model_source_notice(&value),
                    source_evidence::gap_text(value)
                )
            },
        ),
        Ok(view) => render_single_success(
            START_COMMAND,
            view.format,
            &view.result,
            render_started_text,
        ),
        Err(err) => render_error(START_COMMAND, format, err),
    }
}

const CHECK_COMMAND: &str = "resume-preflight";

pub(super) fn refusal(code: &'static str) -> CliError {
    let message = match code {
        "resume-move-unavailable" => "Console resume-move capability or routing is unavailable",
        "resume-move-aborted" => "the destination has recorded a terminal abort for this move",
        "resume-move-proof-missing" => "the exact destination move proof is unavailable",
        "resume-move-destination-reserved" => "the conversation is reserved for a destination move",
        "resume-history-missing" => {
            "the exact provider conversation is unavailable in the selected account history"
        }
        "resume-account-mismatch" => {
            "the requested account does not match the original conversation account"
        }
        "agy-resume-writer-live" => "another writer holds the recorded agy conversation",
        "resume-source-live" => "a managed source conversation still has a live or busy writer",
        "resume-source-unknown" => {
            "source account, ownership or stopped-runtime evidence is incomplete"
        }
        _ => "this resume request is not supported",
    };
    CliError::data(
        code,
        message,
        Some(json!({"session_created":false,"safe_to_retry":false})),
    )
}

pub(crate) fn unproven_codex_binding() -> CliError {
    CliError::data(
        "resume-source-unknown",
        format!(
            "the pending Codex account binding has no proof of application to this runtime. Use `{} resume <id>` with the existing managed session ID",
            crate::command_identity::executable()
        ),
        Some(
            json!({"session_created":false,"safe_to_retry":false,"reason":"codex-binding-unproven"}),
        ),
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Origin {
    LocalCli,
    Daemon,
}

impl Origin {
    fn for_start(args: &cli::StartArgs) -> Self {
        if args.lifecycle.serve || args.app_server_managed {
            Self::Daemon
        } else {
            Self::LocalCli
        }
    }
}

struct Admission {
    deleted: Option<Box<deleted_codex::Receipt>>,
    stop_gaps: StopGaps,
    account: String,
    config_dir: PathBuf,
    cwd: PathBuf,
    history_scope: Option<claude_account::history::HistoryScope>,
    abandoned_sources: Vec<SessionRecord>,
    // Existing source locks are observational: opening/flocking never creates
    // or rewrites a source record. Keep them until the new launch is committed.
    _sources: Vec<fs::File>,
}

/// The deliberately small, prompt-free read-only transport contract.
#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub agent: String,
    pub resume: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_args: Vec<String>,
}

impl Request {
    pub(crate) fn from_args(args: &cli::StartArgs) -> Self {
        Self {
            agent: args.agent.as_str().into(),
            resume: args.resume.clone().unwrap_or_default(),
            cwd: args.cwd.clone(),
            account: args.account.clone(),
            agent_profile: args
                .agent_profile
                .clone()
                .or(args.initial_agent_profile.clone()),
            agent_args: args.agent_args.clone(),
        }
    }
    pub(crate) fn validate(&self) -> Result<AgentKind, CliError> {
        let agent =
            AgentKind::from_name(&self.agent).ok_or_else(|| refusal("resume-unsupported"))?;
        let id = uuid::Uuid::parse_str(&self.resume).map_err(|_| refusal("resume-unsupported"))?;
        if self.agent_profile.is_some()
            || agent == AgentKind::Dsh
            || id.to_string() != self.resume
            || (agent == AgentKind::Agy && (!self.agent_args.is_empty() || id.is_nil()))
        {
            return Err(refusal("resume-unsupported"));
        }
        validate_agent_args(agent, &self.agent_args, Invocation::Interactive).map_err(|error| {
            if agent == AgentKind::Codex {
                error
            } else {
                refusal("resume-unsupported")
            }
        })?;
        if agent == AgentKind::Codex
            && self
                .agent_args
                .iter()
                .any(|arg| reserved_codex_resume_arg(arg).is_some())
        {
            return Err(refusal("resume-unsupported"));
        }
        Ok(agent)
    }
}

fn source_account(
    record: &SessionRecord,
    requested: Option<&str>,
) -> Result<(String, PathBuf), CliError> {
    let unknown = || refusal("resume-source-unknown");
    let mut bound = record.clone();
    let pending = claude_account::abandon_next_for_resume(&mut bound).map_err(|_| unknown())?;
    let view = claude_account::view_for_record(&bound).ok_or_else(unknown)?;
    if claude_account::state_blocks_relaunch(&view) {
        return Err(unknown());
    }
    let account = view.selected_account.ok_or_else(unknown)?;
    if pending && requested.is_none() {
        return Err(CliError::data(
            "resume-account-transition-pending",
            "select the bound account explicitly to abandon the pending switch, or resume the existing session to apply it",
            Some(json!({"session_created":false,"safe_to_retry":false})),
        ).with_hint(format!("run `{} resume {}` to retry the queued account", crate::command_identity::executable(), record.id)));
    }
    Ok((
        account,
        claude_account::config_dir_for_runtime(&bound).ok_or_else(unknown)?,
    ))
}

pub(crate) fn prove_stopped(
    context: &CliContext,
    record: &SessionRecord,
    tmux: &Path,
) -> Result<(), CliError> {
    match restart::resume_status(tmux, record) {
        restart::ResumeStatus::Running => return Err(refusal("resume-source-live")),
        restart::ResumeStatus::Unknown { .. } => return Err(refusal("resume-source-unknown")),
        restart::ResumeStatus::Stopped => {}
    }
    let unknown = || refusal("resume-source-unknown");
    let prior = persisted_prior_tmux_runtime_identities(record).map_err(|_| unknown())?;
    verify_stopped_process_runtimes(&prior, Duration::ZERO).map_err(|_| unknown())?;
    match persisted_tmux_runtime_identity(record).map_err(|_| unknown())? {
        Some(identity)
            if identity.process_group_id.is_some()
                || crate::runtime_is_from_prior_boot(&identity) =>
        {
            verify_stopped_tmux_runtime(tmux, &record.tmux_session, &identity, Duration::ZERO)
                .map_err(|_| unknown())?
        }
        None if runtime_is_proven_never_launched(record) && prior.is_empty() => {}
        _ => return Err(unknown()),
    }
    if matches!(
        persisted_tmux_termination_state(record).map_err(|_| unknown())?,
        Some(TmuxTerminationState::Pending { .. } | TmuxTerminationState::FreezePending { .. })
    ) {
        return Err(unknown());
    }
    // A new record is not an escape from auth quarantine or an unsettled
    // provider/account transition. Existing recovery owns those decisions.
    coordination::auth_effects::resume_source_closed(context, record)?;
    auth_incident::recovery::ensure_input_allowed(context, record).map_err(|_| unknown())?;
    Ok(())
}

pub(crate) fn matching_sources(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
    exclude: Option<&str>,
) -> Result<(Vec<SessionRecord>, Vec<fs::File>), CliError> {
    find_matching_sources(context, agent, id, exclude, true)
}

pub(crate) fn has_matching_record(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
) -> Result<bool, CliError> {
    find_matching_sources(context, agent, id, None, false).map(|(matching, _)| !matching.is_empty())
}

/// Records other than `exclude` bound to conversation `id`, read without locks.
pub(crate) fn other_records(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
    exclude: &str,
) -> Result<Vec<SessionRecord>, CliError> {
    find_matching_sources(context, agent, id, Some(exclude), false).map(|(matching, _)| matching)
}

fn find_matching_sources(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
    exclude: Option<&str>,
    take_locks: bool,
) -> Result<(Vec<SessionRecord>, Vec<fs::File>), CliError> {
    let mut matching = Vec::new();
    let mut sources = Vec::new();
    let entries = match fs::read_dir(context.state_dir.join("sessions")) {
        Ok(entries) => Some(entries),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(_) => return Err(refusal("resume-source-unknown")),
    };
    for entry in entries.into_iter().flatten() {
        let entry = entry.map_err(|_| refusal("resume-source-unknown"))?;
        let kind = entry
            .file_type()
            .map_err(|_| refusal("resume-source-unknown"))?;
        if kind.is_symlink() {
            return Err(refusal("resume-source-unknown"));
        }
        if !kind.is_dir() {
            continue;
        }
        let source_id = entry
            .file_name()
            .into_string()
            .map_err(|_| refusal("resume-source-unknown"))?;
        if exclude == Some(source_id.as_str()) {
            continue;
        }
        let read = || {
            let path = entry.path().join("session.json");
            let resolved = ensure_record_in_session_dir(context, &path, &entry.path(), &source_id)
                .map_err(|_| refusal("resume-source-unknown"))?;
            let record = read_session_record(&resolved.record_path)
                .map_err(|_| refusal("resume-source-unknown"))?;
            validate_record_id(&record, &source_id, &resolved.record_path)
                .map_err(|_| refusal("resume-source-unknown"))?;
            Ok::<_, CliError>(record)
        };
        // A directory with no record cannot be a source; a present record
        // that cannot be read or validated still refuses.
        if matches!(
            fs::symlink_metadata(entry.path().join("session.json")),
            Err(e) if e.kind() == io::ErrorKind::NotFound
        ) {
            eprintln!("warning: skipped session directory without session.json: {source_id}");
            continue;
        }
        let observed = read()?;
        let matches = |r: &SessionRecord| {
            r.agent == agent.as_str()
                && r.provider_resume
                    .as_ref()
                    .is_some_and(|p| p.provider == agent.as_str() && p.session_id == id)
        };
        if !matches(&observed) {
            continue;
        }
        if !take_locks {
            matching.push(observed);
            continue;
        }
        sources.push(lock_source(context, &source_id)?);
        let current = read()?;
        if !matches(&current) {
            return Err(refusal("resume-source-unknown"));
        }
        matching.push(current);
    }
    Ok((matching, sources))
}

pub(super) fn guard_other_writers(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
    target: Option<&SessionRecord>,
    tmux: &Path,
) -> Result<Vec<fs::File>, CliError> {
    let exclude = target.map(|record| record.id.as_str());
    let (records, locks) = matching_sources(context, agent, id, exclude)?;
    // A local relaunch must recheck the same source evidence as start --resume.
    // Imports have no target record and still require a complete stop.
    if let Some(target) = target
        && matches!(agent, AgentKind::Claude | AgentKind::Codex)
        && !records.is_empty()
    {
        observe_sources(context, &records, tmux, Path::new(&target.cwd))?;
    } else {
        for record in &records {
            prove_stopped(context, record, tmux)?;
            agy::resume::prove_processes(record)?;
        }
    }
    Ok(locks)
}

fn admit(
    context: &CliContext,
    args: &Request,
    tmux: &Path,
    account_explicit: bool,
    agent_bin: Option<&Path>,
    origin: Origin,
) -> Result<Admission, CliError> {
    let agent = args.validate()?;
    cli::resume_move::source_fence::ensure_unfenced(context, agent, &args.resume)?;
    if agent == AgentKind::Codex {
        return codex::admit(context, args, tmux, agent_bin, origin);
    }
    let id = &args.resume;
    let (matching, sources) = matching_sources(context, agent, id, None)?;
    let mut history_scope = None;
    let mut original = if matching.is_empty() {
        // An execution-account pin is not original deleted-source authority.
        match args.account.as_deref().filter(|_| account_explicit) {
            Some(account) => {
                let resolved = claude_account::history::root(account)?;
                history_scope = Some(resolved.history_scope);
                let config_dir = resolved.config_dir;
                // The shared resolver deduplicates by cwd. Deleted-source
                // admission needs one exact file, even when copies share cwd.
                let mut matches = std::collections::BTreeSet::new();
                let mut budget = nils_provider_resume::ClaudeResumeScanBudget::from_env();
                let complete = nils_provider_resume::collect_claude_named_resume_matches(
                    &config_dir.join("projects"),
                    id,
                    &mut matches,
                    &mut budget,
                );
                if !complete || budget.truncated || matches.len() > 1 {
                    return Err(refusal("resume-source-unknown"));
                }
                if !matches.iter().any(|candidate| {
                    candidate.path.file_name().and_then(|name| name.to_str())
                        == Some(format!("{id}.jsonl").as_str())
                }) {
                    return Err(missing_history(AgentKind::Claude));
                }
                Some((account.to_string(), config_dir))
            }
            None => {
                admission::check_claude_account(context, agent, false)?;
                // Host-login history alone is never account authority.
                resolve_history(agent, id, None)?;
                return Err(refusal("resume-source-unknown"));
            }
        }
    } else {
        None
    };
    for record in &matching {
        if let Err(error) = admission::check_relaunch(context, record) {
            prove_stopped(context, record, tmux)?;
            return Err(error);
        }
        let account = source_account(record, args.account.as_deref().filter(|_| account_explicit))?;
        if args.account.as_ref().is_some_and(|a| a != &account.0) {
            return Err(refusal("resume-account-mismatch"));
        }
        if original.as_ref().is_some_and(|a| a != &account) {
            return Err(refusal(if args.account.is_some() {
                "resume-account-mismatch"
            } else {
                "resume-source-unknown"
            }));
        }
        original = Some(account);
    }
    let (account, config_dir) = original.expect("admitted account authority");
    if account.is_empty() {
        return Err(refusal("resume-source-unknown"));
    }
    let source = resolve_history(agent, id, Some(&config_dir))?;
    let cwd = resolve_cwd(Some(&source.cwd)).map_err(|_| refusal("resume-unsupported"))?;
    if let Some(requested) = args.cwd.as_deref() {
        let requested = resolve_cwd(Some(requested)).map_err(|_| refusal("resume-unsupported"))?;
        if requested != cwd {
            return Err(refusal("resume-unsupported"));
        }
    }
    claude_account::validate_config_dir(&config_dir, unsafe { libc::geteuid() })
        .map_err(|_| refusal("resume-account-mismatch"))?;
    // Deleted-source root resolution already checked this roster.
    if !matching.is_empty() {
        let accounts = claude_account::list_accounts()
            .map_err(|_| refusal("resume-unsupported"))?
            .accounts;
        if !accounts.iter().any(|a| a.account == account) {
            return Err(refusal("resume-account-mismatch"));
        }
    }
    let stop_gaps = observe_sources(context, &matching, tmux, &cwd)?;
    let history_scope = match history_scope {
        Some(scope) => scope,
        None => claude_account::history::observed_scope(&config_dir)?,
    };
    let mut abandoned_sources = Vec::new();
    for mut record in matching {
        if claude_account::abandon_next_for_resume(&mut record)
            .map_err(|_| refusal("resume-source-unknown"))?
        {
            abandoned_sources.push(record);
        }
    }
    Ok(Admission {
        deleted: None,
        stop_gaps,
        account,
        config_dir,
        cwd,
        history_scope: Some(history_scope),
        abandoned_sources,
        _sources: sources,
    })
}

pub(crate) const PREFLIGHT_SCHEMA: &str = "cli.agent-session.resume-preflight.v1";

pub(crate) fn preflight(
    context: &CliContext,
    request: &Request,
    tmux: &Path,
    machine: &str,
) -> Result<Value, CliError> {
    preflight_with_bin(context, request, tmux, machine, None, Origin::Daemon)
}

fn preflight_with_bin(
    context: &CliContext,
    request: &Request,
    tmux: &Path,
    machine: &str,
    agent_bin: Option<&Path>,
    origin: Origin,
) -> Result<Value, CliError> {
    account_broker::adopt_serve_brokers(&context.state_dir);
    if request.agent == AgentKind::Agy.as_str() {
        let admitted = agy::resume::admit(context, request, tmux)?;
        return Ok(
            json!({"agent":"agy","provider_session_id":request.resume,"machine":machine,"account":admitted.account}),
        );
    }
    let admitted = admit(context, request, tmux, true, agent_bin, origin)?;
    let mut data = json!({"agent":request.agent,"provider_session_id":request.resume,"machine":machine,"account":admitted.account});
    if let Some(scope) = admitted.history_scope {
        data["history_scope"] = json!(scope);
    }
    report_gaps(&mut data, &admitted.stop_gaps);
    Ok(data)
}

fn run_check(context: &CliContext, args: &cli::StartArgs) -> i32 {
    let result = if args.move_id.is_some() {
        cli::resume_move::move_preflight(context, args)
    } else if args.via_console {
        coordination::resume_preflight::check_args(context, args)
    } else {
        preflight_with_bin(
            context,
            &Request::from_args(args),
            &resolve_tmux_bin(args.tmux_bin.as_deref()),
            &board::machine_identity(None, context),
            args.agent_bin.as_deref(),
            Origin::LocalCli,
        )
    };
    match result {
        Ok(data) => render_single_success(CHECK_COMMAND, args.format, &data, |value| {
            format!(
                "resume available for {} on {}\n{}",
                value["agent"],
                value["machine"],
                source_evidence::gap_text(value)
            )
        }),
        Err(error) => render_error(CHECK_COMMAND, args.format, error),
    }
}

pub(crate) fn check_claude_start_settings(
    context: &CliContext,
    args: &cli::StartArgs,
) -> Result<(), CliError> {
    let cwd = if args.resume.is_some() {
        // A relative settings file belongs to the admitted conversation.
        // Drop source locks before the writer contacts the authority.
        account_broker::adopt_serve_brokers(&context.state_dir);
        admit(
            context,
            &Request::from_args(args),
            &resolve_tmux_bin(args.tmux_bin.as_deref()),
            args.initial_resume_account_explicit.unwrap_or(true),
            args.agent_bin.as_deref(),
            Origin::for_start(args),
        )?
        .cwd
    } else {
        resolve_cwd(args.cwd.as_deref())?
    };
    startup::claude_settings::prepare(&cwd, &args.agent_args, None)?;
    Ok(())
}

pub(super) fn start(context: &CliContext, mut args: cli::StartArgs) -> Result<StartView, CliError> {
    if args.agent == AgentKind::Agy {
        return agy::resume::start(context, args);
    }
    if args.move_id.is_some() {
        return cli::resume_move::start(context, args);
    }
    account_broker::adopt_serve_brokers(&context.state_dir);
    // An observational pass happens before any lock/store/operation creation.
    // It is not authorization: guarded admission is repeated after preparation
    // and holds every final source lock through ordinary persistence/launch.
    let mut request = Request::from_args(&args);
    let tmux = resolve_tmux_bin(args.tmux_bin.as_deref());
    let account_explicit = args.initial_resume_account_explicit.unwrap_or(true);
    let origin = Origin::for_start(&args);
    drop(admit(
        context,
        &request,
        &tmux,
        account_explicit,
        args.agent_bin.as_deref(),
        origin,
    )?);
    let _conversation = conversation_lock(context, args.agent, args.resume.as_deref().unwrap())
        .map_err(|error| {
            refusal(if error.code() == "coordination-lock-timeout" {
                "resume-source-live"
            } else {
                "resume-source-unknown"
            })
        })?;
    let admitted = admit(
        context,
        &request,
        &tmux,
        account_explicit,
        args.agent_bin.as_deref(),
        origin,
    )?;
    if args.agent == AgentKind::Claude {
        // Refuse before materialization or settling a source's pending account switch.
        startup::claude_settings::prepare(&admitted.cwd, &args.agent_args, None)?;
    }
    let selected_account = admitted.account.clone();
    args.cwd = Some(admitted.cwd.clone());
    request.cwd = args.cwd.clone();
    let prepared = if args.agent == AgentKind::Codex {
        codex::prepare(&args, context)?;
        admitted.config_dir.clone()
    } else {
        claude_account::materialize(&selected_account)
            .map_err(|_| refusal("resume-account-mismatch"))?
    };
    if prepared != admitted.config_dir {
        return Err(refusal("resume-account-mismatch"));
    }
    // Broker preparation is an external call. Keep the conversation guard,
    // then reacquire all source guards and recheck authority/history so a
    // source first observed during preparation cannot bypass final admission.
    let selected_receipt = admitted.deleted;
    drop(admitted._sources);
    // Keep the original account request here: a resolved account is not
    // explicit consent to cancel an intent that appeared during preparation.
    let admitted = admit(
        context,
        &request,
        &tmux,
        account_explicit,
        args.agent_bin.as_deref(),
        origin,
    )?;
    if admitted.deleted != selected_receipt {
        return Err(deleted_codex::unknown());
    }
    if admitted.account != selected_account || prepared != admitted.config_dir {
        return Err(refusal("resume-account-mismatch"));
    }
    if args.agent == AgentKind::Codex {
        args.initial_codex_account = Some(admitted.account.clone());
        args.initial_codex_account_source = Some("explicit".into());
    }
    args.account = Some(admitted.account.clone());
    // Settle only the final admitted source snapshots while their writer
    // guards and the conversation guard remain held. Failed final admission
    // must leave any pending account transition untouched.
    for mut source in admitted.abandoned_sources {
        source.updated_at = jiff::Timestamp::now().to_string();
        write_session_record(context, &source)?;
    }
    if args.agent == AgentKind::Codex {
        args.initial_provider_config_dir = Some(prepared);
    } else {
        // The Claude account binding owns this directory from its first launch
        // onward. Recording it in the launch-profile field would outlive an
        // account switch and keep the runtime on the old account.
        args.initial_claude_account_dir = Some(prepared);
    }
    let initial_lineage = args
        .initial_lineage
        .take()
        .ok_or_else(|| refusal("resume-source-unknown"))?;
    let import = ProviderResumeImportArgs {
        lifecycle: Default::default(),
        launch_env: launch_env::from_flags(&args.launch_env)?,
        agent: args.agent,
        title_mode: if args.title_mode == "pinned" {
            display_metadata::TitleMode::Pinned
        } else {
            display_metadata::TitleMode::Auto
        },
        provider_resume_id: args.resume.clone().unwrap(),
        title: args.title.clone(),
        title_state: args.initial_title_state.clone(),
        id: args.id.clone(),
        replaces: args.replaces.clone(),
        coordination_mode: args.coordination_mode,
        tmux_bin: args.tmux_bin.clone(),
        agent_bin: args.agent_bin.clone(),
        agent_profile: None,
        provider_config_dir: Some(admitted.config_dir.clone()),
        profile_auto_resume_supported: None,
        profile_graceful_shutdown: None,
        codex_usage_account: None,
        agent_args: args.agent_args.clone(),
        initial_lineage,
        format: args.format,
        history_account: None,
        ordinary_start: Some(Box::new(args)),
    };
    let journal_id = lifecycle::start_id(
        context,
        import.id.as_deref(),
        import.agent,
        import.title.as_deref(),
    )?;
    if let Some(receipt) = &admitted.deleted {
        if journal_id == receipt.source_id {
            return Err(deleted_codex::unknown());
        }
        coordination::deleted_codex::claim(context, receipt)?;
    }
    let mut view = lifecycle::attempt_created(context, &journal_id, "start", || {
        start_provider_resume_session(context, None, import)
    })?;
    view.stop_gaps = admitted.stop_gaps;
    Ok(view)
}

pub(super) fn conversation_lock(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
) -> Result<fs::File, CliError> {
    let guard = raw_conversation_lock(context, agent, id)?;
    cli::resume_move::source_fence::ensure_unfenced(context, agent, id)?;
    Ok(guard)
}

pub(crate) fn raw_conversation_lock(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
) -> Result<fs::File, CliError> {
    let _control = cli::resume_move::destination::writer_guard(context, agent, id)?;
    committed_move_conversation_lock(context, agent, id)
}

pub(crate) fn committed_move_conversation_lock(
    context: &CliContext,
    agent: AgentKind,
    id: &str,
) -> Result<fs::File, CliError> {
    coordination::lock_private_store(context, &conversation_lock_name(agent, id))
}

pub(crate) fn conversation_lock_name(agent: AgentKind, id: &str) -> String {
    let digest = cli::resume_move::sha256(format!("{}:{id}", agent.as_str()).as_bytes());
    format!("provider-resume-{digest}.lock")
}

pub(super) fn bind_claude(
    record: &mut SessionRecord,
    initial: &InitialClaudeAccount,
    resumed: bool,
    config_dir: Option<&Path>,
) -> Result<(), CliError> {
    if resumed {
        claude_account::bind_prepared_initial(
            record,
            &initial.account,
            initial.selection_source,
            config_dir.ok_or_else(|| refusal("resume-account-mismatch"))?,
        )
    } else {
        claude_account::bind_initial(record, &initial.account, initial.selection_source)
    }
}
