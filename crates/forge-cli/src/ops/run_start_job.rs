//! One non-replayed start of a manual GitLab job, fenced by its pipeline's commit.
use super::github_write::invalid;
use super::gitlab_api::{self, encode_project_path, encode_query_value};
use crate::backend::{BackendCall, BackendRunner, DryRunPayload, redact_and_tail};
use crate::cli::{BINARY, GlobalFlags, RunStartJobArgs};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::provider::{Provider, ProviderContext, detect, git_remote_url};
use crate::rate_limit::RATE_LIMITED_KIND;
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;

const OP: &str = "run.start-job";
const READ_TIMEOUT: Duration = Duration::from_secs(15);
const START_TIMEOUT: Duration = Duration::from_secs(30);
const PAGE_SIZE: usize = 100;

#[derive(Deserialize)]
struct Pipeline {
    id: u64,
    sha: String,
    #[serde(rename = "ref")]
    git_ref: String,
}
#[derive(Deserialize)]
struct Job {
    id: u64,
    name: String,
    status: String,
    web_url: String,
    created_at: String,
    pipeline: JobPipeline,
}
#[derive(Deserialize)]
struct JobPipeline {
    id: u64,
    sha: String,
}
#[derive(Deserialize)]
struct Deployment {
    id: u64,
    environment: Option<Named>,
    // GitLab nulls the job of a deployment once the job is deleted.
    deployable: Option<Identified>,
}
#[derive(Deserialize)]
struct Named {
    name: String,
}
#[derive(Deserialize)]
struct Identified {
    id: u64,
}
/// The part of the start response the receipt needs.
#[derive(Deserialize)]
struct StartedJob {
    id: u64,
    status: String,
    web_url: String,
}

#[derive(Serialize)]
struct Target {
    provider: &'static str,
    host: String,
    project: String,
    pipeline_id: u64,
    #[serde(rename = "ref")]
    git_ref: String,
    head_sha: String,
    job_id: u64,
    job_name: String,
    environment: Option<String>,
    /// `named`, `none` (GitLab has no deployment for the job) or `unavailable`.
    environment_status: &'static str,
    #[serde(skip)]
    deployment_id: Option<u64>,
}
#[derive(Serialize)]
struct DryRun {
    #[serde(flatten)]
    target: Target,
    status: String,
    url: String,
    plan: Vec<String>,
}
#[derive(Serialize)]
struct Receipt {
    #[serde(flatten)]
    target: Target,
    prior_status: String,
    /// `started` when GitLab confirmed the start; `observed` when its answer was lost
    /// and the job was afterwards seen in another state than `manual`.
    outcome: &'static str,
    started_job_id: Option<u64>,
    status: String,
    url: String,
    start_error: Option<String>,
    receipt_error: Option<String>,
}

/// What the single start request told us.
enum Answer {
    Started(StartedJob),
    Refused { status: u16, message: String },
    Unknown(String),
}

pub fn run(
    global: &GlobalFlags,
    args: RunStartJobArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let ctx = target_context(global)?;
    validate(&args, global.dry_run)?;
    let runner = crate::rate_limit::default_runner();
    let project = ctx.repo.clone().unwrap_or_default();
    let api = Api {
        runner: &runner,
        host: &ctx.host,
        root: format!("projects/{}", encode_project_path(&project)),
    };
    let pipeline: Pipeline = api.get(&format!("pipelines/{}", args.pipeline_id))?;
    fence_pipeline(&pipeline, &args)?;
    let job = select(api.jobs(pipeline.id)?, &args)?;
    fence_job(&job, &job, &pipeline)?;
    let (environment, environment_status, deployment_id) = api.environment(&job);
    let target = Target {
        provider: "gitlab",
        host: ctx.host.clone(),
        project,
        pipeline_id: pipeline.id,
        git_ref: pipeline.git_ref.clone(),
        head_sha: pipeline.sha.clone(),
        job_id: job.id,
        job_name: job.name.clone(),
        environment,
        environment_status,
        deployment_id,
    };
    let start = api.start_call(job.id);
    let schema = schema_version_for(BINARY, OP, 1);
    if global.dry_run {
        let payload = DryRun {
            target,
            status: job.status,
            url: job.web_url,
            plan: DryRunPayload::new(ctx.provider, &start).plan,
        };
        return Ok(emit_success(schema, payload, format, |p| {
            print_target(&p.target);
            println!("status: {}", p.status);
            println!("{}", p.url);
            println!("would run: {}", p.plan.join(" "));
        }));
    }
    // GitLab retries a finished job through the same request, so a job that someone
    // else started since the lookup must be refused here. The read is not atomic with
    // the write; see the spec for the race note.
    let latest = api.job(job.id)?;
    fence_job(&latest, &job, &pipeline)?;
    let receipt = start_once(&api, &start, target, latest)?;
    Ok(emit_success(schema, receipt, format, |p| {
        print_target(&p.target);
        println!("{}: {}", p.outcome, p.status);
        println!("{}", p.url);
    }))
}

fn target_context(global: &GlobalFlags) -> Result<ProviderContext, ForgeError> {
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        global.repo.as_deref(),
        git_remote_url,
    )?;
    if ctx.provider != Provider::GitLab {
        return Err(ForgeError::provider_unsupported(
            schema_version_for(BINARY, OP, 1),
            "this operation supports GitLab only",
            None,
        ));
    }
    if ctx.repo.is_none() {
        return Err(invalid(
            OP,
            "repository_required",
            "a resolved project is required (supply --repo)",
        ));
    }
    Ok(ctx)
}

fn validate(args: &RunStartJobArgs, dry_run: bool) -> Result<(), ForgeError> {
    if args.pipeline_id == 0 || args.job == Some(0) {
        return Err(invalid(
            OP,
            "start_job_arguments_invalid",
            "pipeline and job ids must be positive integers",
        ));
    }
    match args.expected_head.as_deref() {
        None if dry_run => Ok(()),
        None => Err(invalid(
            OP,
            "expected_head_required",
            "starting a job requires --expected-head; use --dry-run to see the pipeline commit",
        )),
        Some(sha) if matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Ok(())
        }
        Some(_) => Err(invalid(
            OP,
            "expected_head_invalid",
            "expected head must be a full hexadecimal commit SHA",
        )),
    }
}

fn refused(kind: &'static str, message: &str, details: Value) -> ForgeError {
    ForgeError::validation_with_details(schema_version_for(BINARY, OP, 1), kind, message, details)
}

fn fence_pipeline(pipeline: &Pipeline, args: &RunStartJobArgs) -> Result<(), ForgeError> {
    if pipeline.id != args.pipeline_id {
        return Err(response_invalid());
    }
    match &args.expected_head {
        Some(expected) if !pipeline.sha.eq_ignore_ascii_case(expected) => Err(refused(
            "pipeline_head_mismatch",
            "the pipeline is for another commit than the expected one",
            json!({"expected_head": expected, "pipeline_head": pipeline.sha}),
        )),
        _ => Ok(()),
    }
}

/// Refuse `job` unless it is still the `selected` manual job of the fenced pipeline.
fn fence_job(job: &Job, selected: &Job, pipeline: &Pipeline) -> Result<(), ForgeError> {
    if job.name != selected.name
        || job.pipeline.id != pipeline.id
        || !job.pipeline.sha.eq_ignore_ascii_case(&pipeline.sha)
    {
        return Err(response_invalid());
    }
    if job.status != "manual" {
        return Err(refused(
            "job_not_manual",
            "only a job in the manual state can be started",
            json!({"job_id": job.id, "status": job.status, "url": job.web_url}),
        ));
    }
    Ok(())
}

fn select(jobs: Vec<Job>, args: &RunStartJobArgs) -> Result<Job, ForgeError> {
    let mut matches: Vec<Job> = Vec::new();
    for job in jobs {
        let wanted = match (&args.job_name, args.job) {
            (Some(name), _) => job.name == *name,
            (None, id) => Some(job.id) == id,
        };
        // A page boundary that moved during the lookup can repeat a job.
        if wanted && matches.iter().all(|seen| seen.id != job.id) {
            matches.push(job);
        }
    }
    if matches.len() > 1 {
        return Err(refused(
            "job_ambiguous",
            "several jobs in the pipeline have this name; select one with --job",
            json!({"job_ids": matches.iter().map(|job| job.id).collect::<Vec<_>>()}),
        ));
    }
    matches.pop().ok_or_else(|| {
        invalid(
            OP,
            "job_not_found",
            "no job in the pipeline has this exact name or id",
        )
    })
}

fn response_invalid() -> ForgeError {
    invalid(
        OP,
        "start_job_response_invalid",
        "provider returned an invalid pipeline or job response",
    )
}

struct Api<'a, R> {
    runner: &'a R,
    host: &'a str,
    root: String,
}

impl<R: BackendRunner> Api<'_, R> {
    fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, ForgeError> {
        let call = gitlab_api::api_call(self.host, format!("{}/{path}", self.root));
        let output = self.runner.run_with_timeout(&call, Some(READ_TIMEOUT))?;
        serde_json::from_str(&output.stdout).map_err(|_| response_invalid())
    }

    fn job(&self, id: u64) -> Result<Job, ForgeError> {
        let job: Job = self.get(&format!("jobs/{id}"))?;
        if job.id == id {
            Ok(job)
        } else {
            Err(response_invalid())
        }
    }

    /// Read the pages of `path` until `visit` is satisfied or a page is not full.
    fn pages<T: DeserializeOwned>(
        &self,
        path: &str,
        mut visit: impl FnMut(Vec<T>) -> bool,
    ) -> Result<(), ForgeError> {
        for page in 1.. {
            let items: Vec<T> = self.get(&format!("{path}per_page={PAGE_SIZE}&page={page}"))?;
            let last = items.len() < PAGE_SIZE;
            if visit(items) || last {
                break;
            }
        }
        Ok(())
    }

    fn jobs(&self, pipeline: u64) -> Result<Vec<Job>, ForgeError> {
        let mut jobs = Vec::new();
        self.pages(&format!("pipelines/{pipeline}/jobs?"), |page| {
            jobs.extend(page);
            false
        })?;
        Ok(jobs)
    }

    /// The environment `job` deploys to, how well it is known, and its deployment.
    ///
    /// The jobs API has no environment. GitLab records a deployment for every job that
    /// deploys to one before the job can be started, so it is read from there. Newest
    /// first keeps an update made during the listing from hiding a deployment.
    fn environment(&self, job: &Job) -> (Option<String>, &'static str, Option<u64>) {
        let mut found = None;
        let path = format!(
            "deployments?order_by=updated_at&sort=desc&updated_after={}&",
            encode_query_value(&job.created_at)
        );
        let read = self.pages(&path, |page: Vec<Deployment>| {
            found = page
                .into_iter()
                .find(|d| d.deployable.as_ref().is_some_and(|j| j.id == job.id));
            found.is_some()
        });
        match (read, found) {
            (Ok(()), None) => (None, "none", None),
            (Ok(()), Some(deployment)) => match deployment.environment {
                Some(environment) => (Some(environment.name), "named", Some(deployment.id)),
                None => (None, "unavailable", Some(deployment.id)),
            },
            (Err(_), _) => (None, "unavailable", None),
        }
    }

    fn approval_pending(&self, deployment: Option<u64>) -> bool {
        deployment
            .and_then(|id| self.get::<Value>(&format!("deployments/{id}")).ok())
            .and_then(|deployment| deployment["pending_approval_count"].as_u64())
            .is_some_and(|count| count > 0)
    }

    fn start_call(&self, job: u64) -> BackendCall {
        let path = format!("{}/jobs/{job}/play", self.root);
        let mut call = gitlab_api::api_call_with_method_fields(self.host, "POST", path, &[]);
        call.argv.push("--include".into());
        call
    }
}

/// Send the start request once and settle its result by reading only.
///
/// `glab api` does not retry, and the shared runner neither gates, retries nor queues a
/// `glab` call, so this is the only start request whatever the answer is.
fn start_once(
    api: &Api<'_, impl BackendRunner>,
    call: &BackendCall,
    target: Target,
    before: Job,
) -> Result<Receipt, ForgeError> {
    let answer = classify(api.runner.run_raw_with_timeout(call, Some(START_TIMEOUT)));
    let receipt = |target, outcome, id, status, url| Receipt {
        prior_status: before.status.clone(),
        outcome,
        started_job_id: id,
        status,
        url,
        start_error: None,
        receipt_error: None,
        target,
    };
    match answer {
        Answer::Refused { status, message } => {
            let approval = status == 400 && api.approval_pending(target.deployment_id);
            Err(refusal(status, &message, approval, &target, &before))
        }
        Answer::Started(started) => {
            let read = api.job(started.id);
            let mut receipt = receipt(
                target,
                "started",
                Some(started.id),
                started.status,
                started.web_url,
            );
            match read {
                Ok(job) => {
                    receipt.status = job.status;
                    receipt.url = job.web_url;
                }
                Err(error) => receipt.receipt_error = Some(error.kind().to_owned()),
            }
            Ok(receipt)
        }
        Answer::Unknown(reason) => {
            let observed = api.job(before.id).ok().map(|job| job.status);
            match observed {
                Some(status) if status != "manual" => {
                    let mut receipt =
                        receipt(target, "observed", None, status, before.web_url.clone());
                    receipt.start_error = Some(reason);
                    Ok(receipt)
                }
                observed => Err(ForgeError::unavailable_with_details(
                    schema_version_for(BINARY, OP, 1),
                    "job_start_unknown",
                    "the start request was sent once and its result is unknown; inspect the job before any new start",
                    json!({
                        "job_id": before.id,
                        "url": before.web_url,
                        "observed_status": observed,
                        "start_error": reason,
                        "retryable": false,
                        "next_action": "inspect_job",
                    }),
                )),
            }
        }
    }
}

/// Only a client error proves that GitLab did not start the job. A timeout, a lost
/// connection, a server error or an unreadable answer can all follow a started job.
fn classify(result: Result<crate::backend::BackendOutput, ForgeError>) -> Answer {
    let (http, body, stderr, success, kind) = match &result {
        Ok(output) => {
            let (status, body) = split_response(&output.stdout);
            let kind = if output.status_success {
                "start_job_response_invalid"
            } else {
                "backend_error"
            };
            (
                status,
                body,
                output.stderr.as_str(),
                output.status_success,
                kind,
            )
        }
        Err(error) => (
            None,
            "",
            error.detail().unwrap_or_default(),
            false,
            error.kind(),
        ),
    };
    match http.or_else(|| stderr_status(stderr)) {
        // 408 is a timeout, which says nothing about the job.
        Some(status) if (400..500).contains(&status) && status != 408 => Answer::Refused {
            status,
            message: serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|body| body["message"].as_str().map(redact_and_tail))
                .unwrap_or_else(|| stderr.trim().to_owned()),
        },
        Some(200..300) if success => match serde_json::from_str(body) {
            Ok(job) => Answer::Started(job),
            Err(_) => Answer::Unknown(kind.to_owned()),
        },
        Some(status) if status >= 500 => Answer::Unknown(format!("http_{status}")),
        _ => Answer::Unknown(kind.to_owned()),
    }
}

/// Split the `--include` output of `glab api` into the HTTP status and the body.
fn split_response(raw: &str) -> (Option<u16>, &str) {
    let Some((head, body)) = raw
        .split_once("\r\n\r\n")
        .or_else(|| raw.split_once("\n\n"))
        .filter(|(head, _)| head.starts_with("HTTP/"))
    else {
        return (None, raw);
    };
    let status = head.split_whitespace().nth(1).and_then(|s| s.parse().ok());
    (status, body)
}

/// The status `glab api` appends to its error, as in `403 Forbidden (HTTP 403)`.
fn stderr_status(stderr: &str) -> Option<u16> {
    let (_, tail) = stderr.rsplit_once("(HTTP ")?;
    tail.split_once(')')?.0.parse().ok()
}

fn refusal(
    status: u16,
    provider_message: &str,
    approval_pending: bool,
    target: &Target,
    job: &Job,
) -> ForgeError {
    let details = json!({
        "http_status": status,
        "provider_message": provider_message,
        "job_id": job.id,
        "url": job.web_url,
        "environment": target.environment,
        "environment_status": target.environment_status,
    });
    let schema = schema_version_for(BINARY, OP, 1);
    match status {
        401 => ForgeError::unavailable_with_details(
            schema,
            "backend_unauthenticated",
            "GitLab did not accept the credential; the job was not started",
            details,
        ),
        429 => ForgeError::unavailable_with_details(
            schema,
            RATE_LIMITED_KIND,
            "GitLab rate limited the start request; the job was not started",
            details,
        ),
        // GitLab answers all of these with the same bare 403.
        403 => refused(
            "job_start_forbidden",
            "GitLab forbids this account to start the job: its environment or ref is protected, its deployment is outdated, or the account lacks the permission",
            details,
        ),
        _ if approval_pending => refused(
            "deployment_approval_required",
            "the deployment still needs an approval; the job was not started",
            details,
        ),
        _ => refused(
            "job_start_refused",
            "GitLab refused to start the job",
            details,
        ),
    }
}

fn print_target(target: &Target) {
    println!("host: {}", target.host);
    println!("project: {}", target.project);
    println!("pipeline: {}", target.pipeline_id);
    println!("ref: {}", target.git_ref);
    println!("commit: {}", target.head_sha);
    println!("job: {} ({})", target.job_name, target.job_id);
    println!(
        "environment: {}",
        target
            .environment
            .as_deref()
            .unwrap_or(target.environment_status)
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::{BackendOutput, BackendSuccess};
    use pretty_assertions::assert_eq;
    use std::cell::Cell;

    /// The start request times out; the job is then read back in `status`.
    struct TimedOut {
        starts: Cell<usize>,
        status: &'static str,
    }
    impl BackendRunner for TimedOut {
        fn run(&self, _call: &BackendCall) -> Result<BackendSuccess, ForgeError> {
            Ok(BackendSuccess {
                stdout: job_json(self.status).to_string(),
                stderr: String::new(),
            })
        }
        fn run_raw(&self, _call: &BackendCall) -> Result<BackendOutput, ForgeError> {
            self.starts.set(self.starts.get() + 1);
            Err(ForgeError::unavailable(
                "v1",
                "backend_timeout",
                "late",
                None,
            ))
        }
    }
    fn job_json(status: &str) -> Value {
        json!({"id": 7, "name": "deploy", "status": status, "web_url": "https://gitlab.example.com/j/7",
            "created_at": "2026-01-02T03:04:05Z", "pipeline": {"id": 42, "sha": "a"}})
    }

    #[test]
    fn a_timed_out_start_is_sent_once_and_settled_by_reading() {
        for (status, expected) in [
            ("pending", Ok("observed")),
            ("manual", Err("job_start_unknown")),
        ] {
            let runner = TimedOut {
                starts: Cell::new(0),
                status,
            };
            let api = Api {
                runner: &runner,
                host: "gitlab.example.com",
                root: "projects/1".to_owned(),
            };
            let target = Target {
                provider: "gitlab",
                host: "gitlab.example.com".to_owned(),
                project: "example/widget".to_owned(),
                pipeline_id: 42,
                git_ref: "main".to_owned(),
                head_sha: "a".to_owned(),
                job_id: 7,
                job_name: "deploy".to_owned(),
                environment: None,
                environment_status: "none",
                deployment_id: None,
            };
            let before = serde_json::from_value(job_json("manual")).unwrap();
            let result = start_once(&api, &api.start_call(7), target, before);
            assert_eq!(
                result
                    .as_ref()
                    .map(|receipt| receipt.outcome)
                    .map_err(ForgeError::kind),
                expected
            );
            assert_eq!(runner.starts.get(), 1);
        }
    }

    #[test]
    fn a_refusal_the_runner_turned_into_an_error_keeps_its_status() {
        let unauthenticated = ForgeError::backend_unauthenticated(
            "v1",
            "backend reports authentication required",
            Some("glab: token is expired (HTTP 401)".to_owned()),
        );
        assert!(matches!(
            classify(Err(unauthenticated)),
            Answer::Refused { status: 401, .. }
        ));
        let lost = ForgeError::backend_error("v1", "exit 1", Some("(HTTP 408)".to_owned()));
        assert!(matches!(classify(Err(lost)), Answer::Unknown(_)));
    }
}
