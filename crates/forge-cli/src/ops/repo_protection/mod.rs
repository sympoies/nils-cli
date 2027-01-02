//! Governed GitHub repository protection.
pub mod branch;
mod replace;
mod ruleset;
use super::github_write;
use crate::{
    backend::{BackendCall, BackendProgram, BackendRunner},
    cli::{BINARY, GlobalFlags, RulesetCommand},
    envelope::emit_success,
    error::ForgeError,
    identity,
    provider::ProviderContext,
};
use nils_common::cli_contract::{OutputFormat, schema_version_for};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{ffi::OsString, time::Duration};

fn unknown(op: &str) -> ForgeError {
    ForgeError::unavailable(
        schema_version_for(BINARY, op, 1),
        "protection_unknown",
        "Protection is unknown. Verify the target and read permissions.",
        None,
    )
}

fn read(ctx: &ProviderContext, op: &str, call: BackendCall) -> Result<Value, ForgeError> {
    let _scope =
        identity::api_read_scope(&ctx.host, ctx.repo.as_deref().expect("resolved repository"))?;
    let output = crate::rate_limit::default_runner()
        .without_read_fallback()
        .run_with_timeout(&call.single_attempt(), Some(Duration::from_secs(30)))
        .map_err(|e| {
            if e.kind().starts_with("identity_") {
                e
            } else {
                unknown(op)
            }
        })?;
    if crate::backend::redact_tokens(&output.stdout) != output.stdout {
        return Err(unknown(op));
    }
    serde_json::from_str(&output.stdout).map_err(|_| unknown(op))
}

fn digest(value: Value) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(value.to_string()) {
        write!(hex, "{byte:02x}").expect("string write");
    }
    hex
}

fn api(ctx: &ProviderContext, path: String, options: &[&str]) -> BackendCall {
    let mut args = vec![OsString::from("api"), path.into()];
    ctx.push_github_api_hostname(&mut args);
    args.extend(options.iter().map(OsString::from));
    BackendCall::new(BackendProgram::Gh, args).with_host(ctx.provider, &ctx.host)
}

fn source_matches(rule: &Value, repo: &str) -> bool {
    let Some(source) = rule["source"].as_str().filter(|s| !s.is_empty()) else {
        return false;
    };
    match rule["source_type"].as_str() {
        Some("Repository") => source.eq_ignore_ascii_case(repo),
        Some("Organization") => repo
            .split_once('/')
            .is_some_and(|(org, _)| org.eq_ignore_ascii_case(source)),
        Some("Enterprise") => true,
        _ => false,
    }
}

fn get_ruleset(ctx: &ProviderContext, op: &str, repo: &str, id: u64) -> Result<Value, ForgeError> {
    let obj = read(
        ctx,
        op,
        api(
            ctx,
            format!("repos/{repo}/rulesets/{id}?includes_parents=true"),
            &[],
        ),
    )?;
    if obj["id"] != id || !source_matches(&obj, repo) {
        return Err(unknown(op));
    }
    Ok(obj)
}

fn ruleset_fields(obj: &Value) -> Value {
    let mut state = obj.clone();
    let fields = state.as_object_mut().expect("validated ruleset");
    for key in [
        "id",
        "current_user_can_bypass",
        "_links",
        "node_id",
        "created_at",
        "updated_at",
        "source",
        "source_type",
    ] {
        fields.remove(key);
    }
    state
}

pub fn ruleset(
    global: &GlobalFlags,
    cmd: RulesetCommand,
    format: OutputFormat,
) -> Result<i32, ForgeError> {
    let op = cmd.operation();
    let ctx = github_write::target(global, op)?;
    let repo = ctx.repo.as_deref().expect("resolved repository");
    let _guard = identity::protection::require(&ctx.host, repo)?;
    let mut data = json!({"provider":"github","host":ctx.host,"repo":repo});
    match cmd {
        RulesetCommand::List => {
            let pages = read(
                &ctx,
                op,
                api(
                    &ctx,
                    format!("repos/{repo}/rulesets?includes_parents=true&per_page=100"),
                    &["--paginate", "--slurp"],
                ),
            )?;
            let mut rows = Vec::new();
            for page in pages
                .as_array()
                .filter(|p| !p.is_empty())
                .ok_or_else(|| unknown(op))?
            {
                for obj in page.as_array().ok_or_else(|| unknown(op))? {
                    if !source_matches(obj, repo) || obj["id"].as_u64().unwrap_or(0) == 0 {
                        return Err(unknown(op));
                    }
                    rows.push(obj.clone());
                }
            }
            data["rulesets"] = Value::Array(rows);
        }
        RulesetCommand::Get { id } => {
            let obj = get_ruleset(&ctx, op, repo, id)?;
            data["digest"] = json!(replace::fingerprint(json!(id), &ruleset_fields(&obj)));
            data["bypass_actors_visible"] = json!(obj["bypass_actors"].is_array());
            data["ruleset"] = obj;
        }
        RulesetCommand::Replace { id, input } => {
            ruleset::replace(&ctx, repo, id, input, global.dry_run, &mut data)?;
        }
    }
    Ok(emit_success(
        schema_version_for(BINARY, op, 1),
        data,
        format,
        |v| println!("{v}"),
    ))
}
