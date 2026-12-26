use serde::Deserialize;
use toml::Value;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Deserialize)]
pub enum Language {
    #[default]
    #[serde(rename = "any")]
    Any,
    #[serde(rename = "en")]
    English,
    #[serde(rename = "zh-Hant")]
    Han,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct LanguageRule {
    #[serde(rename = "match")]
    selector: String,
    language: Language,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LanguageCheck {
    enabled: bool,
    default: Language,
    rules: Vec<LanguageRule>,
}

impl LanguageCheck {
    pub(super) fn parse(value: &Value, warnings: &mut Vec<String>) -> Self {
        let mut policy = Self::default();
        let Some(table) = value.as_table() else {
            warnings.push("invalid-config-value:language_check:not_a_table".into());
            return policy;
        };
        for (key, value) in table {
            match key.as_str() {
                "enabled" => {
                    if let Some(enabled) = value.as_bool() {
                        policy.enabled = enabled;
                        continue;
                    }
                }
                "default" => {
                    if let Ok(language) = value.clone().try_into() {
                        policy.default = language;
                        continue;
                    }
                }
                "rules" => {
                    if let Some(rules) = value.as_array() {
                        for (index, rule) in rules.iter().enumerate() {
                            match rule.clone().try_into::<LanguageRule>() {
                                Ok(rule) if valid_selector(&rule.selector) => {
                                    policy.rules.push(rule)
                                }
                                _ => warnings.push(format!(
                                    "invalid-config-value:language_check.rules[{index}]"
                                )),
                            }
                        }
                        continue;
                    }
                }
                _ => {
                    warnings.push(format!("unknown-config-key:language_check.{key}"));
                    continue;
                }
            }
            warnings.push(format!("invalid-config-value:language_check.{key}"));
        }
        policy
    }

    /// Return the winning selector and restriction. An explicit any wins too.
    pub fn resolve(&self, repo: &str) -> Option<(&str, Language)> {
        if !self.enabled {
            return None;
        }
        let owner = repo.split_once('/').map(|(owner, _)| owner);
        let rule = self.rules.iter().find(|r| r.selector == repo).or_else(|| {
            self.rules
                .iter()
                .find(|r| owner.is_some() && r.selector.strip_suffix("/*") == owner)
        });
        let (selector, language) = rule.map_or(("default", self.default), |r| {
            (r.selector.as_str(), r.language)
        });
        (language != Language::Any).then_some((selector, language))
    }
}

pub(super) fn valid_selector(selector: &str) -> bool {
    !selector.chars().any(char::is_whitespace)
        && selector.split('/').all(|part| !part.is_empty())
        && (!selector.contains('*')
            || selector
                .split_once('/')
                .is_some_and(|(owner, rest)| !owner.contains('*') && rest == "*"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{ForgeConfig, parse_global};
    use pretty_assertions::assert_eq;

    fn global(text: &str) -> ForgeConfig {
        parse_global(&toml::from_str(&format!("[language_check]\n{text}")).unwrap())
    }

    #[test]
    fn specificity_is_independent_of_order_and_checkout() {
        let exact = "[[language_check.rules]]\nmatch='org/docs'\nlanguage='zh-Hant'";
        let wildcard = "[[language_check.rules]]\nmatch='org/*'\nlanguage='en'";
        for rules in [
            format!("{exact}\n{wildcard}"),
            format!("{wildcard}\n{exact}"),
        ] {
            let config = global(&format!(
                "enabled=true\ndefault='zh-Hant'\n{rules}\n[[language_check.rules]]\nmatch='org/free'\nlanguage='any'"
            ));
            assert_eq!(config.warnings, Vec::<String>::new());
            let repo = ForgeConfig::parse_content("[language_check]\nenabled=false").unwrap();
            let policy = config.overlaid_by(repo).language_check;
            assert_eq!(
                policy.resolve("org/docs"),
                Some(("org/docs", Language::Han))
            );
            assert_eq!(
                policy.resolve("org/app"),
                Some(("org/*", Language::English))
            );
            assert_eq!(policy.resolve("org/free"), None);
            assert_eq!(policy.resolve("org2/app"), Some(("default", Language::Han)));
        }
    }

    #[test]
    fn inactive_unmatched_and_invalid() {
        for text in [
            "default='en'",
            "enabled=false\ndefault='en'",
            "enabled=true",
        ] {
            assert_eq!(global(text).language_check.resolve("org/app"), None);
        }
        let config = global(
            "enabled=true\ndefault='en'\n[[language_check.rules]]\nmatch='org/*'\nlanguage='invalid'",
        );
        assert_eq!(
            config.warnings,
            ["invalid-config-value:language_check.rules[0]"]
        );
        assert_eq!(
            config.language_check.resolve("org/app"),
            Some(("default", Language::English))
        );
    }
}
