use super::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    ApiRead,
    ApiWrite,
    CommentWrite,
    GitRead,
    GitPush,
    Commit,
}

#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Activation {
    #[default]
    Always,
    AssertedOnly,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub version: u32,
    /// Explicit self-hosted GitLab authorities. GitLab.com is recognized directly.
    #[serde(default)]
    pub gitlab_hosts: Vec<String>,
    #[serde(default)]
    pub activation: Activation,
    /// Only consulted when `activation = "asserted-only"` and no principal is asserted.
    #[serde(default)]
    pub unasserted_noninteractive: super::UnassertedMode,
    #[serde(default)]
    pub require_session_binding: bool,
    #[serde(default)]
    pub launch_rules: Vec<LaunchRule>,
    pub principals: BTreeMap<String, Principal>,
    pub profiles: BTreeMap<String, Profile>,
    pub credentials: BTreeMap<String, Credential>,
    #[serde(default)]
    pub rules: Vec<Rule>,
    #[serde(default)]
    pub review_handoff_publishers: BTreeMap<String, ReviewHandoffPublishers>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewHandoffPublishers {
    pub repository_id: String,
    #[serde(default)]
    pub require: bool,
    #[serde(default)]
    pub user_actor_ids: Vec<u64>,
    #[serde(default)]
    pub allow: Vec<ReviewHandoffPublisher>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(deny_unknown_fields)]
pub struct ReviewHandoffPublisher {
    pub actor_id: u64,
    pub app_id: u64,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LaunchRule {
    pub id: String,
    pub initiator: String,
    pub role: Option<String>,
    pub principal: String,
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Principal {
    pub profiles: Vec<String>,
    pub default_profile: Option<String>,
    #[serde(default)]
    pub default_repositories: Vec<String>,
    /// Another principal that serves this principal's `api_read` calls once, when the
    /// provider rate-limits the primary credential. Never used for writes.
    #[serde(default)]
    pub read_fallback: Option<String>,
}
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub expected_login: Option<String>,
    pub expected_app_id: Option<u64>,
    pub app_slug: Option<String>,
    pub credential: String,
    pub commit_name: String,
    pub commit_email: String,
    pub signing_fingerprint: String,
    pub operations: Vec<Operation>,
}
impl Credential {
    /// What the credential authenticates as, independent of the id it is declared under.
    fn identity(&self) -> String {
        match self {
            Credential::GlabSession { host } => format!("glab_session:{host}"),
            Credential::GhUser { user } => format!("gh_user:{user}"),
            Credential::Env { name } => format!("env:{name}"),
            Credential::GithubApp(app) => format!("github_app:{}:{}", app.host, app.app_id),
            Credential::Unsupported { kind } => format!("unsupported:{kind}"),
        }
    }
}
/// Deserialized by `policy_parse`, which keeps a kind this version does not know as
/// `Unsupported` so that only selecting it fails.
#[derive(Debug, Clone)]
pub enum Credential {
    GlabSession {
        host: String,
    },
    GhUser {
        user: String,
    },
    Env {
        name: String,
    },
    GithubApp(super::GithubApp),
    /// A credential of a kind introduced after this version; refused when selected.
    Unsupported {
        kind: String,
    },
}
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub principal: String,
    pub profile: String,
    pub repo: Option<String>,
    pub org: Option<String>,
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub repositories: Vec<String>,
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Target {
    pub host: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub repo: String,
}
impl Target {
    pub fn new(host: &str, repo: &str) -> Result<Self> {
        let host = canonical_host(host)?;
        let parts: Vec<_> = repo.split('/').collect();
        if parts.len() != 2
            || parts
                .iter()
                .any(|p| !identifier(p) || *p == "." || *p == "..")
        {
            return Err(Error::new("identity_target_invalid"));
        }
        Ok(Self {
            host,
            repo: repo.to_ascii_lowercase(),
        })
    }
    /// Construct a GitLab target, whose project path may include nested groups.
    pub fn new_gitlab(host: &str, repo: &str) -> Result<Self> {
        let host = canonical_host(host)?;
        let parts: Vec<_> = repo.split('/').collect();
        if parts.len() < 2
            || parts
                .iter()
                .any(|p| !identifier(p) || *p == "." || *p == "..")
        {
            return Err(Error::new("identity_target_invalid"));
        }
        Ok(Self {
            host,
            repo: repo.to_ascii_lowercase(),
        })
    }
    /// Host-only scope for cross-repository API reads. Repository writes and Git
    /// operations still require a concrete repository through `new`.
    pub fn cross_repository(host: &str) -> Result<Self> {
        Ok(Self {
            host: canonical_host(host)?,
            repo: String::new(),
        })
    }
    /// Organization scope for organization-level API calls (such as webhooks).
    /// Unlike `cross_repository`, it may authorize writes, but only through an
    /// `org` rule for this organization: no repository rule, path rule, or
    /// principal default repository can match it.
    pub fn organization(host: &str, org: &str) -> Result<Self> {
        if !identifier(org) || org == "." || org == ".." {
            return Err(Error::new("identity_target_invalid"));
        }
        Ok(Self {
            host: canonical_host(host)?,
            repo: format!("{}/", org.to_ascii_lowercase()),
        })
    }
    /// Whether this is an organization scope made by `organization`.
    pub fn is_organization(&self) -> bool {
        self.repo.ends_with('/')
    }
    pub fn key(&self) -> String {
        if self.repo.is_empty() {
            self.host.clone()
        } else {
            format!("{}/{}", self.host, self.repo)
        }
    }
    pub fn org(&self) -> String {
        let mut parts: Vec<_> = self.repo.split('/').collect();
        parts.pop();
        format!("{}/{}", self.host, parts.join("/"))
    }
    pub fn from_key(key: &str) -> Result<Self> {
        let (host, repo) = key
            .split_once('/')
            .ok_or(Error::new("identity_target_invalid"))?;
        Self::new(host, repo)
    }
}
fn canonical_host(host: &str) -> Result<String> {
    if !host
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
        || host.is_empty()
        || host.starts_with('-')
    {
        return Err(Error::new("identity_target_invalid"));
    }
    Ok(crate::git::canonical_git_host(host))
}
pub(super) fn identifier(s: &str) -> bool {
    !crate::redact::token_secret_regex().is_match(s)
        && !s.is_empty()
        && s.len() <= 128
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}
impl Policy {
    /// Warning coverage spans principals. A provider declaration alone grants no scope.
    pub(super) fn declares_host(&self, host: &str) -> bool {
        // Policy keys declare hostnames. Keep the port on the actual request.
        let hostname = host.split_once(':').map_or(host, |(name, _)| name);
        let host = crate::git::canonical_git_host(hostname);
        let matches = |key: &str| key.split_once('/').is_some_and(|(name, _)| name == host);
        self.rules.iter().any(|rule| {
            rule.repo.as_deref().is_some_and(matches)
                || rule.org.as_deref().is_some_and(matches)
                || rule.repositories.iter().any(|key| matches(key))
        }) || self.principals.values().any(|principal| {
            principal
                .default_repositories
                .iter()
                .any(|key| matches(key))
        })
    }

    pub fn parse(text: &str) -> Result<Self> {
        let policy = super::policy_parse::parse(text)?;
        policy.validate()?;
        Ok(policy)
    }
    fn validate(&self) -> Result<()> {
        let invalid = || Error::new("identity_policy_invalid");
        if self.version != 1 {
            return Err(Error::new("identity_policy_version"));
        }
        if self
            .gitlab_hosts
            .iter()
            .any(|host| match Target::new_gitlab(host, "group/project") {
                Ok(target) => {
                    host != &host.to_ascii_lowercase()
                        || target.host != *host
                        || host == "github.com"
                        || host == "gitlab.com"
                }
                Err(_) => true,
            })
            || self.gitlab_hosts.iter().collect::<BTreeSet<_>>().len() != self.gitlab_hosts.len()
        {
            return Err(invalid());
        }
        for (key, publishers) in &self.review_handoff_publishers {
            let target = Target::from_key(key).map_err(|_| invalid())?;
            if target.key() != *key
                || target.host == "gitlab.com"
                || self.gitlab_hosts.contains(&target.host)
                || publishers.repository_id.is_empty()
                || publishers.repository_id.len() > 128
                || crate::redact::token_secret_regex().is_match(&publishers.repository_id)
                || (publishers.allow.is_empty() && publishers.user_actor_ids.is_empty())
                || publishers.user_actor_ids.contains(&0)
                || publishers
                    .user_actor_ids
                    .iter()
                    .collect::<BTreeSet<_>>()
                    .len()
                    != publishers.user_actor_ids.len()
                || publishers
                    .allow
                    .iter()
                    .any(|pair| pair.actor_id == 0 || pair.app_id == 0)
                || publishers.allow.iter().collect::<BTreeSet<_>>().len() != publishers.allow.len()
            {
                return Err(invalid());
            }
        }
        if self.principals.is_empty() || self.profiles.is_empty() || self.credentials.is_empty() {
            return Err(invalid());
        }
        for (id, credential) in &self.credentials {
            if !identifier(id) {
                return Err(invalid());
            }
            match credential {
                Credential::GlabSession { host } if !self.is_gitlab(host) => return Err(invalid()),
                Credential::GhUser { user } if !identifier(user) => return Err(invalid()),
                Credential::Env { name }
                    if name.is_empty()
                        || !name.bytes().enumerate().all(|(i, b)| {
                            b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit())
                        }) =>
                {
                    return Err(invalid());
                }
                Credential::GithubApp(app) => {
                    // GitLab is not a GitHub App host.
                    if app.host == "gitlab.com" || self.gitlab_hosts.contains(&app.host) {
                        return Err(invalid());
                    }
                    app.validate(id)?
                }
                _ => {}
            }
        }
        for (id, profile) in &self.profiles {
            let fingerprint = &profile.signing_fingerprint;
            if !identifier(id)
                || !self.credentials.contains_key(&profile.credential)
                || profile.operations.is_empty()
                || ![40, 64].contains(&fingerprint.len())
                || !fingerprint.bytes().all(|b| b.is_ascii_hexdigit())
                || crate::redact::token_secret_regex().is_match(&profile.commit_name)
                || crate::redact::token_secret_regex().is_match(&profile.commit_email)
                || profile.commit_name.trim().is_empty()
                || profile.commit_name.contains(['\n', '\r', '<', '>'])
                || !profile.commit_email.contains('@')
                || profile.commit_email.contains(['\n', '\r', ' ', '<', '>'])
            {
                return Err(invalid());
            }
            match (
                &profile.expected_login,
                profile.expected_app_id,
                &profile.app_slug,
            ) {
                (Some(login), None, None) if identifier(login) => {}
                (None, Some(id), Some(slug)) if id > 0 && identifier(slug) => {}
                _ => return Err(invalid()),
            }
            if profile.operations.contains(&Operation::CommentWrite)
                && !matches!(
                    self.credentials.get(&profile.credential),
                    Some(Credential::GithubApp(_))
                )
            {
                return Err(invalid());
            }
            // An App credential serves exactly its own App, and no operation it does not allow.
            if let Some(Credential::GithubApp(app)) = self.credentials.get(&profile.credential)
                && (profile.expected_app_id != Some(app.app_id)
                    || profile
                        .operations
                        .iter()
                        .any(|op| !app.operations.contains(op)))
            {
                return Err(invalid());
            }
        }
        for (id, principal) in &self.principals {
            if !identifier(id)
                || principal.profiles.is_empty()
                || principal
                    .profiles
                    .iter()
                    .any(|p| !self.profiles.contains_key(p))
                || principal
                    .default_profile
                    .as_ref()
                    .is_some_and(|p| !principal.profiles.contains(p))
                || principal.default_profile.is_some() == principal.default_repositories.is_empty()
            {
                return Err(invalid());
            }
            for repo in &principal.default_repositories {
                if self.target_from_key(repo)?.key() != *repo {
                    return Err(invalid());
                }
            }
        }
        self.validate_read_fallbacks()?;
        let mut launch_ids = BTreeSet::new();
        for rule in &self.launch_rules {
            if !identifier(&rule.id)
                || !launch_ids.insert(&rule.id)
                || !identifier(&rule.initiator)
                || rule.role.as_ref().is_some_and(|role| !identifier(role))
                || !self.principals.contains_key(&rule.principal)
            {
                return Err(invalid());
            }
        }
        let mut ids = BTreeSet::new();
        for rule in &self.rules {
            let Some(principal) = self.principals.get(&rule.principal) else {
                return Err(invalid());
            };
            if !identifier(&rule.id)
                || !ids.insert(&rule.id)
                || !principal.profiles.contains(&rule.profile)
                || [rule.repo.is_some(), rule.org.is_some(), rule.path.is_some()]
                    .iter()
                    .filter(|x| **x)
                    .count()
                    != 1
            {
                return Err(invalid());
            }
            if let Some(repo) = &rule.repo
                && self.target_from_key(repo)?.key() != *repo
            {
                return Err(invalid());
            }
            if let Some(org) = &rule.org {
                let probe = self.target_from_key(&format!("{org}/probe"))?;
                if probe.org() != *org {
                    return Err(invalid());
                }
            }
            if let Some(path) = &rule.path {
                if !path.is_absolute()
                    || rule.repositories.is_empty()
                    || !std::fs::canonicalize(path).is_ok_and(|canonical| canonical == *path)
                    || path
                        .components()
                        .any(|c| matches!(c, std::path::Component::ParentDir))
                {
                    return Err(invalid());
                }
            } else if !rule.repositories.is_empty() {
                return Err(invalid());
            }
            for repo in &rule.repositories {
                if self.target_from_key(repo)?.key() != *repo {
                    return Err(invalid());
                }
            }
        }
        Ok(())
    }
    pub fn is_gitlab(&self, host: &str) -> bool {
        host == "gitlab.com"
            || self
                .gitlab_hosts
                .iter()
                .any(|configured| configured == host)
    }

    fn target_from_key(&self, key: &str) -> Result<Target> {
        let (host, repo) = key
            .split_once('/')
            .ok_or(Error::new("identity_target_invalid"))?;
        if self.is_gitlab(host) {
            Target::new_gitlab(host, repo)
        } else {
            Target::new(host, repo)
        }
    }
    /// An App installation serves one account on one host. Refuse any other target, or a
    /// scope with no owner, before a provider call.
    fn check_credential_target(&self, profile: &Profile, target: &Target) -> Result<()> {
        if let Some(Credential::Unsupported { kind }) = self.credentials.get(&profile.credential) {
            return Err(Error::with_detail(
                "identity_credential_kind_unsupported",
                format!(
                    "credential `{}` has kind `{kind}`, which this version does not support; upgrade the toolchain or select another profile",
                    profile.credential
                ),
            ));
        }
        let credential = &self.credentials[&profile.credential];
        if let Credential::GlabSession { host } = credential {
            if host != &target.host || profile.expected_login.is_none() {
                return Err(Error::new("identity_credential_host_mismatch"));
            }
            return Ok(());
        }
        let Credential::GithubApp(app) = credential else {
            if self.is_gitlab(&target.host) {
                return Err(Error::new("identity_credential_host_mismatch"));
            }
            return Ok(());
        };
        if target.host != app.host {
            return Err(Error::new("identity_app_host_mismatch"));
        }
        match target.repo.split_once('/') {
            Some((owner, _)) if owner.eq_ignore_ascii_case(&app.owner) => Ok(()),
            _ => Err(Error::new("identity_app_owner_mismatch")),
        }?;
        app.check_key_file()
    }
    /// A fallback is one hop to a distinct credential: it must name another known
    /// principal that has no fallback of its own, and it must be able to serve at least
    /// one credential the primary does not use.
    fn validate_read_fallbacks(&self) -> Result<()> {
        let invalid = || Error::new("identity_policy_invalid");
        for (id, principal) in &self.principals {
            let Some(fallback_id) = &principal.read_fallback else {
                continue;
            };
            let Some(fallback) = self.principals.get(fallback_id) else {
                return Err(invalid());
            };
            if fallback_id == id || fallback.read_fallback.is_some() {
                return Err(invalid());
            }
            let credentials = |p: &Principal| -> BTreeSet<String> {
                p.profiles
                    .iter()
                    .filter_map(|profile| self.profiles.get(profile))
                    .filter_map(|profile| self.credentials.get(&profile.credential))
                    .map(Credential::identity)
                    .collect()
            };
            if credentials(fallback).is_subset(&credentials(principal)) {
                return Err(invalid());
            }
        }
        Ok(())
    }
    /// The selection a rate-limited `api_read` of `principal` may retry with once, or
    /// `None` when no fallback is configured, no rule covers the target for the fallback
    /// principal, or the fallback would use the primary's credential. The operation is
    /// always `ApiRead`.
    pub fn resolve_read_fallback(
        &self,
        principal: &str,
        target: &Target,
        managed_path: Option<&Path>,
    ) -> Option<Selection> {
        let fallback = self.principals.get(principal)?.read_fallback.as_deref()?;
        let primary = self
            .resolve(principal, target, managed_path, Operation::ApiRead)
            .ok()?;
        let selected = self
            .resolve(fallback, target, managed_path, Operation::ApiRead)
            .ok()?;
        let identity = |s: &Selection| {
            self.credentials
                .get(&s.profile.credential)
                .map(Credential::identity)
        };
        (identity(&primary)? != identity(&selected)?).then_some(selected)
    }
    pub(super) fn resolve_profile(
        &self,
        principal: &str,
        target: &Target,
        managed_path: Option<&Path>,
    ) -> Result<(String, String)> {
        let entry = self
            .principals
            .get(principal)
            .ok_or(Error::new("identity_principal_unknown"))?;
        if target.repo.is_empty() {
            let candidates: BTreeSet<_> = entry.profiles.iter().collect();
            if candidates.len() != 1 {
                return Err(Error::with_detail(
                    "identity_target_ambiguous",
                    format!(
                        "candidate profiles: {}; pass --repo owner/repo to apply repository rules, or set FORGE_IDENTITY_PRINCIPAL to a principal with exactly one profile",
                        candidates
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                ));
            }
            let profile_id = (*candidates.first().unwrap()).clone();
            let host_matches = |key: &str| {
                key.split_once('/')
                    .is_some_and(|(host, _)| host == target.host)
            };
            // Host-only reads ignore checkout scope, but a credential must stay
            // within authorities declared for this principal and profile.
            let host_declared = self.rules.iter().any(|rule| {
                rule.principal == principal
                    && rule.profile == profile_id
                    && (rule.repo.as_deref().is_some_and(host_matches)
                        || rule.org.as_deref().is_some_and(host_matches)
                        || rule.repositories.iter().any(|key| host_matches(key)))
            }) || (entry.default_profile.as_deref()
                == Some(profile_id.as_str())
                && entry
                    .default_repositories
                    .iter()
                    .any(|key| host_matches(key)));
            if !host_declared {
                return Err(Error::new("identity_repository_unknown"));
            }
            return Ok((profile_id, "principal-single-profile".to_owned()));
        }
        let key = target.key();
        let rules: Vec<_> = self
            .rules
            .iter()
            .filter(|r| r.principal == principal)
            .collect();
        let paths: Vec<_> = rules
            .iter()
            .copied()
            .filter(|r| {
                r.path
                    .as_ref()
                    .is_some_and(|p| managed_path.is_some_and(|m| m.starts_with(p)))
            })
            .collect();
        if paths.iter().any(|r| !r.repositories.contains(&key)) {
            return Err(Error::new("identity_path_conflict"));
        }
        let repos: Vec<_> = rules
            .iter()
            .copied()
            .filter(|r| r.repo.as_deref() == Some(&key))
            .collect();
        let orgs: Vec<_> = rules
            .iter()
            .copied()
            .filter(|r| r.org.as_deref() == Some(&target.org()))
            .collect();
        let chosen = [&repos, &orgs, &paths]
            .into_iter()
            .find(|group| !group.is_empty());
        let (profile_id, matched_rule) = if let Some(group) = chosen {
            if group.len() != 1 {
                return Err(Error::new("identity_rule_ambiguous"));
            }
            let rule = group[0];
            if paths.iter().any(|r| r.profile != rule.profile) {
                return Err(Error::new("identity_path_conflict"));
            }
            (rule.profile.clone(), rule.id.clone())
        } else {
            // An organization target with no organization rule is uncovered: the
            // organization is the identity owner, so repository defaults cannot
            // stand in for it.
            if target.is_organization() {
                return Err(Error::with_detail(
                    "identity_org_uncovered",
                    format!(
                        "no rule covers organization `{}`; add an organization rule for this principal, or pass --repo owner/repo",
                        target.org()
                    ),
                ));
            }
            if !entry.default_repositories.contains(&key) {
                return Err(Error::new("identity_repository_unknown"));
            }
            (
                entry
                    .default_profile
                    .clone()
                    .ok_or(Error::new("identity_repository_unknown"))?,
                "principal-default".to_string(),
            )
        };
        Ok((profile_id, matched_rule))
    }

    pub fn resolve(
        &self,
        principal: &str,
        target: &Target,
        managed_path: Option<&Path>,
        operation: Operation,
    ) -> Result<Selection> {
        if target.repo.is_empty() && operation != Operation::ApiRead {
            return Err(Error::new("identity_operation_denied"));
        }
        let (profile_id, matched_rule) = self.resolve_profile(principal, target, managed_path)?;
        let profile = self.profiles.get(&profile_id).unwrap().clone();
        // An App installation token is scoped to repositories, so an organization
        // target selects one only for reads: the organization is the owner the App
        // owner check binds to, and organization-level writes stay refused.
        if target.is_organization() && profile.app_slug.is_some() && operation != Operation::ApiRead
        {
            return Err(Error::new("identity_org_app_unsupported"));
        }
        if !profile.operations.contains(&operation) {
            return Err(Error::new("identity_operation_denied"));
        }
        self.check_credential_target(&profile, target)?;
        Ok(Selection {
            principal: principal.to_string(),
            target: target.clone(),
            operation,
            profile_id,
            matched_rule,
            profile,
            session_binding: None,
        })
    }
}
#[derive(Debug, Clone, Serialize)]
pub struct Selection {
    pub principal: String,
    pub target: Target,
    pub operation: Operation,
    pub profile_id: String,
    pub matched_rule: String,
    pub profile: Profile,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub session_binding: Option<super::session::SessionDecision>,
}
