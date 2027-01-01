//! The repository handoff policy is read only from the verified provider base.
use std::process::Command;
use std::time::Duration;

mod attestation;
pub use attestation::SupervisorAttestation;

use super::{diagnostics, fail};
use crate::config::{ForgeConfig, INVALID_SUPERVISORS};
use crate::error::ForgeError;
use crate::provider::Provider;

fn git_success(toplevel: &std::path::Path, args: &[&str]) -> bool {
    Command::new("git")
        .args(args)
        .current_dir(toplevel)
        .output()
        .is_ok_and(|output| output.status.success())
}

pub(super) struct SupervisorPolicy {
    selectors: Vec<String>,
    ignored_indexes: Vec<String>,
}

pub(super) fn trusted_supervisor_policy(
    repository: &str,
    provider: Provider,
    provider_host: &str,
    provider_base_sha: &str,
    head: &str,
    base_ref: &str,
    remote: &str,
) -> Result<(SupervisorPolicy, Duration), ForgeError> {
    let workdir = std::env::current_dir().map_err(|_| diagnostics::checkout_unavailable())?;
    let toplevel = crate::ops::pr_create::find_git_toplevel(&workdir)
        .ok_or_else(diagnostics::checkout_unavailable)?;
    let remote_url = crate::provider::git_remote_url(remote)
        .ok_or_else(|| diagnostics::remote_unavailable(remote))?;
    let remote_repository = crate::provider::parse_slug(&remote_url)
        .ok_or_else(|| diagnostics::remote_unavailable(remote))?;
    let remote_host = crate::provider::parse_host(&remote_url)
        .ok_or_else(|| diagnostics::remote_unavailable(remote))?;
    let repository_matches = match provider {
        Provider::GitHub => remote_repository.eq_ignore_ascii_case(repository),
        _ => remote_repository == repository,
    };
    if !repository_matches
        || !crate::provider::authorities_equal(provider, provider_host, &remote_host)
    {
        return Err(diagnostics::remote_repository_mismatch(remote));
    }
    let git_ref = format!("refs/remotes/{remote}/{base_ref}");
    let resolved = Command::new("git")
        .args(["rev-parse", "--verify", &format!("{git_ref}^{{commit}}")])
        .current_dir(&toplevel)
        .output()
        .map_err(|_| diagnostics::checkout_unavailable())?;
    if !resolved.status.success() {
        return Err(diagnostics::base_ref_missing(remote, base_ref));
    }
    let cached = String::from_utf8_lossy(&resolved.stdout).trim().to_string();
    if cached != provider_base_sha {
        // The provider base can predate the cached branch tip (the pull request
        // has not been updated onto it); otherwise the cache is behind or moved.
        let provider_base_is_ancestor = git_success(
            &toplevel,
            &["merge-base", "--is-ancestor", provider_base_sha, &cached],
        );
        if !provider_base_is_ancestor {
            return Err(diagnostics::base_ref_stale(
                remote,
                base_ref,
                provider_base_sha,
            ));
        }
        // Default-branch drift the pull request has not merged is harmless when
        // the head still merges cleanly onto the cached tip.
        let branched_at_provider_base = Command::new("git")
            .args(["merge-base", &cached, head])
            .current_dir(&toplevel)
            .output()
            .map_err(|_| diagnostics::checkout_unavailable())?;
        if !(branched_at_provider_base.status.success()
            && String::from_utf8_lossy(&branched_at_provider_base.stdout).trim()
                == provider_base_sha
            || git_success(&toplevel, &["merge-tree", "--write-tree", &cached, head]))
        {
            return Err(diagnostics::provider_base_behind_cache(
                remote,
                base_ref,
                provider_base_sha,
            ));
        }
    }
    let config = ForgeConfig::load_from_git_ref(&workdir, &toplevel, provider_base_sha);
    if config
        .warnings
        .iter()
        .any(|warning| warning.starts_with("invalid-config-value:review_handoff.stale_after"))
    {
        return Err(diagnostics::policy_config_invalid());
    }
    let selectors = config.review_handoff_supervisors.unwrap_or_default();
    let mut ignored_indexes = Vec::new();
    for warning in &config.warnings {
        let Some(suffix) = warning.strip_prefix(INVALID_SUPERVISORS) else {
            continue;
        };
        if selectors.is_empty() {
            return Err(diagnostics::invalid_supervisors());
        }
        if let Some((index, _)) = suffix.strip_prefix('.').and_then(|s| s.split_once(':')) {
            ignored_indexes.push(index.to_owned());
        }
    }
    Ok((
        SupervisorPolicy {
            selectors,
            ignored_indexes,
        },
        config
            .review_handoff_stale_after
            .unwrap_or_else(|| Duration::from_secs(2 * 60 * 60)),
    ))
}

/// Match a session digest or authenticated attested role at the provider base. An empty
/// list is named separately so the operator knows to configure one.
pub(super) fn require_supervisor(
    policy: &SupervisorPolicy,
    actor: &str,
) -> Result<Option<SupervisorAttestation>, ForgeError> {
    let supervisors = &policy.selectors;
    if supervisors.iter().any(|supervisor| supervisor == actor) {
        return Ok(None);
    }
    if supervisors.is_empty() {
        return Err(fail(
            "review_writer_conflict",
            "no repository-configured handoff supervisor exists at the provider base; add \
             [review_handoff].supervisors on the base branch before takeover",
        ));
    }
    let result = if supervisors.iter().any(|s| s.starts_with("role:")) {
        attestation::authenticate(supervisors, actor).map(Some)
    } else {
        Err(fail(
            "review_writer_conflict",
            "only a repository-configured handoff supervisor may take over",
        ))
    };
    result.map_err(|mut error| {
        if !policy.ignored_indexes.is_empty()
            && let ForgeError::Validation { message, .. } = &mut error
        {
            message.push_str(" (ignored malformed entries at indexes ");
            message.push_str(&policy.ignored_indexes.join(", "));
            message.push(')');
        }
        error
    })
}
