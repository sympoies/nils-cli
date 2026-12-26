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
                "the [private_terms] section of the user-global forge-cli config is invalid, so \
                 private names cannot be checked; it needs `terms` (non-blank strings) and \
                 accepts `private_repos` (`owner/repo` or `owner/*`) and `private_hosts` (host \
                 names)",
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
    for (field, text) in fields {
        for (index, line) in text.lines().enumerate() {
            let line = line.to_lowercase();
            for term in terms {
                if contains_name(&line, &term.trim().to_lowercase()) {
                    matches.push(Match {
                        field,
                        line: index + 1,
                        term,
                    });
                }
            }
        }
    }
    matches
}

/// Whether `line` holds `term` as a whole name: a short host name must not
/// match inside a longer ASCII word. Scripts without word spacing have no such
/// edge, so only ASCII letters and digits count.
fn contains_name(line: &str, term: &str) -> bool {
    let joined = |a: Option<char>, b: Option<char>| {
        a.is_some_and(|c| c.is_ascii_alphanumeric()) && b.is_some_and(|c| c.is_ascii_alphanumeric())
    };
    line.char_indices().any(|(start, _)| {
        line[start..].strip_prefix(term).is_some_and(|after| {
            !joined(line[..start].chars().next_back(), term.chars().next())
                && !joined(term.chars().next_back(), after.chars().next())
        })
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
