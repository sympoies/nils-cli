//! Provider account switching for one session, shared by serve's
//! `PUT /sessions/{id}/account` and the `agent-session account` CLI so the two
//! surfaces cannot drift.

use std::path::Path;

use serde::Serialize;
use serde_json::{Value, json};

use crate::claude_account::ClaudeAccountView;
use crate::cli::{AccountArgs, AccountCommand};
use crate::codex_account::CodexAccountView;
use crate::{
    AgentKind, CliContext, CliError, SessionRecord, load_session_record, render_error,
    render_single_success, resolve_tmux_bin, write_session_record,
};

pub(crate) mod auth_recheck;
pub(crate) mod claude_idle;
mod claude_resume;
mod nicknames;

const SHOW_COMMAND: &str = "account-show";
const SWITCH_COMMAND: &str = "account-switch";

/// One session's provider account projection and the runtime it is fenced to.
#[derive(Debug, Serialize)]
pub(crate) struct SessionAccount {
    id: String,
    agent: String,
    session_incarnation: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    codex_account: Option<CodexAccountView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    claude_account: Option<ClaudeAccountView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    auth_recheck: Option<auth_recheck::AuthRecheck>,
    #[serde(skip_serializing_if = "Option::is_none")]
    admission_reason: Option<&'static str>,
    /// The exact bound and pending nickname, the same for every provider.
    #[serde(flatten)]
    nicknames: nicknames::Nicknames,
}

impl SessionAccount {
    /// Refresh the nicknames from the provider views as they now stand.
    fn read_nicknames(&mut self, record: &SessionRecord) {
        let view = self
            .codex_account
            .as_ref()
            .and_then(|view| serde_json::to_value(view).ok())
            .or_else(|| {
                self.claude_account
                    .as_ref()
                    .and_then(|view| serde_json::to_value(view).ok())
            });
        self.nicknames = nicknames::of(record, view);
    }
}

/// A Claude switch result: the runtime it is fenced to, the account view and,
/// when a same-account recheck owned an authentication quarantine, its outcome.
pub(crate) struct ClaudeSwitch {
    pub(crate) session_incarnation: Option<String>,
    pub(crate) view: Option<ClaudeAccountView>,
    pub(crate) auth_recheck: Option<auth_recheck::AuthRecheck>,
    pub(crate) admission_reason: Option<&'static str>,
}

/// Where `claude_switch_locked` left the switch. A required restart runs
/// after the record lock is released. `restore` is the record as it was
/// before the restart's pass wrote the cancellation of a queued switch.
pub(crate) enum Step {
    Done(Box<ClaudeSwitch>),
    Restart {
        last_published_at: Option<String>,
        restore: Option<Box<SessionRecord>>,
    },
}

pub(crate) fn run_account(context: &CliContext, args: AccountArgs) -> i32 {
    match args.command {
        AccountCommand::Show(args) => match show(context, &args.id) {
            Ok(result) => render_single_success(SHOW_COMMAND, args.format, &result, render_text),
            Err(err) => render_error(SHOW_COMMAND, args.format, err),
        },
        AccountCommand::Switch(args) => {
            if load_session_record(context, &args.id)
                .is_ok_and(|record| record.agent == AgentKind::Codex.as_str())
            {
                crate::account_broker::adopt_serve_codex_switch_broker(&context.state_dir);
            }
            let format = args.format;
            let tmux_bin = resolve_tmux_bin(args.tmux_bin.as_deref());
            crate::cli::archive::transition::before(context, &args.id, &tmux_bin, "cli");
            match switch(
                context,
                &args.id,
                &args.account,
                args.expected_incarnation.as_deref(),
                &tmux_bin,
            ) {
                Ok(result) => render_single_success(SWITCH_COMMAND, format, &result, render_text),
                Err(err) => render_error(SWITCH_COMMAND, format, err),
            }
        }
    }
}

/// The current account and any queued next account for `id`.
pub(crate) fn show(context: &CliContext, id: &str) -> Result<SessionAccount, CliError> {
    let record = load_session_record(context, id)?;
    let session_incarnation = launch_id(&record);
    Ok(session_account(&record, session_incarnation))
}

/// Switch `id` to `account`, fenced on `expected_incarnation` or, when omitted,
/// on the current runtime's launch id.
///
/// Claude takes the serve route's exact path. Codex binds live only through
/// the daemon's in-process control connection, so the CLI takes the serve
/// route's durable queue path: the account is bound for the next prompt, which
/// stays fenced until the daemon applies it at the idle boundary. A binding
/// left failed, pending, or malformed (for example by a serve restart) is
/// repaired the same way: the daemon promotes the queued account into the
/// route's immediate switch once the session is idle.
pub(crate) fn switch(
    context: &CliContext,
    id: &str,
    account: &str,
    expected_incarnation: Option<&str>,
    tmux_bin: &Path,
) -> Result<SessionAccount, CliError> {
    crate::lifecycle::attempt(context, id, "account-switch", || {
        switch_unjournaled(context, id, account, expected_incarnation, tmux_bin)
    })
}

pub(crate) fn switch_unjournaled(
    context: &CliContext,
    id: &str,
    account: &str,
    expected_incarnation: Option<&str>,
    tmux_bin: &Path,
) -> Result<SessionAccount, CliError> {
    let record = load_session_record(context, id)?;
    let current = launch_id(&record);
    let expected = expected_incarnation
        .map(str::to_string)
        .or(current)
        .unwrap_or_default();
    if record.agent == AgentKind::Claude.as_str() {
        // Restarting the runtime that hosts this very process would kill the
        // switch between its stop and its resume, so from inside the session
        // the switch only queues.
        let inside_session = std::env::var("AGENT_SESSION_ID").is_ok_and(|id| id == record.id);
        let switch = claude_switch(
            context,
            &record.id,
            account,
            &expected,
            tmux_bin,
            !inside_session,
        )?;
        let mut result = session_account(&record, switch.session_incarnation);
        result.claude_account = switch.view;
        result.auth_recheck = switch.auth_recheck;
        result.admission_reason = switch.admission_reason;
        result.read_nicknames(&record);
        return Ok(result);
    }
    let launch_id = codex_switch_precheck(context, &record, &expected, account)?;
    let view = codex_queue_switch(context, &record.id, &launch_id, account, true)?;
    let mut result = session_account(&record, Some(launch_id));
    result.codex_account = Some(view);
    result.read_nicknames(&record);
    Ok(result)
}

/// Claude has no live credential swap, so a switch is a durable next-account
/// intent applied by a restart plus `--resume` in the new account directory.
/// A running session can switch while idle or in auth quarantine. Otherwise
/// the intent stays queued for the daemon's next idle check. A stopped session
/// applies it on its next explicit resume. Requesting the bound account again
/// is a recheck; one that needs the guarded same-account restart runs it here.
pub(crate) fn claude_switch(
    context: &CliContext,
    id: &str,
    account: &str,
    expected_session_incarnation: &str,
    tmux_bin: &Path,
    may_restart: bool,
) -> Result<ClaudeSwitch, CliError> {
    match claude_switch_locked(
        context,
        id,
        account,
        expected_session_incarnation,
        tmux_bin,
        may_restart,
        false,
    )? {
        Step::Done(switch) => Ok(*switch),
        Step::Restart {
            last_published_at, ..
        } => auth_recheck::restart(
            context,
            id,
            account,
            expected_session_incarnation,
            tmux_bin,
            may_restart,
            last_published_at,
        ),
    }
}

/// `restarting` is the recheck's pass under the auth-recovery operation lock,
/// right before its restart; only that pass writes for a required restart.
fn claude_switch_locked(
    context: &CliContext,
    id: &str,
    account: &str,
    expected_session_incarnation: &str,
    tmux_bin: &Path,
    may_restart: bool,
    restarting: bool,
) -> Result<Step, CliError> {
    let _record_lock = crate::acquire_session_record_lock(context, id)?;
    crate::coordination::handover::participant::unreserved(context, id)?;
    let mut record = load_session_record(context, id)?;
    crate::claude_structured::refuse(&record)?;
    let launch_id = launch_id(&record);
    if launch_id.as_deref() != Some(expected_session_incarnation) {
        return Err(CliError::data(
            "claude-account-session-incarnation-conflict",
            "session was replaced before its Claude account switch was applied",
            Some(json!({ "id": id })),
        ));
    }
    crate::conversation::unfollowed::ensure_followed(context, &record, tmux_bin)?;
    let stored = record.clone();
    crate::claude_account::queue_next(&mut record, account)?;
    let mut auth_recheck = None;
    if !crate::claude_account::has_queued_next(&record) {
        // The bound account was requested again, so nothing is switched. A
        // quarantine left by an authentication failure is settled only after
        // the credential preflight passes; a refusal writes nothing.
        match crate::auth_incident::recheck::evaluate(context, &record, account)? {
            crate::auth_incident::recheck::Outcome::Clear => {}
            crate::auth_incident::recheck::Outcome::Released { last_published_at } => {
                auth_recheck = Some(auth_recheck::AuthRecheck::released(
                    last_published_at,
                    launch_id.clone(),
                ));
            }
            crate::auth_incident::recheck::Outcome::RestartRequired { last_published_at } => {
                auth_recheck::admit(context, &record, tmux_bin, may_restart, &last_published_at)?;
                // Re-selecting the bound account cancelled any queued switch.
                // Persist that just before the restart, so the relaunch keeps
                // the bound account; a restart that is refused restores it.
                let restore = (restarting && record.extra != stored.extra).then(|| stored.into());
                if restore.is_some() {
                    record.updated_at = jiff::Timestamp::now().to_string();
                    write_session_record(context, &record)?;
                }
                return Ok(Step::Restart {
                    last_published_at,
                    restore,
                });
            }
        }
    }
    let checked_at = jiff::Timestamp::now();
    let reason = claude_idle::blocking_reason(context, &record, tmux_bin, may_restart, checked_at);
    let admitted = crate::claude_account::has_queued_next(&record) && reason.is_none();
    if admitted {
        // Prepare the new account before anything is stopped. A refusal
        // returns before the intent is written, so durable state (including
        // any previously queued intent) is left exactly as it was.
        crate::claude_account::preflight_next(&record)?;
    }
    crate::claude_account::set_next_blocking_reason(&mut record, reason)?;
    let now = jiff::Timestamp::now().to_string();
    record.updated_at = now;
    write_session_record(context, &record)?;
    let switch = if admitted {
        claude_idle::restart_locked(context, &mut record, tmux_bin, checked_at)?
    } else {
        ClaudeSwitch {
            session_incarnation: launch_id,
            view: crate::claude_account::view_for_record(&record),
            auth_recheck,
            admission_reason: None,
        }
    };
    Ok(Step::Done(Box::new(switch)))
}

/// Resume a session the switch just verified stopped, under its queued
/// account. The caller holds the session record lock.
///
/// The stopped runtime's coordination incarnation is retired first; otherwise
/// its last heartbeat refuses the resume as a live prior incarnation. Should
/// the resume still fail, the next-account intent and startup projection retain
/// the failure for later Console reads. Incomplete cleanup keeps its original
/// error and never advertises a safely stopped session.
pub(crate) fn resume_after_switch_stop(
    context: &CliContext,
    id: &str,
    tmux_bin: &Path,
) -> Result<(Option<String>, Option<ClaudeAccountView>), CliError> {
    let stopped = load_session_record(context, id)?;
    let next_account = crate::claude_account::queued_next_account(&stopped);
    let resumed = crate::coordination::retire_after_verified_stop(context, &stopped, tmux_bin)
        .and_then(|()| {
            crate::resume_session::resume_runtime(
                context,
                stopped.clone(),
                tmux_bin,
                crate::provider_continuity::Kind::Resume,
                |replacement, _, _| {
                    let verification =
                        claude_resume::verify(context, &stopped, &replacement, tmux_bin);
                    (replacement, verification)
                },
            )
        });
    let mut record = load_session_record(context, id)?;
    let (cause, safely_stopped) = match resumed {
        Ok((replacement, verification)) => {
            crate::ensure_same_session_identity(&replacement, &record)?;
            match verification {
                Ok(()) => {
                    crate::reconcile_owned_startup_projection(context, &mut record, "running");
                    return Ok((
                        launch_id(&record),
                        crate::claude_account::view_for_record(&record),
                    ));
                }
                Err(failure) => (failure.cause, failure.stopped),
            }
        }
        Err(cause) => {
            let safely_stopped = cause.code() != "resume-launch-rollback-failed"
                && crate::session_status(context, tmux_bin, &record) == "stopped"
                && match crate::persisted_tmux_runtime_identity(&record) {
                    Ok(Some(identity)) => crate::verify_stopped_tmux_runtime(
                        tmux_bin,
                        &record.tmux_session,
                        &identity,
                        std::time::Duration::ZERO,
                    )
                    .is_ok(),
                    Ok(None) => crate::runtime_is_proven_never_launched(&record),
                    Err(_) => false,
                };
            (cause, safely_stopped)
        }
    };
    let mut persist_failure = || -> Result<(), CliError> {
        let record = &mut record;
        crate::claude_account::mark_next_resume_failed(record, &stopped, cause.code())?;
        let now = jiff::Timestamp::now().to_string();
        let started_at = record
            .runtime
            .as_ref()
            .map(|runtime| runtime.started_at.as_str())
            .unwrap_or(&now);
        let mut failure = crate::failed_projection(
            started_at,
            if safely_stopped {
                "claude-account-switch-resume-failed"
            } else {
                "claude-account-switch-cleanup-incomplete"
            },
            "runtime",
            Some(&now),
        );
        if !safely_stopped {
            crate::store_startup_cleanup(
                &mut failure,
                crate::failed_launch_cleanup_from_error(&cause),
            );
        }
        crate::store_startup_projection(record, &failure);
        record.updated_at = now;
        write_session_record(context, record)?;
        if safely_stopped {
            crate::lifecycle::observe_stopped(context, record);
            if launch_id(record) != launch_id(&stopped) {
                crate::coordination::revoke(context, record)?;
            }
        }
        Ok(())
    };
    if let Err(error) = persist_failure() {
        return Err(CliError::runtime(
            "claude-account-switch-failure-persist-failed",
            "the account switch could not resume or persist its failure; inspect the session before retrying",
            Some(json!({ "id": id, "cause": cause.code(), "persistence_cause": error.code() })),
        ));
    }
    if !safely_stopped {
        return Err(cause);
    }
    let recovery = format!("{} resume {id}", crate::command_identity::executable());
    Err(CliError::data(
        "claude-account-switch-resume-failed",
        "the account switch stopped the session but could not resume it; \
             the next account is marked failed and can be retried by resuming",
        Some(json!({
            "id": id,
            "session_state": "stopped",
            "next_account": next_account,
            "cause": cause.code(),
            "recovery": recovery,
        })),
    )
    .with_hint(format!(
        "run `{recovery}` (or POST /sessions/{id}/resume) to resume under the queued account"
    )))
}

/// Checks every Codex switch passes before any binding or queued intent is
/// written: support, the exact runtime incarnation, a followed conversation,
/// and a broker-listed account. Returns the runtime launch id.
pub(crate) fn codex_switch_precheck(
    context: &CliContext,
    record: &SessionRecord,
    expected_session_incarnation: &str,
    account: &str,
) -> Result<String, CliError> {
    let unsupported = || {
        CliError::data(
            "codex-account-unsupported",
            "this session does not support Codex account switching",
            None,
        )
    };
    if !crate::codex_account::view_for_record(record).supported {
        return Err(unsupported());
    }
    let launch_id = launch_id(record).ok_or_else(unsupported)?;
    if launch_id != expected_session_incarnation {
        return Err(CliError::data(
            "codex-account-session-incarnation-conflict",
            "session was replaced before its Codex account switch was applied",
            None,
        ));
    }
    crate::conversation::unfollowed::ensure_followed(
        context,
        record,
        &crate::resolve_tmux_bin(None),
    )?;
    // Like Claude, refuse an account the broker does not list before any
    // binding or queued intent is written. Re-selecting the account bound to
    // this runtime stays allowed so it can still cancel a queued switch; a
    // repair of a failed, pending, or malformed binding is not exempt.
    let reselects_bound = matches!(
        crate::codex_account::binding_snapshot(record),
        crate::codex_account::BindingSnapshot::Bound { account: bound, .. } if bound == account
    );
    if !reselects_bound {
        crate::codex_account::ensure_listed(account)?;
    }
    Ok(launch_id)
}

/// Durably queue `account` for the next prompt; the daemon applies it at the
/// idle boundary and any applied binding is left unchanged until then.
pub(crate) fn codex_queue_switch(
    context: &CliContext,
    id: &str,
    launch_id: &str,
    account: &str,
    supports_unbound_account_queue: bool,
) -> Result<CodexAccountView, CliError> {
    if supports_unbound_account_queue {
        crate::codex_account::queue_next_account_with_unbound(context, id, launch_id, account)
    } else {
        crate::codex_account::queue_next_account(context, id, launch_id, account)
    }
}

fn launch_id(record: &SessionRecord) -> Option<String> {
    record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.clone())
}

fn session_account(record: &SessionRecord, session_incarnation: Option<String>) -> SessionAccount {
    let mut result = SessionAccount {
        id: record.id.clone(),
        agent: record.agent.clone(),
        session_incarnation,
        codex_account: (record.agent == AgentKind::Codex.as_str())
            .then(|| crate::codex_account::view_for_record(record)),
        claude_account: crate::claude_account::view_for_record(record),
        auth_recheck: None,
        admission_reason: None,
        nicknames: Default::default(),
    };
    result.read_nicknames(record);
    result
}

fn render_text(result: &SessionAccount) -> String {
    let mut text = format!("session {} ({})\n", result.id, result.agent);
    if let Some(incarnation) = &result.session_incarnation {
        text.push_str(&format!("incarnation: {incarnation}\n"));
    }
    if let Some(reason) = result.admission_reason {
        text.push_str(&format!("switch admitted: {reason}\n"));
    }
    let view = result
        .codex_account
        .as_ref()
        .and_then(|view| serde_json::to_value(view).ok())
        .or_else(|| {
            result
                .claude_account
                .as_ref()
                .and_then(|view| serde_json::to_value(view).ok())
        });
    let Some(view) = view else {
        text.push_str("account: unsupported\n");
        return text;
    };
    let field =
        |value: &Value, key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
    let state = field(&view, "state").unwrap_or_default();
    match field(&view, "selected_account") {
        Some(account) => text.push_str(&format!("account: {account} ({state})\n")),
        None => text.push_str(&format!("account: none ({state})\n")),
    }
    if let Some(next) = view.get("next") {
        let account = field(next, "account").unwrap_or_else(|| "unknown".to_string());
        let state = field(next, "state").unwrap_or_default();
        text.push_str(&format!("next: {account} ({state})\n"));
        if let Some(reason) = field(next, "blocking_reason") {
            text.push_str(&format!("next blocked: {reason}\n"));
        }
        if let Some(reason) = field(next, "failure_reason") {
            text.push_str(&format!("resume failure: {reason}\n"));
        }
    }
    text
}
