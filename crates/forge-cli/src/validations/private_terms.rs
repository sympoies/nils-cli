//! Refuse private names in text that a public repository would publish.
use super::language_check::validated_reason;
use crate::cli::{BINARY, PrivateTermsArgs};
use crate::config::{ForgeConfig, PrivateTerms};
use crate::error::ForgeError;
use crate::provider::{Provider, ProviderContext};
use nils_common::cli_contract::schema_version_for;

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
struct Match<'a> {
    field: &'a str,
    line: usize,
    term: &'a str,
}

/// Check the authored `fields` of one provider write against the user-global
/// `[private_terms]` policy. Call it before the first provider call. A match
/// stops the write unless the arguments carry an override reason; an override
/// prints a warning and, when `record` is set, appends a private audit event.
pub fn check_write(
    ctx: &ProviderContext,
    fields: &[(&str, &str)],
    args: &PrivateTermsArgs,
    command: &str,
    record: bool,
) -> Result<(), ForgeError> {
    let reason = args
        .allow_private_terms
        .as_deref()
        .map(|reason| validated_reason("private_terms_reason_invalid", reason))
        .transpose()?;
    // The local provider is a store on this machine; nothing is published.
    if ctx.provider == Provider::Local {
        return Ok(());
    }
    let policy = match ForgeConfig::load_global().private_terms {
        PrivateTerms::Off => return Ok(()),
        PrivateTerms::Invalid => {
            return Err(ForgeError::validation(
                schema_version_for(BINARY, "error", 1),
                "private_terms_config_invalid",
                "cannot check private names. Verify that the user-global forge-cli config is \
                 readable and valid TOML. The [private_terms] section requires `terms` (non-blank \
                 strings) and accepts `private_repos` (`owner/repo` or `owner/*`) and \
                 `private_hosts` (host names)",
                None,
            ));
        }
        PrivateTerms::On(policy) => policy,
    };
    let repo = ctx.repo.as_deref().unwrap_or("an unresolved repository");
    if policy.is_private(&ctx.host, repo) {
        return Ok(());
    }
    let matches = find_matches(&policy.terms, fields);
    if matches.is_empty() {
        return Ok(());
    }
    let Some(reason) = reason else {
        return Err(refusal(repo, &matches));
    };
    if record {
        let mut terms: Vec<&str> = matches.iter().map(|found| found.term).collect();
        terms.sort_unstable();
        terms.dedup();
        nils_common::forge_identity::audit_guard_bypass(
            "private_terms_bypass",
            command,
            repo,
            &terms.join(", "),
            &reason,
        )
        .map_err(|error| {
            ForgeError::validation(
                schema_version_for(BINARY, "error", 1),
                error.code,
                error.to_string(),
                None,
            )
        })?;
    }
    eprintln!("warning: private_terms_allowed: {reason}");
    Ok(())
}

fn find_matches<'a>(terms: &'a [String], fields: &[(&'a str, &str)]) -> Vec<Match<'a>> {
    let mut matches = Vec::new();
    let names: Vec<_> = terms
        .iter()
        .map(|term| term.trim().to_lowercase())
        .collect();
    for (field, text) in fields {
        let text = text.to_lowercase();
        let mut offset = 0;
        for (index, line) in text.split_inclusive('\n').enumerate() {
            for (term, name) in terms.iter().zip(&names) {
                if contains_name(&text[offset..], name) {
                    matches.push(Match {
                        field,
                        line: index + 1,
                        term,
                    });
                }
            }
            offset += line.len();
        }
    }
    matches
}

/// Only start matches on the first line of this suffix. A term can continue
/// across a soft wrap, but a blank line ends the paragraph.
fn contains_name(text: &str, term: &str) -> bool {
    // Only ASCII letters and digits join words in scripts with word spacing.
    let joined = |a: Option<char>, b: Option<char>| {
        a.is_some_and(|c| c.is_ascii_alphanumeric()) && b.is_some_and(|c| c.is_ascii_alphanumeric())
    };
    let mut words = term.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    text.char_indices()
        .take_while(|&(_, c)| c != '\n')
        .any(|(start, _)| {
            let Some(mut after) = text[start..].strip_prefix(first) else {
                return false;
            };
            if joined(text[..start].chars().next_back(), first.chars().next()) {
                return false;
            }
            for word in words.clone() {
                let next = after.trim_start();
                let gap = &after[..after.len() - next.len()];
                if gap.is_empty() || gap.matches('\n').count() > 1 {
                    return false;
                }
                let Some(rest) = next.strip_prefix(word) else {
                    return false;
                };
                after = rest;
            }
            !joined(term.chars().next_back(), after.chars().next())
        })
}

fn refusal(repo: &str, matches: &[Match<'_>]) -> ForgeError {
    let found: Vec<String> = matches
        .iter()
        .map(|found| format!("{} line {}: \"{}\"", found.field, found.line, found.term))
        .collect();
    let fix = "use a generic description instead, or pass --allow-private-terms \"<reason>\" \
               if the match is a false positive";
    ForgeError::validation_with_details(
        schema_version_for(BINARY, "error", 1),
        "private_terms_present",
        format!(
            "{repo} is not listed as private, and the text names private terms ({}); {fix}",
            found.join("; ")
        ),
        serde_json::json!({ "repo": repo, "matches": matches, "fix": fix }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_match_whole_words_in_any_case_and_script() {
        let matches = |term: &str, line: &str| {
            !find_matches(&[term.to_string()], &[("body", line)]).is_empty()
        };
        for (term, line) in [
            ("h1", "run it on H1."),
            ("h1", "ssh h1-backup"),
            ("h1", "ch1 then h1"),
            ("Tail.example", "https://box.tail.example/x"),
            ("範例公司", "由範例公司提供"),
            ("acme/private", "see acme/private#4"),
        ] {
            assert!(matches(term, line), "{term} in {line}");
        }
        for (term, line) in [("h1", "sha1 h12 oh1"), ("acme/private", "acme/privateer")] {
            assert!(!matches(term, line), "{term} in {line}");
        }
    }
}
