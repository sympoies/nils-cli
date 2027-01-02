//! CLI adapter and explicit invocation scope for the shared identity resolver.
use crate::backend::{BackendCall, BackendProgram};
use crate::cli::{
    ActivityArgs, ActivityCommand, BINARY, Cli, Command, GlobalFlags, IdentityCommand, OrgArgs,
    OrgCommand, OrgHookCommand, RepoArgs, RepoCommand, RepoDeleteArgs, RepoHookCommand,
    RepoLifecycleArgs, RepoSettingsArgs, RepoSettingsCommand, SearchArgs,
};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::provider::{Provider, detect, detect_unscoped, git_remote_url};
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use nils_common::forge_identity::{self as identity, Authorization, Operation, Target};
use serde::Serialize;
use std::cell::RefCell;
use std::path::PathBuf;

mod app_operation;
pub(crate) mod fallback;
pub(crate) mod gitlab;
mod graphql_operation;
mod queue_cmd;
mod usage;
pub(crate) mod write_authority;

thread_local! { static SCOPE: RefCell<Option<(Target, Operation)>> = const { RefCell::new(None) }; }
pub struct Scope(Option<(Target, Operation)>);
pub(crate) fn current_scope() -> Option<(Target, Operation)> {
    SCOPE.with(|s| s.borrow().clone())
}
pub(crate) fn enter_scope(scope: Option<(Target, Operation)>) -> Scope {
    Scope(SCOPE.with(|s| s.replace(scope)))
}
/// Temporarily resolve explicit upstream API calls as reads of that repository.
pub(crate) fn api_read_scope(host: &str, repo: &str) -> Result<Scope, ForgeError> {
    let target = Target::new(host, repo).map_err(error)?;
    Ok(enter_scope(Some((target, Operation::ApiRead))))
}
impl Drop for Scope {
    fn drop(&mut self) {
        SCOPE.with(|s| *s.borrow_mut() = self.0.take());
    }
}
fn error(e: identity::Error) -> ForgeError {
    if e.code == "github_rate_limited" {
        return ForgeError::unavailable(
            schema_version_for(BINARY, "identity", 1),
            e.code,
            e.to_string(),
            None,
        );
    }
    if e.code == "identity_actor_unavailable"
        && let Some(details) = e.details.clone()
    {
        return ForgeError::validation_with_details(
            schema_version_for(BINARY, "identity", 1),
            e.code,
            if details["cause"]["operation"] == "gitlab_actor_lookup" {
                "GitLab actor lookup failed"
            } else {
                "GitHub actor lookup failed"
            },
            details,
        );
    }
    if matches!(
        e.code,
        "identity_probe_timeout" | "identity_probe_output_limit"
    ) && let Some(details) = e.details.clone()
    {
        return ForgeError::unavailable_with_details(
            schema_version_for(BINARY, "identity", 1),
            e.code,
            "GitHub actor lookup failed",
            details,
        );
    }
    if matches!(
        e.code,
        "identity_probe_timeout" | "identity_probe_output_limit"
    ) {
        return ForgeError::unavailable(
            schema_version_for(BINARY, "identity", 1),
            e.code,
            e.to_string(),
            None,
        );
    }
    ForgeError::validation(
        schema_version_for(BINARY, "identity", 1),
        e.code,
        e.to_string(),
        None,
    )
}
fn target_for_context(
    provider: Provider,
    host: &str,
    repo: &str,
    policy: &identity::LoadedPolicy,
) -> identity::Result<Target> {
    match provider {
        Provider::GitHub => Target::new(host, repo),
        Provider::GitLab
            if host.eq_ignore_ascii_case("gitlab.com")
                || policy
                    .policy
                    .gitlab_hosts
                    .iter()
                    .any(|configured| configured.eq_ignore_ascii_case(host)) =>
        {
            Target::new_gitlab(host, repo)
        }
        Provider::GitLab => Err(identity::Error::new(
            "identity_gitlab_host_not_configured_add_gitlab_hosts",
        )),
        Provider::Local => Err(identity::Error::new("identity_provider_unsupported")),
    }
}
/// A hook batch names a target per row, so each row enters its own scope (see
/// `webhook::batch`) instead of one process-wide target.
fn is_hook_batch(command: &Option<Command>) -> bool {
    match command {
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Hook(hook)),
        })) => matches!(hook.command, RepoHookCommand::Batch(_)),
        Some(Command::Org(OrgArgs {
            command: OrgCommand::Hook(hook),
            ..
        })) => matches!(hook.command, OrgHookCommand::Batch(_)),
        _ => false,
    }
}
/// The positional `<repo>` a repo lifecycle command names. The identity scope
/// must resolve the same target the lifecycle operation acts on; otherwise a
/// positional-only invocation is invisible to `scope` and fails as
/// `identity_target_unknown`.
fn repo_lifecycle_positional(command: &Option<Command>) -> Option<&str> {
    match command {
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Archive(RepoLifecycleArgs { target })),
        }))
        | Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Unarchive(RepoLifecycleArgs { target })),
        }))
        | Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Delete(RepoDeleteArgs { target, .. })),
        })) => target.as_deref(),
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Settings(RepoSettingsArgs { command })),
        })) => match command {
            RepoSettingsCommand::View(args) => args.target.as_deref(),
            RepoSettingsCommand::Diff(args) => args.target.as_deref(),
            RepoSettingsCommand::Apply(args) => args.target.as_deref(),
        },
        _ => None,
    }
}

/// Organization commands, and `repo settings diff --org`, authorize against the
/// organization, never a checkout.
fn org_target(cli: &Cli, global: &GlobalFlags) -> Result<Option<Target>, ForgeError> {
    let org = match &cli.command {
        Some(Command::Org(args)) => args.org.as_deref().ok_or_else(|| {
            ForgeError::validation(
                schema_version_for(BINARY, "identity", 1),
                "org_required",
                "--org is required",
                None,
            )
        })?,
        Some(Command::Repo(RepoArgs {
            command:
                Some(RepoCommand::Settings(RepoSettingsArgs {
                    command: RepoSettingsCommand::Diff(args),
                })),
        })) if args.org.is_some() => args.org.as_deref().unwrap_or_default(),
        _ => return Ok(None),
    };
    let ctx = detect_unscoped(global.provider_hint(), &global.remote, None, git_remote_url)?;
    if ctx.provider != Provider::GitHub {
        return Err(error(identity::Error::new("identity_provider_unsupported")));
    }
    Target::organization(&ctx.host, org)
        .map(Some)
        .map_err(error)
}
/// The organization named by `repo list --org <org>` or a search `org:<org>`
/// qualifier owns the identity target of an organization-scoped read. A query
/// naming different organizations leaves the target ambiguous.
fn org_identity_scope(
    command: &Option<Command>,
    global: &GlobalFlags,
) -> Result<Option<String>, ForgeError> {
    let org = match command {
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::List(args)),
        })) if global.repo.is_none() => args.org.clone(),
        Some(Command::Search(SearchArgs {
            command: Some(search),
        })) if global.repo.is_none() => {
            let mut orgs: Vec<String> = Vec::new();
            for org in crate::ops::search::query_orgs(search) {
                if !orgs.iter().any(|seen| seen.eq_ignore_ascii_case(&org)) {
                    orgs.push(org);
                }
            }
            match orgs.as_slice() {
                [] => return Ok(None),
                [org] => org.clone(),
                _ => {
                    return Err(ForgeError::validation(
                        schema_version_for(BINARY, "identity", 1),
                        "identity_target_ambiguous",
                        "search names multiple organizations; identity selection requires one org:<org> qualifier",
                        None,
                    ));
                }
            }
        }
        _ => return Ok(None),
    };
    Ok(Some(org))
}
pub fn scope(cli: &Cli, global: &GlobalFlags) -> Result<Scope, ForgeError> {
    let none = || Scope(None);
    if matches!(
        cli.command,
        Some(
            Command::Completion(_)
                | Command::Provider(_)
                | Command::Identity(_)
                | Command::OperationEffect(_)
        ) | None
    ) || global.is_local()
        || is_hook_batch(&cli.command)
    {
        return Ok(none());
    }
    let (_, _, effect, _) = crate::operation_effect::classify(cli);
    if !matches!(
        effect,
        nils_common::execution_effect::ProviderEffect::NetworkRead
            | nils_common::execution_effect::ProviderEffect::NetworkWrite
    ) {
        return Ok(none());
    }
    let Some(policy) = identity::load().map_err(error)? else {
        return Ok(none());
    };
    let cross_repository = matches!(
        &cli.command,
        Some(Command::Inbox(_))
            | Some(Command::Repo(RepoArgs {
                command: Some(RepoCommand::List(_))
            }))
            | Some(Command::Activity(ActivityArgs {
                command: Some(
                    ActivityCommand::Commits(_)
                        | ActivityCommand::Events(_)
                        | ActivityCommand::Summary(_)
                )
            }))
    ) && global.repo.is_none()
        || matches!(&cli.command, Some(Command::Search(SearchArgs { command: Some(command) })) if global.repo.is_none() && crate::ops::search::query_scoped(command));
    let target = if let Some(org) = org_target(cli, global)? {
        org
    } else if cross_repository {
        let host = if matches!(&cli.command, Some(Command::Inbox(_))) {
            if global
                .provider
                .as_ref()
                .is_some_and(|p| !matches!(p, crate::cli::ProviderFlag::Github))
            {
                return Err(error(identity::Error::new("identity_provider_unsupported")));
            }
            crate::ops::inbox::github_host(global)
        } else {
            let ctx =
                detect_unscoped(global.provider_hint(), &global.remote, None, git_remote_url)?;
            if ctx.provider != Provider::GitHub {
                return Err(error(identity::Error::new("identity_provider_unsupported")));
            }
            ctx.host
        };
        // The organization named by the command or query owns the target; a
        // command without one reads across repositories.
        let target = match org_identity_scope(&cli.command, global)? {
            Some(org) => Target::organization(&host, &org).map_err(error)?,
            None => Target::cross_repository(&host).map_err(error)?,
        };
        // Resolve metadata before inbox fan-out so ambiguity remains a typed
        // invocation error, rather than a provider-local query failure.
        policy
            .select(&target, None, Operation::ApiRead)
            .map_err(error)?;
        target
    } else {
        // A repo lifecycle command names its target positionally; the scope
        // must resolve that target, not just `--repo`.
        let ctx = detect(
            global.provider_hint(),
            &global.remote,
            repo_lifecycle_positional(&cli.command).or(global.repo.as_deref()),
            git_remote_url,
        )?;
        if ctx.provider == Provider::GitLab
            && matches!(
                &cli.command,
                Some(Command::Repo(RepoArgs {
                    command: Some(RepoCommand::View | RepoCommand::PushDefault(_)),
                }))
            )
        {
            // push-default writes through Git. Its only API call reads project metadata.
            let target = gitlab::target(&ctx, &policy)?;
            return Ok(enter_scope(Some((target, Operation::ApiRead))));
        }
        if ctx.provider != Provider::GitHub {
            if matches!(
                &cli.command,
                Some(Command::Issue(crate::cli::IssueArgs {
                    command: Some(
                        crate::cli::IssueCommand::Events(_)
                            | crate::cli::IssueCommand::LabelEvents { .. }
                    ),
                }))
            ) {
                return Err(crate::ops::issue_events::unsupported(ctx.provider));
            }
            return Err(error(identity::Error::new("identity_provider_unsupported")));
        }
        Target::new(
            &ctx.host,
            ctx.repo
                .as_deref()
                .ok_or_else(|| error(identity::Error::new("identity_target_unknown")))?,
        )
        .map_err(error)?
    };
    let op = if effect == nils_common::execution_effect::ProviderEffect::NetworkWrite {
        Operation::ApiWrite
    } else {
        Operation::ApiRead
    };
    if matches!(
        &cli.command,
        Some(Command::Repo(RepoArgs {
            command: Some(RepoCommand::Bootstrap(_))
        }))
    ) {
        policy
            .select(&target, None, Operation::GitPush)
            .map_err(error)?;
        let commit = policy
            .select(&target, None, Operation::Commit)
            .map_err(error)?;
        identity::verify_key(&commit.profile).map_err(error)?;
    }
    Ok(enter_scope(Some((target, op))))
}
fn target_from_call(call: &BackendCall) -> identity::Result<Option<Target>> {
    let args: Vec<_> = call.argv.iter().filter_map(|s| s.to_str()).collect();
    let host = call.resolved_host().unwrap_or("github.com");
    let mut candidates = Vec::new();
    for pair in args.windows(2) {
        if matches!(pair[0], "--repo" | "-R") {
            let parts: Vec<_> = pair[1].split('/').collect();
            let (host, repo) = match parts.len() {
                2 => (host, pair[1].to_string()),
                3 => (parts[0], format!("{}/{}", parts[1], parts[2])),
                _ => return Err(identity::Error::new("identity_target_invalid")),
            };
            candidates.push(Target::new(host, &repo)?);
        }
    }
    for arg in args.iter().filter(|_| args.first() == Some(&"api")) {
        if let Some(path) = arg.strip_prefix("repos/") {
            let parts: Vec<_> = path.split('/').collect();
            if parts.len() >= 2 {
                candidates.push(Target::new(
                    host,
                    &format!("{}/{}", parts[0], parts[1].split('?').next().unwrap()),
                )?);
            }
        }
    }
    let owner = args.iter().find_map(|a| a.strip_prefix("owner="));
    let name = args.iter().find_map(|a| a.strip_prefix("name="));
    if let (Some(owner), Some(name)) = (owner, name) {
        candidates.push(Target::new(host, &format!("{owner}/{name}"))?);
    }
    if candidates.windows(2).any(|p| p[0] != p[1]) {
        return Err(identity::Error::new("identity_target_ambiguous"));
    }
    Ok(candidates.pop())
}
pub fn prepare_api(
    call: &BackendCall,
    cmd: &mut std::process::Command,
    deadline: Option<std::time::Instant>,
) -> Result<Option<Authorization>, ForgeError> {
    identity::with_probe_deadline(deadline, || prepare_api_inner(call, cmd))
}
fn prepare_api_inner(
    call: &BackendCall,
    cmd: &mut std::process::Command,
) -> Result<Option<Authorization>, ForgeError> {
    if fallback::active() {
        let auth = fallback::authorize(call)?;
        auth.apply_api(cmd);
        return Ok(Some(auth));
    }
    let Some(authority) = api_authority(call)? else {
        return Ok(None);
    };
    let auth = authority
        .policy
        .authorize(
            &authority.target,
            authority.path.as_deref(),
            authority.operation,
            &call.program.executable(),
        )
        .map_err(error)?;
    auth.apply_api(cmd);
    Ok(Some(auth))
}
/// The configured policy and the target and operation a managed API call is
/// authorized for.
struct ApiAuthority {
    policy: identity::LoadedPolicy,
    target: Target,
    operation: Operation,
    path: Option<PathBuf>,
}
/// `None` when no identity policy applies.
fn api_authority(call: &BackendCall) -> Result<Option<ApiAuthority>, ForgeError> {
    let Some(policy) = identity::load().map_err(error)? else {
        return Ok(None);
    };
    if call.program != BackendProgram::Gh
        || call
            .resolved_host()
            .is_some_and(|host| policy.policy.is_gitlab(host))
    {
        return Err(error(identity::Error::new("identity_provider_unsupported")));
    }
    let scope = current_scope();
    let own = target_from_call(call).map_err(error)?;
    let target = scope
        .as_ref()
        .map(|(t, _)| t.clone())
        .or_else(|| own.clone())
        .ok_or_else(|| error(identity::Error::new("identity_target_unknown")))?;
    let path = identity::managed_path_optional(None).map_err(error)?;
    let app = policy
        .uses_github_app(&target, path.as_deref())
        .map_err(error)?;
    let operation = if app {
        app_operation::classify(call, &target)
    } else {
        graphql_operation::operation_of(call)
            .or_else(|| scope.map(|(_, o)| o))
            .unwrap_or(Operation::ApiWrite)
    };
    if target.host != call.resolved_host().unwrap_or("github.com")
        || own.as_ref().is_some_and(|t| t != &target)
    {
        let code = if app && operation == Operation::ApiWrite {
            "identity_operation_denied"
        } else {
            "identity_target_ambiguous"
        };
        return Err(error(identity::Error::new(code)));
    }
    Ok(Some(ApiAuthority {
        policy,
        target,
        operation,
        path,
    }))
}
/// The identity a managed call runs as, for sharing its rate-limit readings with
/// other processes. `None` without an identity policy or a readable credential.
pub(crate) fn quota_scope(call: &BackendCall) -> Option<identity::QuotaScope> {
    if fallback::active() {
        return fallback::quota_scope(call);
    }
    let authority = api_authority(call).ok()??;
    authority.policy.quota_scope(
        &authority.target,
        authority.path.as_deref(),
        authority.operation,
        &call.program.executable(),
    )
}
#[derive(Serialize)]
struct Explanation {
    enforced: bool,
    selection: Option<identity::Selection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    actor_probe: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    api_scope: Option<&'static str>,
    credential_verified: bool,
    signing_key_verified: bool,
}
pub fn run(
    global: &GlobalFlags,
    command: IdentityCommand,
    format: OutputFormat,
    remote_explicit: bool,
) -> Result<i32, ForgeError> {
    let command = match command {
        IdentityCommand::Usage(args) => return usage::run(args, format),
        IdentityCommand::Queue(args) => return queue_cmd::run(args, format),
        other => other,
    };
    identity::with_probe_deadline(None, || run_inner(global, command, format, remote_explicit))
}
fn run_inner(
    global: &GlobalFlags,
    command: IdentityCommand,
    format: OutputFormat,
    remote_explicit: bool,
) -> Result<i32, ForgeError> {
    let (doctor, operation) = match command {
        IdentityCommand::Explain { operation } => (false, operation.operation()),
        IdentityCommand::Doctor { operation } => (true, operation.operation()),
        IdentityCommand::Usage(_) | IdentityCommand::Queue(_) => {
            unreachable!("usage and queue are dispatched before policy loading")
        }
    };
    let policy = identity::load_ungated().map_err(error)?;
    let mut payload = Explanation {
        enforced: policy.is_some(),
        selection: None,
        actor_probe: None,
        api_scope: None,
        credential_verified: false,
        signing_key_verified: false,
    };
    if let Some(policy) = policy {
        let (target, provider) = if global.repo.is_none()
            && matches!(
                operation,
                Operation::GitRead | Operation::GitPush | Operation::Commit
            ) {
            let remote = if operation == Operation::Commit && !remote_explicit {
                identity::authoring_remote(None).map_err(error)?
            } else {
                global.remote.clone()
            };
            let (target, url) =
                identity::target_for_remote(None, &remote, operation != Operation::GitRead)
                    .map_err(error)?;
            let ctx = detect(global.provider_hint(), &remote, None, |_| Some(url.clone()))?;
            if ctx.provider == Provider::Local {
                return Err(error(identity::Error::new("identity_provider_unsupported")));
            }
            if ctx.host != target.host {
                return Err(error(identity::Error::new("identity_target_ambiguous")));
            }
            (target, ctx.provider)
        } else {
            let ctx = detect(
                global.provider_hint(),
                &global.remote,
                global.repo.as_deref(),
                git_remote_url,
            )?;
            let target = target_for_context(
                ctx.provider,
                &ctx.host,
                ctx.repo
                    .as_deref()
                    .ok_or_else(|| error(identity::Error::new("identity_target_unknown")))?,
                &policy,
            )
            .map_err(error)?;
            (target, ctx.provider)
        };
        if provider == Provider::GitLab {
            if doctor || operation == Operation::ApiWrite {
                return Err(error(identity::Error::new("identity_provider_unsupported")));
            }
            payload.actor_probe = Some("GET /api/v4/user (curl)");
            payload.api_scope = Some("project metadata only");
        } else if doctor && provider != Provider::GitHub {
            return Err(error(identity::Error::new("identity_provider_unsupported")));
        }
        let path = identity::managed_path_optional(None).map_err(error)?;
        let selection = policy
            .select(&target, path.as_deref(), operation)
            .map_err(error)?;
        if doctor {
            let _ = policy
                .authorize(
                    &target,
                    path.as_deref(),
                    operation,
                    &BackendProgram::Gh.executable(),
                )
                .map_err(error)?;
            if let Err(e) = identity::verify_key(&selection.profile) {
                policy
                    .audit(Some(&selection), &target, operation, e.code, None)
                    .map_err(error)?;
                return Err(error(e));
            }
            payload.credential_verified = true;
            payload.signing_key_verified = true;
        }
        payload.selection = Some(selection);
    }
    Ok(emit_success(
        schema_version_for(
            BINARY,
            if doctor {
                "identity.doctor"
            } else {
                "identity.explain"
            },
            1,
        ),
        payload,
        format,
        |p| {
            if let Some(s) = &p.selection {
                println!(
                    "principal={} rule={} profile={} target={}",
                    s.principal,
                    s.matched_rule,
                    s.profile_id,
                    s.target.key()
                );
            } else {
                println!("identity policy absent; existing behavior applies");
            }
            if let (Some(probe), Some(scope)) = (p.actor_probe, p.api_scope) {
                println!("actor_probe={probe} api_scope={scope}");
            }
            if doctor && p.enforced {
                println!("credential and signing key verified");
            }
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn actor_probe_adapter_keeps_typed_cause_and_retry_metadata() {
        let mut identity_error = identity::Error::new("identity_actor_unavailable");
        identity_error.details = Some(serde_json::json!({
            "retryable": true,
            "next_action": "retry_request",
            "cause": { "operation": "github_actor_lookup", "http_status": 503 }
        }));
        let error = error(identity_error);
        assert_eq!(error.kind(), "identity_actor_unavailable");
        assert_eq!(error.detail(), None);
        assert_eq!(error.exit_code(), nils_common::cli_contract::exit::DATA);
    }
}

#[cfg(test)]
mod app_boundary_tests;
