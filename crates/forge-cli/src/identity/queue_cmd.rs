//! `identity queue list|show|run`: observe and replay queued writes.
//!
//! A job is sent at most once. Replay claims it by linking it from `pending` into
//! `running`, which only one process can do; a job left in `running` by a crash is
//! reported as `unknown` and is never sent again automatically. Replay re-authorizes
//! from scratch as the principal the job was queued under, and a session bound to
//! another principal skips it.
use crate::backend::{BackendCall, BackendProgram, BackendRunner};
use crate::cli::{BINARY, IdentityQueueArgs, IdentityQueueCommand};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::provider::Provider;
use crate::rate_limit::{RATE_LIMITED_KIND, default_runner, throttle_reset};
use crate::write_queue::{self, Done, Job, store::Store};
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use nils_common::forge_identity::{self as identity, Operation, WriteJobEvent};
use serde::Serialize;

/// Replays of one job before it is given up on.
const MAX_ATTEMPTS: u32 = 3;

fn schema() -> String {
    schema_version_for(BINARY, "identity.queue", 1)
}

fn invalid(kind: &'static str, message: impl Into<String>) -> ForgeError {
    ForgeError::validation(schema(), kind, message, None)
}

fn store() -> Result<Store, ForgeError> {
    Store::open().map_err(|e| invalid("write_queue_unavailable", e.to_string()))
}

fn now() -> i64 {
    jiff::Timestamp::now().as_second()
}

#[derive(Serialize)]
struct View {
    id: String,
    /// `pending`, `unknown` (claimed, outcome not recorded), `succeeded` or `failed`.
    state: &'static str,
    principal: String,
    target: String,
    command: Option<String>,
    not_before: i64,
    attempts: u32,
    payload_files: usize,
    error_kind: Option<String>,
}

fn view(job: &Job, state: &'static str, error_kind: Option<String>) -> View {
    let key = match job.target() {
        Ok(target) => target.key(),
        Err(_) => job.host.clone(),
    };
    View {
        id: job.id.clone(),
        state,
        principal: job.principal.clone(),
        target: key,
        command: job.command.clone(),
        not_before: job.not_before,
        attempts: job.attempts,
        payload_files: job.payloads.len(),
        error_kind,
    }
}

fn find(store: &Store, id: &str) -> Result<View, ForgeError> {
    if !write_queue::valid_id(id) {
        return Err(invalid("write_queue_job_unknown", "not a queued job id"));
    }
    // A claimed job that is still linked in `pending` is reported by its claim.
    if let Ok(job) = store.read_running(id) {
        return Ok(view(&job, "unknown", None));
    }
    if let Ok(job) = store.read_pending::<Job>(id) {
        return Ok(view(&job, "pending", None));
    }
    if let Ok(done) = store.read_done(id) {
        let state = if done.outcome == "succeeded" {
            "succeeded"
        } else {
            "failed"
        };
        return Ok(view(&done.job, state, done.error_kind));
    }
    Err(invalid("write_queue_job_unknown", "no such queued job"))
}

fn all(store: &Store) -> Vec<View> {
    ["pending", "running", "done"]
        .iter()
        .flat_map(|state| store.ids(state))
        .filter_map(|id| find(store, &id).ok())
        .collect()
}

fn print_views(views: &[View]) {
    println!("id\tstate\tprincipal\ttarget\tnot_before\tattempts");
    for v in views {
        println!(
            "{}\t{}\t{}\t{}\t{}\t{}",
            v.id, v.state, v.principal, v.target, v.not_before, v.attempts
        );
    }
}

#[derive(Serialize)]
struct Jobs {
    jobs: Vec<View>,
}

#[derive(Serialize)]
struct Ran {
    results: Vec<Replay>,
}

#[derive(Serialize)]
struct Replay {
    id: String,
    /// `not_due`, `claimed_elsewhere`, `succeeded`, `failed`, `rate_limited_again` or
    /// `skipped`.
    result: &'static str,
    error_kind: Option<String>,
}

pub(super) fn run(args: IdentityQueueArgs, format: OutputFormat) -> Result<i32, ForgeError> {
    let store = store()?;
    match args.command {
        IdentityQueueCommand::List => Ok(emit_success(
            schema(),
            Jobs { jobs: all(&store) },
            format,
            |j| print_views(&j.jobs),
        )),
        IdentityQueueCommand::Show { id } => {
            let job = find(&store, &id)?;
            Ok(emit_success(
                schema(),
                Jobs { jobs: vec![job] },
                format,
                |j| print_views(&j.jobs),
            ))
        }
        IdentityQueueCommand::Run { id } => {
            let explicit = id.is_some();
            let ids = match id {
                Some(id) if write_queue::valid_id(&id) => vec![id],
                Some(_) => return Err(invalid("write_queue_job_unknown", "not a queued job id")),
                None => store.ids("pending"),
            };
            let results = ids
                .iter()
                .map(|id| replay_one(&store, id, explicit))
                .collect::<Result<Vec<_>, _>>()?;
            Ok(emit_success(schema(), Ran { results }, format, |r| {
                for item in &r.results {
                    println!("{}\t{}", item.id, item.result);
                }
            }))
        }
    }
}

enum Outcome {
    Succeeded,
    Failed(String),
    Limited,
    /// Refused before anything was sent; the job stays pending.
    Skipped(String),
}

/// Refusals that are raised before any request is made and clear by themselves (a
/// credential, session or probe that is not available yet): the job was not sent and may
/// be tried again, so it is skipped. Everything else is final, in particular a refusal
/// raised after the request ran, such as `identity_audit_failed_after_execution`, and
/// permanent policy refusals; those fail the job so it is never sent twice or kept
/// pending forever. Backend I/O and authentication errors can follow a started write.
fn not_sent(kind: &str) -> bool {
    matches!(
        kind,
        "identity_credential_missing"
            | "identity_session_binding_missing"
            | "identity_session_binding_unavailable"
            | "identity_session_principal_mismatch"
            | "identity_actor_unavailable"
            | "identity_probe_timeout"
            | "identity_probe_output_limit"
            | "identity_probe_unavailable"
            | "identity_audit_unavailable"
            | "identity_audit_lock_timeout"
            | "identity_config_unavailable"
            | "github_rate_limited"
    )
}

fn send(job: &Job) -> (Outcome, Option<i64>) {
    let Ok(target) = job.target() else {
        return (Outcome::Failed("write_queue_job_invalid".into()), None);
    };
    let call = BackendCall::new(BackendProgram::Gh, job.argv.iter().map(String::as_str))
        .with_host(Provider::GitHub, job.host.as_str());
    let _scope = super::enter_scope(Some((target, Operation::ApiWrite)));
    let _replaying = write_queue::enter_replay();
    let runner = default_runner();
    match runner.run_raw(&call) {
        Ok(output) if output.status_success => (Outcome::Succeeded, None),
        Ok(_) => (Outcome::Failed("backend_error".into()), None),
        Err(error) if error.kind() == RATE_LIMITED_KIND => {
            (Outcome::Limited, throttle_reset(&runner, &call))
        }
        Err(error) if not_sent(error.kind()) => (Outcome::Skipped(error.kind().to_string()), None),
        Err(error) => (Outcome::Failed(error.kind().to_string()), None),
    }
}

fn replay_one(store: &Store, id: &str, explicit: bool) -> Result<Replay, ForgeError> {
    let item = |result: &'static str, error_kind: Option<String>| Replay {
        id: id.to_string(),
        result,
        error_kind,
    };
    let unavailable = |e: std::io::Error| invalid("write_queue_unavailable", e.to_string());
    let unclaimed = || {
        if explicit {
            // The winning runner may already have finished. Use the same lookup as show.
            let job = find(store, id)?;
            if matches!(job.state, "succeeded" | "failed") {
                return Ok(item(job.state, job.error_kind));
            }
        }
        Ok(item("claimed_elsewhere", None))
    };
    let Ok(pending) = store.read_pending::<Job>(id) else {
        return unclaimed();
    };
    if now() < pending.not_before {
        return Ok(item("not_due", None));
    }
    let claimed = store.claim(id).map_err(unavailable)?;
    let Some(mut job) = claimed else {
        return unclaimed();
    };
    // The claimed copy is the one that counts: it may have changed since the snapshot.
    if now() < job.not_before {
        store.requeue(&job).map_err(unavailable)?;
        return Ok(item("not_due", None));
    }
    let target = job.target().ok();
    let policy = identity::with_principal(&job.principal, identity::load)
        .ok()
        .flatten();
    let audit = |outcome: &'static str, reason: &str, result: Option<&str>, not_before| {
        let (Some(policy), Some(target)) = (&policy, &target) else {
            return false;
        };
        policy
            .audit_write_job(&WriteJobEvent {
                outcome,
                principal: &job.principal,
                target,
                job_id: &job.id,
                reason,
                not_before,
                result,
            })
            .is_ok()
    };
    let finish = |job: &Job, outcome: &str, kind: Option<String>| {
        store.finish(&Done {
            job: job.clone(),
            outcome: outcome.to_string(),
            error_kind: kind,
            finished_at: now(),
        })
    };
    let skip = |job: &Job, reason: &str| -> Result<Replay, ForgeError> {
        store.requeue(job).map_err(unavailable)?;
        audit("write_replay_skipped", reason, None, None);
        Ok(item("skipped", Some(reason.to_string())))
    };
    if policy.is_none() {
        return skip(&job, "write_queue_policy_unavailable");
    }
    if let Err(kind) = job.verify(store) {
        finish(&job, "failed", Some(kind.to_string())).map_err(unavailable)?;
        audit("write_replayed", kind, Some("failed"), None);
        return Ok(item("failed", Some(kind.to_string())));
    }
    // The decision to send is on record before the request is made.
    if !audit("write_replayed", RATE_LIMITED_KIND, Some("sending"), None) {
        return skip(&job, "identity_audit_unavailable");
    }
    let (outcome, reset) = identity::with_principal(&job.principal, || send(&job));
    match outcome {
        Outcome::Succeeded | Outcome::Failed(_) => {
            let (name, kind) = match outcome {
                Outcome::Failed(kind) => ("failed", Some(kind)),
                _ => ("succeeded", None),
            };
            finish(&job, name, kind.clone()).map_err(unavailable)?;
            audit("write_replayed", RATE_LIMITED_KIND, Some(name), None);
            Ok(item(name, kind))
        }
        Outcome::Limited if job.attempts + 1 >= MAX_ATTEMPTS => {
            finish(&job, "failed", Some(RATE_LIMITED_KIND.into())).map_err(unavailable)?;
            audit("write_replayed", RATE_LIMITED_KIND, Some("failed"), None);
            Ok(item("failed", Some(RATE_LIMITED_KIND.into())))
        }
        Outcome::Limited => {
            job.attempts += 1;
            job.not_before = reset.unwrap_or_else(|| now() + 60).max(now());
            store.requeue(&job).map_err(unavailable)?;
            audit(
                "write_replayed",
                RATE_LIMITED_KIND,
                Some("rate_limited_again"),
                Some(job.not_before),
            );
            Ok(item("rate_limited_again", None))
        }
        Outcome::Skipped(reason) => skip(&job, &reason),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn replay_rejects_ambiguous_backend_errors_as_proof_of_non_execution() {
        for kind in ["backend_missing", "backend_unauthenticated"] {
            assert!(!super::not_sent(kind), "{kind} can follow a started write");
        }
    }
}
