//! `repo settings view/diff/apply` from a TOML baseline file.
//!
//! Spec parity rows for `repo.settings.view`, `repo.settings.diff`,
//! `repo.settings.apply`; ops YAML `operations.repo.settings.*`. Schema
//! literals: `cli.forge-cli.repo.settings.view.v1`,
//! `cli.forge-cli.repo.settings.diff.v1`, `cli.forge-cli.repo.settings.apply.v1`.
//!
//! The baseline schema and key table live in [`baseline`]. This module reads
//! the current settings, compares them to the baseline, and (for `apply`)
//! writes only the differing keys before reading the repository back.
//!
//! Conventions inherited from `repo_lifecycle`:
//! - Booleans go to the GitHub API as typed values. `[repo]` boolean keys and
//!   the nested `security_and_analysis` status are transmitted as JSON
//!   booleans / the `{"status": …}` shape through a single `--input` PATCH
//!   body, never as `-f` strings.
//! - A write failure after the request is sent, or a read-back failure, is
//!   reported as "may have been applied" (`repo_settings_outcome_unknown` /
//!   `repo_settings_readback_unverified`), never as "nothing happened".
//! - Keys the token cannot read are reported as *unknown*, never as drift.
//!
//! GitHub only: the baseline keys are fields of the GitHub repository object,
//! the `security_and_analysis` object, or the Dependabot-alerts endpoint. Other
//! providers are rejected up front.

mod baseline;

use std::ffi::OsString;

use nils_common::cli_contract::{OutputFormat, exit, schema_version_for};
use serde::Serialize;

use crate::backend::{BackendCall, BackendProgram, BackendRunner, BackendSuccess};
use crate::cli::{
    BINARY, GlobalFlags, RepoSettingsApplyArgs, RepoSettingsCommand, RepoSettingsDiffArgs,
    RepoSettingsViewArgs,
};
use crate::envelope::emit_success;
use crate::error::ForgeError;
use crate::ops::github_write;
use crate::provider::{Provider, ProviderContext, detect, detect_unscoped, git_remote_url};
use crate::rate_limit::default_runner;

use baseline::{Baseline, Kind, Store, Value};

/// Which `repo settings` subcommand is running; drives the schema literal.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    View,
    Diff,
    Apply,
}

impl Op {
    fn schema(self) -> &'static str {
        match self {
            Op::View => "repo.settings.view",
            Op::Diff => "repo.settings.diff",
            Op::Apply => "repo.settings.apply",
        }
    }
}

fn version(op: Op) -> String {
    schema_version_for(BINARY, op.schema(), 1)
}

/// One drift row: a baseline key whose current value differs from the baseline.
#[derive(Debug, Serialize)]
struct DriftRow {
    section: &'static str,
    key: &'static str,
    current: Value,
    baseline: Value,
}

/// A key the token could not read; reported, never counted as drift.
#[derive(Debug, Serialize)]
struct UnknownRow {
    section: &'static str,
    key: &'static str,
}

/// `view` payload: the current value of every baseline key.
#[derive(Debug, Serialize)]
struct ViewPayload {
    provider: &'static str,
    host: String,
    repo: String,
    private: Option<bool>,
    values: Vec<CurrentRow>,
    unknown: Vec<UnknownRow>,
}

#[derive(Debug, Serialize)]
struct CurrentRow {
    section: &'static str,
    key: &'static str,
    value: Option<Value>,
    /// `true` for `public_*` keys skipped because the repository is private.
    skipped_private: bool,
}

/// `diff` payload (single repository): the drift against the baseline.
#[derive(Debug, Serialize)]
struct DiffPayload {
    provider: &'static str,
    host: String,
    repo: String,
    drift: Vec<DriftRow>,
    drift_count: usize,
    unknown: Vec<UnknownRow>,
}

/// `diff --org` payload: one entry per scanned repository.
#[derive(Debug, Serialize)]
struct OrgDiffPayload {
    provider: &'static str,
    host: String,
    org: String,
    repos: Vec<OrgRepoDiff>,
    total_drift: usize,
}

#[derive(Debug, Serialize)]
struct OrgRepoDiff {
    repo: String,
    drift: Vec<DriftRow>,
    drift_count: usize,
    unknown: Vec<UnknownRow>,
}

/// `apply` payload: the keys written and their read-back values.
#[derive(Debug, Serialize)]
struct ApplyPayload {
    provider: &'static str,
    host: String,
    repo: String,
    changed: bool,
    changes: Vec<ChangeRow>,
    unknown: Vec<UnknownRow>,
}

#[derive(Debug, Serialize)]
struct ChangeRow {
    section: &'static str,
    key: &'static str,
    before: Value,
    after: Value,
}

/// CLI entry point.
pub fn run(
    global: &GlobalFlags,
    command: RepoSettingsCommand,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    match command {
        RepoSettingsCommand::View(args) => view(global, args, format),
        RepoSettingsCommand::Diff(args) => diff(global, args, format),
        RepoSettingsCommand::Apply(args) => apply(global, args, format),
    }
}

/// The current settings of one repository: the repository object plus, when the
/// baseline asks for it, the Dependabot-alerts toggle (which is not a field of
/// the repository object).
struct Current {
    repo: serde_json::Value,
    vulnerability_alerts: Option<bool>,
}

impl Current {
    /// The current value of one baseline key, or `None` when the token cannot
    /// read it (reported as unknown, never as drift).
    fn value_of(&self, def: &baseline::KeyDef) -> Option<Value> {
        match def.store {
            Store::DependabotAlerts => self.vulnerability_alerts.map(Value::Bool),
            Store::SecurityAnalysis => {
                let status = self
                    .repo
                    .get("security_and_analysis")
                    .and_then(|block| block.get(def.field))
                    .and_then(|field| field.get("status"))
                    .and_then(serde_json::Value::as_str)?;
                Some(Value::Bool(status == "enabled"))
            }
            Store::Repo => match def.kind {
                Kind::Bool => self
                    .repo
                    .get(def.field)
                    .and_then(serde_json::Value::as_bool)
                    .map(Value::Bool),
                Kind::Str => self
                    .repo
                    .get(def.field)
                    .and_then(serde_json::Value::as_str)
                    .map(|s| Value::Str(s.to_string())),
            },
        }
    }

    fn is_public(&self) -> bool {
        self.repo
            .get("private")
            .and_then(serde_json::Value::as_bool)
            == Some(false)
    }
}

fn view(
    global: &GlobalFlags,
    args: RepoSettingsViewArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let (ctx, repo) = resolve(global, args.target.as_deref(), Op::View)?;
    let runner = default_runner();
    // `view` has no baseline file: it reports the current value of every known
    // baseline key so an operator can author a baseline from real state.
    let current = build_current(&runner, &ctx, &repo, true)?;

    let mut values = Vec::new();
    let mut unknown = Vec::new();
    for def in baseline::REPO_KEYS
        .iter()
        .chain(baseline::SECURITY_KEYS.iter())
    {
        let (section, key) = section_name(def);
        if def.public_only && !current.is_public() {
            values.push(CurrentRow {
                section,
                key,
                value: None,
                skipped_private: true,
            });
            continue;
        }
        match current.value_of(def) {
            Some(value) => values.push(CurrentRow {
                section,
                key,
                value: Some(value),
                skipped_private: false,
            }),
            None => unknown.push(UnknownRow { section, key }),
        }
    }

    let payload = ViewPayload {
        provider: ctx.provider.as_str(),
        host: ctx.host.clone(),
        repo: repo.clone(),
        private: current
            .repo
            .get("private")
            .and_then(serde_json::Value::as_bool),
        values,
        unknown,
    };
    Ok(emit_success(version(Op::View), payload, format, |p| {
        println!("{} settings:", p.repo);
        for row in &p.values {
            match &row.value {
                Some(value) => println!("  [{}] {} = {}", row.section, row.key, value.display()),
                None if row.skipped_private => {
                    println!(
                        "  [{}] {} = (skipped: private repository)",
                        row.section, row.key
                    )
                }
                None => println!("  [{}] {} = (unknown)", row.section, row.key),
            }
        }
    }))
}

fn diff(
    global: &GlobalFlags,
    args: RepoSettingsDiffArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let baseline = baseline::parse(&args.baseline)?;
    if let Some(org) = args.org.as_deref() {
        return diff_org(global, org, &baseline, format);
    }
    let (ctx, repo) = resolve(global, args.target.as_deref(), Op::Diff)?;
    let runner = default_runner();
    let current = build_current(&runner, &ctx, &repo, baseline.needs_vulnerability_alerts())?;
    let (drift, unknown) = compare(&current, &baseline, current.is_public());
    let drift_count = drift.len();
    let payload = DiffPayload {
        provider: ctx.provider.as_str(),
        host: ctx.host.clone(),
        repo: repo.clone(),
        drift_count,
        drift,
        unknown,
    };
    emit_success(version(Op::Diff), payload, format, |p| {
        if p.drift.is_empty() {
            println!("{}: no drift", p.repo);
        } else {
            println!("{}: {} drift", p.repo, p.drift_count);
            for row in &p.drift {
                println!(
                    "  [{}] {} {} -> {}",
                    row.section,
                    row.key,
                    row.current.display(),
                    row.baseline.display()
                );
            }
        }
    });
    // Distinct non-zero exit code when there is drift; 0 when clean.
    if drift_count > 0 {
        Ok(exit::RUNTIME)
    } else {
        Ok(exit::SUCCESS)
    }
}

fn diff_org(
    global: &GlobalFlags,
    org: &str,
    baseline: &Baseline,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    if org.is_empty() || !org.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
        return Err(ForgeError::validation(
            version(Op::Diff),
            "org_invalid",
            "--org must be a GitHub organization login",
            None,
        ));
    }
    let ctx = detect_unscoped(global.provider_hint(), &global.remote, None, git_remote_url)?;
    if ctx.provider != Provider::GitHub {
        return Err(ForgeError::provider_unsupported(
            version(Op::Diff),
            "repo settings requires GitHub; the baseline keys are GitHub repository fields",
            None,
        ));
    }
    let runner = default_runner();
    let repos = list_org_repos(&runner, &ctx, org)?;
    let mut repo_diffs = Vec::new();
    let mut total_drift = 0usize;
    for repo in repos {
        let current = build_current(&runner, &ctx, &repo, baseline.needs_vulnerability_alerts())?;
        let (drift, unknown) = compare(&current, baseline, current.is_public());
        total_drift += drift.len();
        repo_diffs.push(OrgRepoDiff {
            repo,
            drift_count: drift.len(),
            drift,
            unknown,
        });
    }
    let payload = OrgDiffPayload {
        provider: ctx.provider.as_str(),
        host: ctx.host.clone(),
        org: org.to_string(),
        repos: repo_diffs,
        total_drift,
    };
    emit_success(version(Op::Diff), payload, format, |p| {
        if p.total_drift == 0 {
            println!("{}: no drift across {} repositories", p.org, p.repos.len());
        } else {
            println!(
                "{}: {} drift across {} repositories",
                p.org,
                p.total_drift,
                p.repos.len()
            );
            for repo in &p.repos {
                if repo.drift_count == 0 {
                    continue;
                }
                println!("  {} ({} drift):", repo.repo, repo.drift_count);
                for row in &repo.drift {
                    println!(
                        "    [{}] {} {} -> {}",
                        row.section,
                        row.key,
                        row.current.display(),
                        row.baseline.display()
                    );
                }
            }
        }
    });
    if total_drift > 0 {
        Ok(exit::RUNTIME)
    } else {
        Ok(exit::SUCCESS)
    }
}

fn apply(
    global: &GlobalFlags,
    args: RepoSettingsApplyArgs,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let baseline = baseline::parse(&args.baseline)?;
    let (ctx, repo) = resolve(global, args.target.as_deref(), Op::Apply)?;
    let runner = default_runner();
    let current = build_current(&runner, &ctx, &repo, baseline.needs_vulnerability_alerts())?;
    let (drift, unknown) = compare(&current, &baseline, current.is_public());
    if drift.is_empty() {
        let payload = ApplyPayload {
            provider: ctx.provider.as_str(),
            host: ctx.host.clone(),
            repo: repo.clone(),
            changed: false,
            changes: Vec::new(),
            unknown,
        };
        return Ok(emit_success(version(Op::Apply), payload, format, |p| {
            println!("{}: already compliant (no changes)", p.repo);
        }));
    }

    if global.dry_run {
        let payload = ApplyPayload {
            provider: ctx.provider.as_str(),
            host: ctx.host.clone(),
            repo: repo.clone(),
            changed: false,
            changes: drift
                .iter()
                .map(|row| ChangeRow {
                    section: row.section,
                    key: row.key,
                    before: row.current.clone(),
                    after: row.baseline.clone(),
                })
                .collect(),
            unknown,
        };
        return Ok(emit_success(version(Op::Apply), payload, format, |p| {
            println!("{}: dry-run, {} changes planned", p.repo, p.changes.len());
            for row in &p.changes {
                println!(
                    "  [{}] {} {} -> {}",
                    row.section,
                    row.key,
                    row.before.display(),
                    row.after.display()
                );
            }
        }));
    }

    // Write only the differing keys. `[repo]` and `[security]`
    // `security_and_analysis` keys go through one PATCH; the Dependabot-alerts
    // toggle goes through its own endpoint.
    write_drift(&runner, &ctx, &repo, &drift)?;

    let after = build_current(&runner, &ctx, &repo, baseline.needs_vulnerability_alerts())
        .map_err(|error| {
            ForgeError::runtime_failure(
                version(Op::Apply),
                "repo_settings_readback_unverified",
                "the settings write succeeded but its read-back failed; the change may have been applied — verify before retrying",
                Some(format!("{}: {}", error.kind(), error.message())),
            )
        })?;

    let mut changes = Vec::new();
    for row in &drift {
        let def = find_def(row.section, row.key);
        let after_value = def
            .and_then(|def| after.value_of(def))
            .unwrap_or(row.baseline.clone());
        changes.push(ChangeRow {
            section: row.section,
            key: row.key,
            before: row.current.clone(),
            after: after_value,
        });
    }

    let payload = ApplyPayload {
        provider: ctx.provider.as_str(),
        host: ctx.host.clone(),
        repo: repo.clone(),
        changed: true,
        changes,
        unknown,
    };
    Ok(emit_success(version(Op::Apply), payload, format, |p| {
        println!("{}: applied {} changes", p.repo, p.changes.len());
        for row in &p.changes {
            println!(
                "  [{}] {} {} -> {} (read-back: {})",
                row.section,
                row.key,
                row.before.display(),
                row.after.display(),
                row.after.display()
            );
        }
    }))
}

/// Write the drift: one PATCH for `[repo]` + `security_and_analysis` keys, then
/// a PUT/DELETE for the Dependabot-alerts toggle when it drifted.
fn write_drift<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    drift: &[DriftRow],
) -> Result<(), ForgeError> {
    let body = build_patch_body(drift);
    if !body.as_object().is_some_and(serde_json::Map::is_empty) {
        let json = serde_json::to_vec(&body).map_err(|error| {
            ForgeError::software(
                version(Op::Apply),
                "repo settings PATCH body is not valid JSON",
                Some(error.to_string()),
            )
        })?;
        let file = github_write::payload_file(&json, &version(Op::Apply))?;
        let call = patch_call(ctx, repo, file.path());
        runner
            .run(&call)
            .map_err(|error| map_mutation_error(error, repo))?;
    }

    if let Some(enable) = vulnerability_alerts_drift(drift) {
        let call = vulnerability_alerts_call(ctx, repo, enable);
        runner
            .run(&call)
            .map_err(|error| map_mutation_error(error, repo))?;
    }
    Ok(())
}

/// The Dependabot-alerts drift, if any: `Some(true)` to enable, `Some(false)`
/// to disable, `None` when the key did not drift.
fn vulnerability_alerts_drift(drift: &[DriftRow]) -> Option<bool> {
    drift.iter().find_map(|row| {
        let def = find_def(row.section, row.key)?;
        (def.store == Store::DependabotAlerts).then_some(match &row.baseline {
            Value::Bool(b) => *b,
            Value::Str(_) => false,
        })
    })
}

/// Resolve the target repository and require the GitHub provider.
fn resolve(
    global: &GlobalFlags,
    positional: Option<&str>,
    op: Op,
) -> Result<(ProviderContext, String), ForgeError> {
    if let (Some(positional), Some(flag)) = (positional, global.repo.as_deref())
        && positional != flag
    {
        return Err(ForgeError::validation(
            version(op),
            "repo_target_conflict",
            "the positional repository and --repo disagree; pass exactly one target",
            Some(format!("positional={positional}; --repo={flag}")),
        ));
    }
    let ctx = detect(
        global.provider_hint(),
        &global.remote,
        positional.or(global.repo.as_deref()),
        git_remote_url,
    )?;
    if ctx.provider != Provider::GitHub {
        return Err(ForgeError::provider_unsupported(
            version(op),
            "repo settings requires GitHub; the baseline keys are GitHub repository fields",
            None,
        ));
    }
    let repo = ctx
        .repo
        .as_deref()
        .filter(|repo| !repo.trim().is_empty())
        .ok_or_else(|| {
            ForgeError::validation(
                version(op),
                "repo_settings_repo_required",
                "a resolved repository is required (pass <repo> or --repo)",
                None,
            )
        })?
        .to_string();
    Ok((ctx, repo))
}

/// Read the current settings of one repository. The Dependabot-alerts toggle is
/// read only when `need_vulnerability_alerts` (the baseline references it), so
/// repositories without that key cost one request.
fn build_current<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
    need_vulnerability_alerts: bool,
) -> Result<Current, ForgeError> {
    let repo_json = read_repo(runner, ctx, repo)?;
    let vulnerability_alerts = if need_vulnerability_alerts {
        read_vulnerability_alerts(runner, ctx, repo)
    } else {
        None
    };
    Ok(Current {
        repo: repo_json,
        vulnerability_alerts,
    })
}

/// `GET /repos/{owner}/{repo}` and return the parsed repository object.
fn read_repo<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
) -> Result<serde_json::Value, ForgeError> {
    let mut argv = vec![OsString::from("api")];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(OsString::from(format!("repos/{repo}")));
    let call = BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host);
    let output = runner.run(&call)?;
    parse_repo_json(&output)
}

/// `GET /repos/{owner}/{repo}/vulnerability-alerts`: 204 means enabled, 404
/// means disabled, and any other failure means the key is unknown (never
/// drift). The repository object was read successfully first, so a 404 here is
/// "disabled", not "missing repository".
fn read_vulnerability_alerts<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    repo: &str,
) -> Option<bool> {
    let mut argv = vec![OsString::from("api")];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(OsString::from(format!("repos/{repo}/vulnerability-alerts")));
    let call = BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host);
    match runner.run(&call) {
        Ok(_) => Some(true),
        Err(error) => {
            let detail = error.detail().unwrap_or_default();
            if detail.contains("404") {
                Some(false)
            } else {
                None
            }
        }
    }
}

fn parse_repo_json(output: &BackendSuccess) -> Result<serde_json::Value, ForgeError> {
    let value: serde_json::Value = serde_json::from_str(output.stdout.trim()).map_err(|error| {
        ForgeError::software(
            schema_version_for(BINARY, "error", 1),
            "repo settings read-back is not valid JSON",
            Some(error.to_string()),
        )
    })?;
    if !value.is_object() {
        return Err(ForgeError::software(
            schema_version_for(BINARY, "error", 1),
            "repo settings read-back must be a JSON object",
            None,
        ));
    }
    Ok(value)
}

/// Enumerate the non-archived, non-fork repositories of an organization.
fn list_org_repos<R: BackendRunner>(
    runner: &R,
    ctx: &ProviderContext,
    org: &str,
) -> Result<Vec<String>, ForgeError> {
    let mut repos = Vec::new();
    let mut page = 1u32;
    loop {
        let mut argv = vec![OsString::from("api")];
        ctx.push_github_api_hostname(&mut argv);
        argv.push(OsString::from("-X"));
        argv.push(OsString::from("GET"));
        argv.push(OsString::from(format!("orgs/{org}/repos")));
        argv.push(OsString::from("-f"));
        argv.push(OsString::from("type=all"));
        argv.push(OsString::from("-f"));
        argv.push(OsString::from("per_page=100"));
        argv.push(OsString::from("-f"));
        argv.push(OsString::from(format!("page={page}")));
        let call = BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host);
        let output = runner.run(&call)?;
        let raw: serde_json::Value =
            serde_json::from_str(output.stdout.trim()).map_err(|error| {
                ForgeError::software(
                    version(Op::Diff),
                    "org repository list is not valid JSON",
                    Some(error.to_string()),
                )
            })?;
        let rows = raw.as_array().ok_or_else(|| {
            ForgeError::software(
                version(Op::Diff),
                "org repository list must be an array",
                None,
            )
        })?;
        for row in rows {
            let archived = row.get("archived").and_then(serde_json::Value::as_bool);
            let fork = row.get("fork").and_then(serde_json::Value::as_bool);
            if archived.unwrap_or(false) || fork.unwrap_or(false) {
                continue;
            }
            if let Some(full_name) = row.get("full_name").and_then(serde_json::Value::as_str) {
                repos.push(full_name.to_string());
            }
        }
        if rows.len() < 100 {
            break;
        }
        page += 1;
    }
    Ok(repos)
}

fn section_name(def: &baseline::KeyDef) -> (&'static str, &'static str) {
    // The section is recoverable from which table the key lives in; both
    // tables are static so a linear scan is fine and keeps the payload honest.
    if baseline::REPO_KEYS.iter().any(|k| k.name == def.name) {
        ("repo", def.name)
    } else {
        ("security", def.name)
    }
}

fn find_def(section: &str, key: &str) -> Option<&'static baseline::KeyDef> {
    let defs: &[baseline::KeyDef] = if section == "repo" {
        baseline::REPO_KEYS
    } else {
        baseline::SECURITY_KEYS
    };
    defs.iter().find(|def| def.name == key)
}

/// Compare the current settings against the baseline. Returns the drift rows
/// and the keys the token could not read. Public-only keys are skipped on a
/// private repository (neither drift nor unknown).
fn compare(
    current: &Current,
    baseline: &Baseline,
    is_public: bool,
) -> (Vec<DriftRow>, Vec<UnknownRow>) {
    let mut drift = Vec::new();
    let mut unknown = Vec::new();
    for entry in &baseline.entries {
        if entry.def.public_only && !is_public {
            continue;
        }
        let (section, key) = section_name(entry.def);
        match current.value_of(entry.def) {
            Some(value) => {
                if value != entry.value {
                    drift.push(DriftRow {
                        section,
                        key,
                        current: value,
                        baseline: entry.value.clone(),
                    });
                }
            }
            None => unknown.push(UnknownRow { section, key }),
        }
    }
    (drift, unknown)
}

/// Build the `PATCH /repos/{owner}/{repo}` JSON body for the drift rows.
/// `[repo]` keys become top-level fields; `[security]` `security_and_analysis`
/// keys nest under `security_and_analysis` as `{"status": "enabled" |
/// "disabled"}`. Booleans are emitted as JSON booleans so they transmit typed,
/// never as strings. The Dependabot-alerts toggle is not part of this body.
fn build_patch_body(drift: &[DriftRow]) -> serde_json::Value {
    let mut top = serde_json::Map::new();
    let mut security = serde_json::Map::new();
    for row in drift {
        let def = match find_def(row.section, row.key) {
            Some(def) => def,
            None => continue,
        };
        match def.store {
            Store::DependabotAlerts => continue,
            Store::SecurityAnalysis => {
                let status = match &row.baseline {
                    Value::Bool(true) => "enabled",
                    Value::Bool(false) => "disabled",
                    // `security_and_analysis` statuses are booleans only.
                    Value::Str(_) => continue,
                };
                security.insert(
                    def.field.to_string(),
                    serde_json::json!({ "status": status }),
                );
            }
            Store::Repo => match &row.baseline {
                Value::Bool(b) => {
                    top.insert(def.field.to_string(), serde_json::Value::Bool(*b));
                }
                Value::Str(s) => {
                    top.insert(def.field.to_string(), serde_json::Value::String(s.clone()));
                }
            },
        }
    }
    let mut body = serde_json::Map::new();
    if !security.is_empty() {
        body.insert(
            "security_and_analysis".to_string(),
            serde_json::Value::Object(security),
        );
    }
    body.extend(top);
    serde_json::Value::Object(body)
}

fn patch_call(ctx: &ProviderContext, repo: &str, file: &std::path::Path) -> BackendCall {
    let mut argv = vec![OsString::from("api")];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(OsString::from(format!("repos/{repo}")));
    argv.push(OsString::from("--method"));
    argv.push(OsString::from("PATCH"));
    argv.push(OsString::from("--input"));
    argv.push(OsString::from(file));
    BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host)
}

/// `PUT` (enable) / `DELETE` (disable) the Dependabot vulnerability-alerts
/// toggle. It has no body, so booleans-as-typed-values does not apply here.
fn vulnerability_alerts_call(ctx: &ProviderContext, repo: &str, enable: bool) -> BackendCall {
    let mut argv = vec![OsString::from("api")];
    ctx.push_github_api_hostname(&mut argv);
    argv.push(OsString::from("-X"));
    argv.push(OsString::from(if enable { "PUT" } else { "DELETE" }));
    argv.push(OsString::from(format!("repos/{repo}/vulnerability-alerts")));
    BackendCall::new(BackendProgram::Gh, argv).with_host(ctx.provider, &ctx.host)
}

/// Map a backend failure on a mutation onto the op's stable error codes,
/// mirroring `repo_lifecycle::map_mutation_error`.
fn map_mutation_error(error: ForgeError, repo: &str) -> ForgeError {
    if error.kind() != "backend_error" {
        return error;
    }
    let detail = error.detail().unwrap_or_default();
    if detail.contains("HTTP 404") || detail.contains("404 Not Found") {
        return ForgeError::validation(
            version(Op::Apply),
            "repo_not_found",
            "the repository does not exist or is not accessible",
            None,
        );
    }
    if detail.contains("HTTP 403")
        || detail.contains("HTTP 401")
        || detail.contains("403 Forbidden")
    {
        return ForgeError::validation(
            version(Op::Apply),
            "repo_settings_forbidden",
            "the provider denied the request; check repository admin rights and token scopes",
            Some(detail.to_string()),
        );
    }
    // The request was sent and not refused up front: a 5xx, network failure, or
    // timeout leaves the outcome unknown — the change may have been applied.
    ForgeError::runtime_failure(
        version(Op::Apply),
        "repo_settings_outcome_unknown",
        format!(
            "the settings write for {repo} failed; the change may have been applied — verify the repository state before retrying"
        ),
        Some(detail.to_string()),
    )
}
