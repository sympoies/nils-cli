//! Resolve a start before native admission, including for generated ids.
//! The same identity is used for the record, the tmux launch and replay.
use super::*;
use crate::{AgentKind, CliError, InitialLineage, OutputFormat, StartView, cli};
use serde_json::json;
use std::path::Path;

#[derive(Default, clap::Args, Deserialize)]
pub struct Creation {
    // HTTP input. CLI starts carry the operation in OperationArgs.
    #[arg(skip)]
    pub request_id: Option<String>,
    /// Primary issue or explicit work identifier for lifecycle admission.
    #[arg(long)]
    pub work_id: Option<String>,
    /// Request management under the host lifecycle policy.
    #[arg(long,num_args=0..=1,require_equals=true,default_missing_value="true")]
    pub lifecycle_managed: Option<bool>,
    #[arg(skip)]
    #[serde(skip)]
    pub(crate) serve: bool,
    #[arg(skip)]
    #[serde(skip)]
    pub(crate) deferred_prompt_digest: Option<String>,
    #[arg(skip)]
    #[serde(skip)]
    pub(crate) account: Option<String>,
    #[arg(skip)]
    #[serde(skip)]
    pub(crate) prepared: Option<Box<Reservation>>,
}

impl std::fmt::Debug for Creation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Creation").finish_non_exhaustive()
    }
}

#[derive(Default)]
pub(crate) struct Reservation {
    pub(crate) managed: Option<bool>,
    steps: Option<steps::Steps>,
    disabled_default: Option<bool>,
}

fn work(
    lineage: Option<&InitialLineage>,
    explicit: Option<&str>,
    id: &str,
    managed: bool,
) -> Result<String> {
    if !managed {
        return Ok(id.to_owned());
    }
    let issues = lineage
        .and_then(|l| l.work.as_ref())
        .map(|w| w.issues.as_slice())
        .unwrap_or_default();
    let name =
        |r: &crate::lineage::WorkRef| format!("{}:{}#{}", r.provider, r.repository, r.number);
    match (issues, explicit) {
        ([issue], None) => Ok(name(issue)),
        ([], None) => Err(missing("work-id-missing")),
        (_, None) => Err(missing("work-id-ambiguous")),
        (_, Some(value))
            if valid_work_id(value)
                && (issues.is_empty() || issues.iter().any(|i| name(i) == value)) =>
        {
            Ok(value.to_owned())
        }
        _ => Err(missing("work-id-mismatch")),
    }
}

impl Creation {
    // Even with enforcement disabled the host owns the creation marker.
    // Finish that path before reading a prompt or building a request digest.
    fn classify(
        &mut self,
        context: &CliContext,
    ) -> std::result::Result<Option<policy::Settings>, CliError> {
        let settings = policy::read(context)?;
        let managed = match (&settings, self.lifecycle_managed) {
            (None, Some(true)) => return Err(missing("lifecycle-policy").into()),
            (None, _) => None,
            (Some(s), Some(false)) if s.managed_by_default => {
                return Err(Refusal {
                    outcome: Outcome::Denied,
                    code: "managed-required",
                }
                .into());
            }
            (Some(s), value) => Some(s.managed_by_default || value == Some(true)),
        };
        if let Some(key) = self.request_id.as_deref() {
            crate::coordination::console_start::check_operation_id(key)?;
        }
        self.prepared = Some(Box::new(Reservation {
            managed,
            disabled_default: settings.as_ref().map(|s| s.managed_by_default),
            steps: None,
        }));
        Ok(settings.filter(|s| s.enabled))
    }

    #[allow(clippy::too_many_arguments)]
    fn prepare(
        &mut self,
        context: &CliContext,
        settings: policy::Settings,
        agent: AgentKind,
        id: Option<&str>,
        title: Option<&str>,
        lineage: Option<&InitialLineage>,
        params: serde_json::Value,
        tmux: Option<&Path>,
        format: OutputFormat,
    ) -> std::result::Result<Option<StartView>, CliError> {
        let reservation = self.prepared.as_mut().ok_or_else(uncertain)?;
        let managed = reservation
            .managed
            .ok_or_else(|| missing("management-unclassified"))?;
        let actor = if self.serve {
            settings.operator()
        } else {
            settings.cli_actor(context, None)?
        };
        let key = self
            .request_id
            .get_or_insert_with(|| uuid::Uuid::now_v7().to_string())
            .as_str();
        let original = receipts::original(context, key)?;
        let target_id = match &original {
            Some(target) if id.is_some_and(|id| id != target.session_id) => {
                return Err(changed().into());
            }
            Some(target) => target.session_id.clone(),
            None => crate::lifecycle::start_id(context, id, agent, title)?,
        };
        crate::validate_id(&target_id)?;
        let work_id =
            work(lineage, self.work_id.as_deref(), &target_id, managed).map_err(|error| {
                CliError::runtime(
                    "lifecycle-evidence-needed",
                    "EvidenceNeeded: specify --work-id or work_id",
                    Some(json!({"reason":error.code})),
                )
            })?;
        let initial = lineage.ok_or_else(|| missing("lineage"))?;
        let seed = initial.seed.finalize();
        let target = original.unwrap_or_else(|| Target {
            machine: seed.machine.clone(),
            session_id: target_id,
            created_at: jiff::Timestamp::now().to_string(),
            incarnation: uuid::Uuid::new_v4().to_string(),
            runtime_generation: 1,
        });
        if target.machine != seed.machine || !code(&target.machine) || !code(&target.session_id) {
            return Err(changed().into());
        }
        let op = Operation {
            actor: actor.0,
            request_id: key.to_owned(),
            target: target.clone(),
            managed,
            parent: seed.parent.clone(),
            parent_revision: 0,
            change: Change::Start { work_id },
            capacity: Some((
                crate::resolve_tmux_bin(tmux),
                params["replaces"].as_str().map(String::from),
            )),
            parameters: digest(&(
                agent.as_str(),
                id,
                title,
                &initial.role,
                &initial.work,
                &initial.origin,
                &seed.extra,
                &seed.opener,
                &seed.parent,
                crate::resolve_tmux_bin(tmux),
                params,
            )),
        };
        let Some(plan) = steps::Steps::prepare(context, op, settings)? else {
            let record =
                crate::load_session_record(context, &target.session_id).map_err(|_| uncertain())?;
            if Target::from_record(&record)? != target {
                return Err(changed().into());
            }
            let tmux = crate::resolve_tmux_bin(tmux);
            let mut view = StartView::new(
                format,
                crate::session_view(context, &record, None, Some(&tmux)),
                None,
            );
            view.replayed = true;
            return Ok(Some(view));
        };
        reservation.steps = Some(plan);
        Ok(None)
    }
}

pub(crate) fn interactive(
    context: &CliContext,
    args: &mut cli::StartArgs,
) -> std::result::Result<Option<StartView>, CliError> {
    if args.lifecycle.prepared.is_some() {
        return Ok(None);
    }
    if !args.lifecycle.serve {
        args.lifecycle.request_id = args.console_operation.operation_id.clone();
    }
    let Some(settings) = args.lifecycle.classify(context)? else {
        return Ok(None);
    };
    // Inspection persists the request binding. Refuse bad settings before
    // binding a new key, but let the writer resolve replays without reopening
    // a live conversation or reading a settings file that may have changed.
    if args.agent == AgentKind::Claude && !args.agent_args.is_empty() {
        let existing = match args.lifecycle.request_id.as_deref() {
            Some(key) => receipts::original(context, key)?.is_some(),
            None => false,
        };
        if !existing {
            crate::start_resume::check_claude_start_settings(context, args)?;
        }
    }
    let prompt = crate::read_prompt(&args.prompt, args.prompt_file.as_deref(), args.prompt_stdin)?;
    args.prompt = prompt;
    args.prompt_file = None;
    args.prompt_stdin = false;
    let prompt_digest = args
        .prompt
        .as_deref()
        .map(|text| crate::coordination::digest_bytes(text.as_bytes()))
        .or_else(|| args.lifecycle.deferred_prompt_digest.take());
    let params = json!({
        "mode": "interactive",
        "cwd": args.cwd,
        "agent_bin": crate::resolve_agent_bin(args.agent, args.agent_bin.as_deref()),
        "prompt": prompt_digest,
        "arguments": args.agent_args,
        "resume": args.resume,
        "move": args.move_id,
        "replaces": args.replaces,
        "profile": args.initial_agent_profile,
        "account": args.account,
        "codex_account": args.initial_codex_account,
        "agy_account": args.agy_account,
        "selected_account": args.lifecycle.account,
        "session_mode": args.session_mode,
        "delay": args.paste_delay_ms,
        "notice": args.notice,
        "launch": crate::launch_env::from_flags(&args.launch_env)?,
        "coordination": args.coordination_mode,
        "title_mode": args.title_mode,
        "title_state": args.initial_title_state,
        "workspace": args.workspace
    });
    args.lifecycle.prepare(
        context,
        settings,
        args.agent,
        args.id.as_deref(),
        args.title.as_deref(),
        args.initial_lineage.as_ref(),
        params,
        args.tmux_bin.as_deref(),
        args.format,
    )
}

pub(crate) fn run(
    context: &CliContext,
    args: &mut cli::RunArgs,
    lineage: &InitialLineage,
    cwd: &Path,
    prompt: &str,
) -> std::result::Result<Option<StartView>, CliError> {
    args.lifecycle.request_id = args.operation_id.take();
    let Some(settings) = args.lifecycle.classify(context)? else {
        return Ok(None);
    };
    let params = json!({
        "mode": "run",
        "cwd": cwd,
        "prompt": crate::coordination::digest_bytes(prompt.as_bytes()),
        "arguments": args.agent_args,
        "agent_bin": crate::resolve_agent_bin(args.agent, args.agent_bin.as_deref()),
        "coordination": args.coordination_mode
    });
    args.lifecycle.prepare(
        context,
        settings,
        args.agent,
        args.id.as_deref(),
        args.title.as_deref(),
        Some(lineage),
        params,
        args.tmux_bin.as_deref(),
        args.format,
    )
}

pub(crate) fn import(
    context: &CliContext,
    args: &mut crate::ProviderResumeImportArgs,
    archived: Option<&crate::history_archive::ArchivedAccount>,
) -> std::result::Result<Option<StartView>, CliError> {
    let Some(settings) = args.lifecycle.classify(context)? else {
        return Ok(None);
    };
    let params = json!({
        "mode": "import",
        "archived_account": archived,
        "agent_bin": crate::resolve_agent_bin(args.agent, args.agent_bin.as_deref()),
        "resume": args.provider_resume_id,
        "arguments": args.agent_args,
        "replaces": args.replaces,
        "launch": args.launch_env,
        "profile": args.agent_profile,
        "coordination": args.coordination_mode,
        "title_mode": args.title_mode,
        "title_state": args.title_state
    });
    args.lifecycle.prepare(
        context,
        settings,
        args.agent,
        args.id.as_deref(),
        args.title.as_deref(),
        Some(&args.initial_lineage),
        params,
        args.tmux_bin.as_deref(),
        args.format,
    )
}

// Only the creator holds this continuation. Dropping it on error or
// cancellation leaves the durable Launch attempt unconfirmed.
pub(crate) struct PendingLaunch(Box<steps::Steps>);

impl std::fmt::Debug for PendingLaunch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingLaunch").finish_non_exhaustive()
    }
}

impl PendingLaunch {
    pub(crate) fn confirm(self, context: &CliContext, acknowledged: bool) -> Result<()> {
        if !acknowledged {
            return Err(uncertain());
        }
        let _guard = crate::acquire_session_record_lock(context, &self.0.op.target.session_id)
            .map_err(|_| uncertain())?;
        self.0.confirm(context, Step::Launch)
    }
}

impl Reservation {
    pub(crate) fn finish_interactive(
        &mut self,
        context: &CliContext,
        view: &mut StartView,
        await_binding: bool,
    ) -> Result<()> {
        if await_binding {
            view.pending_launch = self
                .steps
                .take()
                .map(|steps| PendingLaunch(Box::new(steps)));
            Ok(())
        } else {
            self.launched(context)
        }
    }

    pub(crate) fn identity(&self) -> Option<(&str, &str, &str)> {
        self.steps.as_ref().map(|steps| {
            let target = &steps.op.target;
            (
                target.session_id.as_str(),
                target.created_at.as_str(),
                target.incarnation.as_str(),
            )
        })
    }
    pub(crate) fn reserve(
        &self,
        context: &CliContext,
        lineage: Option<&InitialLineage>,
    ) -> Result<()> {
        if let Some(steps) = &self.steps {
            let parent = lineage.and_then(|l| l.seed.parent());
            if parent != steps.op.parent.as_ref() {
                return Err(changed());
            }
            steps.begin(context, Step::Reserve)?;
        } else {
            let current = policy::read(context)?;
            if current.as_ref().is_some_and(|s| s.enabled)
                || current.map(|s| s.managed_by_default) != self.disabled_default
            {
                return Err(changed());
            }
        }
        Ok(())
    }
    pub(crate) fn reserved(&self, context: &CliContext) -> Result<()> {
        if let Some(steps) = &self.steps {
            steps.confirm(context, Step::Reserve)?
        }
        Ok(())
    }
    pub(crate) fn launch(&self, context: &CliContext) -> Result<Option<std::fs::File>> {
        if let Some(steps) = &self.steps {
            let gate = policy::mutation_lock(context)?;
            steps.begin(context, Step::Launch)?;
            Ok(Some(gate))
        } else {
            Ok(None)
        }
    }
    pub(crate) fn launched(&self, context: &CliContext) -> Result<()> {
        if let Some(steps) = &self.steps {
            steps.confirm(context, Step::Launch)?
        }
        Ok(())
    }
}
