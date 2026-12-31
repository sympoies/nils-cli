use crate::{CliContext, CliError, cli, lineage};
use serde_json::{Value, json};
use std::path::Path;

#[derive(clap::Args, Debug, Clone, Default)]
pub struct OperationArgs {
    /// Canonical UUIDv7 for a start. Supply the same value when retrying.
    #[arg(long, value_name = "UUID")]
    pub operation_id: Option<String>,
    /// Inspect a prior Console start operation without creating a session.
    #[arg(long, requires_all = ["via_console", "operation_id"], conflicts_with_all = ["prompt", "prompt_file", "prompt_stdin", "launch_env", "session_mode"])]
    pub reconcile: bool,
    #[command(flatten)]
    pub service: super::service::ServiceArgs,
}

pub(crate) fn start_args(
    context: &CliContext,
    mut args: cli::StartArgs,
    work: &lineage::WorkRequest,
) -> Result<Value, CliError> {
    let operation_id = args
        .console_operation
        .operation_id
        .clone()
        .unwrap_or_else(|| uuid::Uuid::now_v7().to_string());
    if !super::operation::valid_id(&operation_id) {
        return Err(super::invalid_operation_id());
    }
    args.console_operation.operation_id = Some(operation_id.clone());
    let service = args.console_operation.service.service.is_some();
    super::diagnostics::run(&operation_id, service, || build_args(context, args, work))
}

fn build_args(
    context: &CliContext,
    args: cli::StartArgs,
    work: &lineage::WorkRequest,
) -> Result<Value, CliError> {
    if args.console_operation.reconcile {
        return super::cli_operation(
            context,
            None,
            None,
            json!({}),
            &super::ChildLineage::default(),
            &args.console_operation,
        );
    }
    let mut session = json!({ "agent": args.agent.as_str() });
    if let Some(work) = &args.lifecycle.work_id {
        session["work_id"] = json!(work);
    }
    if let Some(managed) = args.lifecycle.lifecycle_managed {
        session["lifecycle_managed"] = json!(managed);
    }
    session.as_object_mut().expect("session object").extend(
        serde_json::to_value(&args.notice)
            .expect("notice fields")
            .as_object()
            .unwrap()
            .clone(),
    );
    if let Some(id) = &args.replaces {
        session["replaces"] = json!(id);
    }
    if args.resume.is_some() {
        session["resume"] = json!(args.resume);
    }
    if args.resume.is_none() || args.cwd.is_some() {
        let cwd = crate::absolute_path(args.cwd.as_deref().unwrap_or(Path::new(".")))?;
        session["cwd"] = json!(cwd.to_string_lossy());
    }
    if let Some(workspace) = &args.workspace {
        crate::origin::validate_workspace(workspace)?;
        session["workspace"] = json!(workspace);
    }
    let mut launch_env = crate::launch_env::from_flags(&args.launch_env)?;
    if args.agent == cli::AgentKind::Agy
        && let Some(model) = crate::non_empty_env(crate::agy::MODEL_ENV)
    {
        launch_env
            .entry(crate::agy::MODEL_ENV.into())
            .or_insert(model);
        crate::launch_env::validate(&launch_env)?;
    }
    if !launch_env.is_empty() {
        session["launch_env"] = json!(launch_env);
    }
    if args.title_mode == "pinned" {
        session["title_mode"] = json!(args.title_mode);
    }
    // A resumed conversation is always a terminal, so only a fresh start asks.
    if args.resume.is_none()
        && let Some(mode) = &args.session_mode
    {
        session["session_mode"] = json!(mode);
    }
    if let Some(title) = &args.title {
        session["title"] = json!(title);
    }
    if let Some(prompt) =
        crate::read_prompt(&args.prompt, args.prompt_file.as_deref(), args.prompt_stdin)?
    {
        session["prompt"] = json!(prompt);
    }
    if !args.agent_args.is_empty() {
        session["agent_args"] = json!(args.agent_args);
    }
    if let Some(profile) = &args.agent_profile {
        session["agent_profile"] = json!(profile);
    }
    if let Some(account) = &args.account {
        match args.agent {
            cli::AgentKind::Codex | cli::AgentKind::Claude | cli::AgentKind::Agy => (),
            _ => {
                return Err(CliError::usage(
                    "console-start-account-unsupported",
                    "--account requires Codex, Claude or agy",
                    None,
                ));
            }
        };
        session["account"] = json!(account);
    }
    // A service, an operator-level principal, may name any parent; a
    // relaying session only itself, which the relay records anyway.
    let parent = args.parent.resolve(context)?;
    if args.console_operation.service.service.is_none() {
        lineage::require_relay_own(context, parent.as_ref())?;
    }
    let lineage = super::ChildLineage {
        no_parent: args.no_parent,
        parent,
        work: work.clone(),
        role: args.role.clone(),
    };
    super::cli_operation(
        context,
        None,
        args.machine.as_deref(),
        session,
        &lineage,
        &args.console_operation,
    )
}

pub(crate) fn render_text(result: &Value) -> String {
    if let Some(state) = result["reconciliation"]["state"].as_str() {
        let mut text = format!(
            "console start operation {}: {state}; safe_to_retry={}\n",
            result["operation_id"].as_str().unwrap_or_default(),
            result["reconciliation"]["safe_to_retry"]
        );
        if let Some(id) = result["session"]["id"].as_str() {
            text.push_str(&format!("existing session: {id}\n"));
        }
        if let Some(candidates) = result["reconciliation"]["candidates"].as_array() {
            for candidate in candidates {
                text.push_str(&format!(
                    "candidate: {}/{}\n",
                    candidate["machine"].as_str().unwrap_or_default(),
                    candidate["session_id"].as_str().unwrap_or_default()
                ));
            }
        }
        return text;
    }
    let session = &result["session"];
    let id = session["id"].as_str().unwrap_or_default();
    let mut text = format!(
        "started {} session {id} on {} through Agent Console\n",
        session["agent"].as_str().unwrap_or_default(),
        result["machine"].as_str().unwrap_or_default(),
    );
    if let Some(command) = session["attach_command"].as_str() {
        text.push_str(&format!("attach: {command}\n"));
    }
    text
}
