//! Policy-bound project metadata for repo view and push-default.
use super::{current_scope, error, identity, target_for_context};
use crate::error::ForgeError;
use crate::ops::repo_view::{self, RepoViewPayload};
use crate::provider::{Provider, ProviderContext};
use identity::{Operation, Target};
use std::ffi::OsStr;

pub(super) fn target(
    ctx: &ProviderContext,
    policy: &identity::LoadedPolicy,
) -> Result<Target, ForgeError> {
    let repo = ctx
        .repo
        .as_deref()
        .ok_or_else(|| error(identity::Error::new("identity_target_unknown")))?;
    target_for_context(ctx.provider, &ctx.host, repo, policy).map_err(error)
}

fn mismatch() -> ForgeError {
    error(identity::Error::new("identity_target_ambiguous"))
}

pub(crate) fn project(ctx: &ProviderContext) -> Result<Option<RepoViewPayload>, ForgeError> {
    if ctx.provider != Provider::GitLab {
        return Ok(None);
    }
    let Some((scoped, operation)) = current_scope() else {
        return Ok(None);
    };
    let policy = identity::load_ungated()
        .map_err(error)?
        .ok_or_else(mismatch)?;
    if operation != Operation::ApiRead || target(ctx, &policy)? != scoped {
        return Err(mismatch());
    }
    let path = identity::managed_path_optional(None).map_err(error)?;
    identity::with_probe_deadline(None, || {
        let auth = policy
            .authorize(&scoped, path.as_deref(), operation, OsStr::new("glab"))
            .map_err(error)?;
        let result = auth.gitlab_project().map_err(error).and_then(|value| {
            let payload = repo_view::gitlab_payload(&value, ctx)?;
            let path = format!("{}/{}", payload.owner, payload.name);
            let url = format!("https://{}/{}", scoped.host, scoped.repo);
            if !path.eq_ignore_ascii_case(&scoped.repo)
                || !payload.url.eq_ignore_ascii_case(&url)
                || value.get("path_with_namespace").is_some_and(|full| {
                    !full
                        .as_str()
                        .is_some_and(|p| p.eq_ignore_ascii_case(&scoped.repo))
                })
            {
                return Err(mismatch());
            }
            Ok(Some(payload))
        });
        auth.finish(result.is_ok(), None).map_err(error)?;
        result
    })
}
