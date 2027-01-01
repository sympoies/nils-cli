//! `github_app` credentials: one GitHub App installation whose short-lived token
//! nils-cli mints from an owner-only private key file and caches in an owner-only
//! state file. Only the token is ever handed to a backend, by environment.
//!
//! The private key and the App JWT never leave this module: they are not returned,
//! logged, audited, cached, or placed in a child's arguments or environment.
mod cache;
mod exchange;
mod key;
mod key_path;

pub(super) use key_path::anchor_relative_keys;

use super::verified_cache::ActorVerification;
use super::{Authorization, Error, LoadedPolicy, Operation, Result, Selection};
use serde::Deserialize;
use std::ffi::OsStr;
use std::path::{Component, PathBuf};

/// A cached installation token is replaced once less than this remains.
const EXPIRY_MARGIN_SECS: i64 = 5 * 60;

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GithubApp {
    /// The GitHub host this installation lives on; a target on any other host refuses,
    /// so the App's JWT is only ever sent to this host's API.
    #[serde(default = "github_com")]
    pub host: String,
    pub app_id: u64,
    /// The account (organization or user) the App is installed on. Targets owned
    /// by any other account are refused before a provider call.
    pub owner: String,
    pub installation_id: u64,
    /// Owner-only (0600) regular file holding the App's RSA private key in PEM form.
    /// Absolute, or relative to the policy file's directory (no `..` component).
    pub private_key_file: PathBuf,
    /// Set only for a relative key loaded from a policy file.
    #[serde(skip)]
    policy_dir: Option<key_path::PolicyDir>,
    /// Reads by default. Comment creation requires explicit opt-in.
    #[serde(default = "read_only")]
    pub operations: Vec<Operation>,
}

fn github_com() -> String {
    "github.com".to_owned()
}

fn read_only() -> Vec<Operation> {
    vec![Operation::ApiRead, Operation::GitRead]
}

impl GithubApp {
    pub(super) fn validate(&self, id: &str) -> Result<()> {
        if self.private_key_file.as_os_str().is_empty()
            || self.private_key_file == std::path::Path::new(".")
        {
            return Err(Error::with_detail(
                "identity_policy_invalid",
                format!("credentials.{id}.private_key_file must name a file"),
            ));
        }
        let invalid = || Error::new("identity_policy_invalid");
        // A host in canonical form: lowercase, no alias, scheme, port or path.
        let canonical =
            super::Target::cross_repository(&self.host).is_ok_and(|t| t.host == self.host);
        if !canonical
            || self.app_id == 0
            || self.installation_id == 0
            || !super::policy::identifier(&self.owner)
            || self.operations.is_empty()
            || !self.operations.iter().all(|op| {
                matches!(
                    op,
                    Operation::ApiRead | Operation::GitRead | Operation::CommentWrite
                )
            })
            || self
                .operations
                .iter()
                .enumerate()
                .any(|(i, op)| self.operations[..i].contains(op))
            || self
                .private_key_file
                .components()
                .any(|c| matches!(c, Component::ParentDir))
        {
            return Err(invalid());
        }
        Ok(())
    }

    /// Run when this credential is selected for an operation, not when the policy
    /// is parsed: a host without the key must still serve every other principal.
    /// Checks the file's metadata only (regular, not a symlink, owned by the current
    /// user, readable, no group or world access); the content is not read.
    pub(super) fn check_key_file(&self) -> Result<()> {
        self.key_path()?.check_file()
    }

    fn key_path(&self) -> Result<key_path::KeyPath> {
        key_path::KeyPath::resolve(&self.private_key_file, self.policy_dir.as_ref())
    }

    /// Mint (or reuse) the installation token. The second value says whether it
    /// came from the cache. `rejected` is a token the provider just refused: a
    /// cached copy of it is replaced, while a token another process has since
    /// cached is reused.
    pub(super) fn installation_token(
        &self,
        selection: &Selection,
        rejected: Option<&str>,
    ) -> Result<(String, bool)> {
        let host = &selection.target.host;
        let comment_repo = (selection.operation == Operation::CommentWrite)
            .then_some(selection.target.repo.as_str());
        let cache = cache::Cache::open(host, self, comment_repo)?;
        let _lock = cache.lock()?;
        if let Some(token) = cache.read()
            && rejected != Some(token.as_str())
        {
            return Ok((token, true));
        }
        let pem = self.key_path()?.read()?;
        let now = jiff::Timestamp::now().as_second().max(0) as u64;
        let jwt = sign(self.app_id, &pem, now)?;
        drop(pem);
        let minted = exchange::mint(self, &jwt, &selection.profile, comment_repo)?;
        cache.write(&minted)?;
        Ok((minted.token, false))
    }
}

#[cfg(feature = "github-app")]
fn sign(app_id: u64, pem: &[u8], now: u64) -> Result<String> {
    crate::github_app_jwt::app_jwt(&app_id.to_string(), pem, now)
        .map_err(|_| Error::new("identity_app_key_unusable"))
}

/// Signing needs the off-by-default `github-app` feature, which keeps the crypto
/// backend out of every other dependent of this crate.
#[cfg(not(feature = "github-app"))]
fn sign(_app_id: u64, _pem: &[u8], _now: u64) -> Result<String> {
    Err(Error::with_detail(
        "identity_app_unsupported_build",
        "this build cannot mint GitHub App tokens; rebuild with the nils-common `github-app` feature".to_owned(),
    ))
}

fn is_unauthorized(error: &Error) -> bool {
    error
        .details
        .as_ref()
        .and_then(|details| details.pointer("/cause/http_status"))
        .and_then(serde_json::Value::as_u64)
        == Some(401)
}

impl LoadedPolicy {
    /// Authorize with the App's installation token. A cached token the provider
    /// rejects is replaced once; a freshly minted token that fails is not retried.
    pub(super) fn verify_app(
        &self,
        selection: &Selection,
        app: &GithubApp,
        gh: &OsStr,
    ) -> Result<(Authorization, ActorVerification)> {
        let (token, cached) = app.installation_token(selection, None)?;
        match self.verify_token(selection, gh, token.clone()) {
            Err(error) if cached && is_unauthorized(&error) => {
                let (fresh, _) = app.installation_token(selection, Some(&token))?;
                self.verify_token(selection, gh, fresh)
            }
            other => other,
        }
    }
}
