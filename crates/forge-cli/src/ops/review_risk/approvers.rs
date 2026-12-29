//! This section is parsed only from the verified default-branch blob.
use super::*;
use crate::ops::{pr_review_handoff::session_digest, review_state::tier::RiskTier};
use nils_common::forge_identity::session;
use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Approvers {
    high_approvers: Vec<String>,
    medium_approvers: Vec<String>,
}

pub(crate) fn malformed() -> ForgeError {
    ForgeError::validation(
        nils_common::cli_contract::schema_version_for(crate::cli::BINARY, "error", 1),
        "review_loop_policy_invalid",
        "expected a valid [review_loop] with nonempty high_approvers and medium_approvers lists",
        None,
    )
}

fn valid_selector(selector: &str) -> bool {
    if let Some(login) = selector.strip_prefix("login:") {
        let name = login.strip_suffix("[bot]").unwrap_or(login);
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    } else if let Some(role) = selector.strip_prefix("role:") {
        session::LaunchContext {
            initiator: "operator".into(),
            role: Some(role.into()),
            attested_role: Some(role.into()),
        }
        .validate()
        .is_ok()
    } else {
        selector.strip_prefix("sha256:").is_some_and(|s| {
            s.len() == 64
                && s.bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        })
    }
}

impl Approvers {
    pub(crate) fn parse(bytes: &[u8]) -> Result<Option<Self>, ForgeError> {
        #[derive(Deserialize)]
        struct Config {
            review_loop: Option<Approvers>,
        }
        let source = std::str::from_utf8(bytes).map_err(|_| malformed())?;
        let config: Config = toml::from_str(source).map_err(|_| malformed())?;
        if let Some(section) = &config.review_loop {
            for list in [&section.high_approvers, &section.medium_approvers] {
                if list.is_empty() || !list.iter().all(|s| valid_selector(s)) {
                    return Err(malformed());
                }
            }
        }
        Ok(config.review_loop)
    }

    pub(crate) fn selectors(&self, tier: RiskTier) -> impl Iterator<Item = &str> {
        self.high_approvers
            .iter()
            .chain(
                self.medium_approvers
                    .iter()
                    .filter(move |_| tier != RiskTier::High),
            )
            .map(String::as_str)
    }

    pub(crate) fn actor(
        &self,
        tier: RiskTier,
        independent_login: Option<&str>,
        reviewer: Option<&str>,
    ) -> Option<(String, String)> {
        let binding = std::cell::OnceCell::new();
        self.selectors(tier).find_map(|selector| {
            let digest = if let Some(login) = selector.strip_prefix("login:") {
                if !login.eq_ignore_ascii_case(independent_login?) {
                    return None;
                }
                crate::ops::review_state::sha256_digest(login.to_ascii_lowercase().as_bytes())
            } else {
                let actor = binding.get_or_init(|| session::installed().ok()).as_ref()?;
                let digest = session_digest(&actor.session_id).ok()?;
                if reviewer == Some(&digest) {
                    return None;
                }
                let matches = match selector.strip_prefix("role:") {
                    Some(role) => actor.attested_role.as_deref() == Some(role),
                    None => selector == digest,
                };
                if !matches {
                    return None;
                }
                digest
            };
            Some((selector.into(), digest))
        })
    }
}
