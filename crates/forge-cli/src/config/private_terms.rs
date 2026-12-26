//! `[private_terms]`: names that must not reach a public repository.
use super::language_check::valid_selector;
use serde::Deserialize;
use toml::Value;

/// The user-global policy. `Invalid` is kept apart from `Off` so a typo in the
/// section stops writes instead of silently disabling the guard.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum PrivateTerms {
    #[default]
    Off,
    Invalid,
    On(PrivateTermsPolicy),
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrivateTermsPolicy {
    /// Refused names, matched without regard to case.
    pub terms: Vec<String>,
    /// `owner/repo` or `owner/*` on any host.
    #[serde(default)]
    private_repos: Vec<String>,
    /// Exact forge hosts that publish nothing, such as a company GitLab.
    /// Every repository that neither list covers counts as public.
    #[serde(default)]
    private_hosts: Vec<String>,
}

impl PrivateTerms {
    pub(super) fn parse(value: &Value, warnings: &mut Vec<String>) -> Self {
        match value.clone().try_into::<PrivateTermsPolicy>() {
            Ok(policy)
                if policy.terms.iter().all(|term| !term.trim().is_empty())
                    && policy.private_repos.iter().all(|repo| valid_selector(repo))
                    && policy.private_hosts.iter().all(|host| valid_host(host)) =>
            {
                Self::On(policy)
            }
            _ => {
                warnings.push("invalid-config-value:private_terms".into());
                Self::Invalid
            }
        }
    }
}

impl PrivateTermsPolicy {
    pub fn is_private(&self, host: &str, repo: &str) -> bool {
        if self
            .private_hosts
            .iter()
            .any(|h| h.eq_ignore_ascii_case(host))
        {
            return true;
        }
        let owner = repo.split_once('/').map(|(owner, _)| owner);
        self.private_repos.iter().any(|selector| {
            selector == repo || (owner.is_some() && selector.strip_suffix("/*") == owner)
        })
    }
}

/// A bare authority: a URL or a wildcard would never equal a detected host.
fn valid_host(host: &str) -> bool {
    !host.is_empty() && !host.contains(|c: char| c.is_whitespace() || c == '/' || c == '*')
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ForgeConfig, parse_global};
    use pretty_assertions::assert_eq;

    fn global(text: &str) -> PrivateTerms {
        parse_global(&toml::from_str(&format!("[private_terms]\n{text}")).unwrap()).private_terms
    }

    #[test]
    fn a_malformed_section_is_invalid_rather_than_off() {
        for text in [
            "terms=['  ']",
            "terms='host-a'",
            "private_repos=['acme/*']",
            "terms=['host-a']\nprivate_repos=['*/widgets']",
            "terms=['host-a']\nprivate_repo=['acme/*']",
            "terms=['host-a']\nprivate_hosts=['https://gitlab.example.com']",
        ] {
            assert_eq!(global(text), PrivateTerms::Invalid, "{text}");
        }
    }

    #[test]
    fn a_checkout_cannot_set_or_clear_the_user_policy() {
        let text = "[private_terms]\nterms=[]\nprivate_repos=['acme/*']";
        let checkout = ForgeConfig::parse_content(text).unwrap();
        assert_eq!(checkout, ForgeConfig::default());
        let user = parse_global(&toml::from_str("[private_terms]\nterms=['host-a']").unwrap());
        let expected = user.private_terms.clone();
        assert_eq!(user.overlaid_by(checkout).private_terms, expected);
    }
}
