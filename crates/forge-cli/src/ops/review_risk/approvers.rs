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

    pub(crate) fn permits(&self, tier: RiskTier, author: &str) -> bool {
        let mut selectors = self.high_approvers.iter().chain(
            self.medium_approvers
                .iter()
                .filter(|_| tier != RiskTier::High),
        );
        let binding = std::cell::OnceCell::new();
        selectors.any(|s| {
            if let Some(login) = s.strip_prefix("login:") {
                return login.eq_ignore_ascii_case(author);
            }
            let Some(actor) = binding.get_or_init(|| session::current().ok()) else {
                return false;
            };
            if let Some(role) = s.strip_prefix("role:") {
                actor.attested_role.as_deref() == Some(role)
            } else {
                session_digest(&actor.session_id).is_ok_and(|digest| &digest == s)
            }
        })
    }
}
