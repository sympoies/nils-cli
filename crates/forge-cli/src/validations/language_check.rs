//! Local script checks for one title or body. Preserve original line numbers.
use crate::backend::redact_tokens;
use crate::cli::BINARY;
use crate::config::{ForgeConfig, Language};
use crate::error::ForgeError;
use nils_common::cli_contract::schema_version_for;
use nils_common::markdown::fence_marker;
use unicode_script::{Script, UnicodeScript};

/// Report the first conflicting line, including for a field-wide Han minority.
pub fn offending_line(language: Language, text: &str) -> Option<usize> {
    if language == Language::Any {
        return None;
    }
    let mut fence = None;
    let mut han = 0usize;
    let mut other = 0usize;
    let mut first_other = None;
    for (index, line) in text.lines().enumerate() {
        if let Some((marker, width)) = fence_marker(line) {
            match fence {
                None => fence = Some((marker, width)),
                Some((open, length)) if marker == open && width >= length => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_some() || line.trim_start().starts_with('>') {
            continue;
        }
        for ch in line.chars() {
            let script = ch.script();
            if language == Language::English {
                if matches!(
                    script,
                    Script::Han | Script::Hiragana | Script::Katakana | Script::Hangul
                ) {
                    return Some(index + 1);
                }
            } else if ch.is_alphabetic() {
                if script == Script::Han {
                    han += 1;
                } else {
                    other += 1;
                    first_other.get_or_insert(index + 1);
                }
            }
        }
    }
    if han > other { None } else { first_other }
}

/// Check the authored `fields` of one provider write against the user-global
/// language policy for `repo`. A mismatch stops the write unless `reason`
/// carries an intentional bypass; the validated reason is returned so the
/// caller can report it. `record` appends the private audit event.
pub fn check_write(
    repo: Option<&str>,
    fields: &[(&str, &str)],
    reason: Option<&str>,
    command: &str,
    record: bool,
) -> Result<Option<String>, ForgeError> {
    let reason = reason
        .map(|reason| validated_reason("language_mismatch_reason_invalid", reason))
        .transpose()?;
    let policy = ForgeConfig::load_global().language_check;
    let Some(repo) = repo else { return Ok(None) };
    let Some((rule, language)) = policy.resolve(repo) else {
        return Ok(None);
    };
    let found = fields
        .iter()
        .find_map(|(name, text)| offending_line(language, text).map(|line| (*name, *text, line)));
    let Some((field, text, line)) = found else {
        return Ok(None);
    };
    let Some(reason) = reason else {
        return Err(mismatch(repo, rule, language, field, text, line));
    };
    if record
        && let Err(error) = nils_common::forge_identity::audit_guard_bypass(
            "language_mismatch_bypass",
            command,
            repo,
            rule,
            &reason,
        )
    {
        return Err(ForgeError::validation(
            schema_version_for(BINARY, "error", 1),
            error.code,
            error.to_string(),
            None,
        ));
    }
    Ok(Some(reason))
}

/// The success-envelope warning that reports an intentional bypass.
pub fn bypass_warnings(reason: &Option<String>) -> Vec<String> {
    reason
        .iter()
        .map(|reason| format!("language_mismatch_allowed: {reason}"))
        .collect()
}

/// A usable guard-override reason; `kind` names the error of the calling guard.
pub(super) fn validated_reason(kind: &'static str, reason: &str) -> Result<String, ForgeError> {
    let reason = reason.trim();
    let invalid = |message: &str| {
        ForgeError::validation(schema_version_for(BINARY, "error", 1), kind, message, None)
    };
    if reason.is_empty() || reason.len() > 2000 {
        return Err(invalid("reason must contain 1 to 2000 bytes"));
    }
    if redact_tokens(reason) != reason {
        return Err(invalid("reason must not contain credentials"));
    }
    Ok(reason.to_owned())
}

fn mismatch(
    repo: &str,
    rule: &str,
    language: Language,
    field: &str,
    text: &str,
    line: usize,
) -> ForgeError {
    let expected = if language == Language::English {
        "en"
    } else {
        "zh-Hant"
    };
    let excerpt: String = redact_tokens(text.lines().nth(line - 1).unwrap_or_default().trim())
        .chars()
        .take(80)
        .collect();
    let fix = format!(
        "rewrite the {field} in {expected}, or pass --allow-language-mismatch \"<reason>\" \
         if the other language is intentional (i18n, quoted text)"
    );
    ForgeError::validation_with_details(
        schema_version_for(BINARY, "error", 1),
        "language_mismatch",
        format!(
            "{field} line {line} does not match {expected} required for {repo} by rule {rule}; {fix}"
        ),
        serde_json::json!({
            "repo": repo, "rule": rule, "language": expected, "field": field,
            "line": line, "excerpt": excerpt, "fix": fix,
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn english_checks_inline_and_final_lines_but_skips_fences_and_logs() {
        for sample in ["漢", "あ", "カ", "한", "𠀀", "`例`"] {
            assert_eq!(offending_line(Language::English, sample), Some(1));
        }
        let excluded = "  > 日誌\n````text\n漢\n```\n漢\n````\n~~~\n한\n~~~";
        assert_eq!(offending_line(Language::English, excluded), None);
        assert_eq!(
            offending_line(Language::English, &format!("{excluded}\r\n末")),
            Some(10)
        );
    }

    #[test]
    fn han_requires_a_strict_majority_across_eligible_letters() {
        for sample in [
            "中文a",
            "!!!123",
            "> ignored\n~~~\nonly code\n~~~",
            "文\n字a",
        ] {
            assert_eq!(offending_line(Language::Han, sample), None);
        }
        for sample in ["文\na", "文\nabc", "文\nかな"] {
            assert_eq!(offending_line(Language::Han, sample), Some(2));
        }
    }
}
