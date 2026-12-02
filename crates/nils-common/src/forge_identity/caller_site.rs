//! Optional caller label recorded with every identity audit record.
//!
//! The label names the background job or site that asked for a provider call so
//! usage can be grouped by caller and principal. It is metadata only: a short
//! `[a-z0-9._:-]` token, never a credential.
use std::sync::Mutex;

pub const CALLER_SITE_ENV: &str = "FORGE_CALLER_SITE";
pub const MAX_LEN: usize = 64;

static CURRENT: Mutex<Option<String>> = Mutex::new(None);
static COMMAND: Mutex<Option<String>> = Mutex::new(None);

/// Set the parsed command path for subsequent audit records.
pub fn set_command(command: Option<String>) {
    *COMMAND.lock().unwrap_or_else(|e| e.into_inner()) = command;
}

pub(super) fn command() -> Option<String> {
    COMMAND.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// True for a non-empty token of at most [`MAX_LEN`] bytes drawn from `[a-z0-9._:-]`.
pub fn valid(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= MAX_LEN
        && label
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b':' | b'-'))
}

/// Select the label for this process: the flag wins over the environment value.
/// An empty environment value counts as unset; any other invalid value is refused.
pub fn resolve(flag: Option<&str>, env: Option<&str>) -> Result<Option<String>, &'static str> {
    let chosen = match flag {
        Some(label) => Some(label),
        None => env.filter(|label| !label.is_empty()),
    };
    match chosen {
        Some(label) if !valid(label) => Err("caller_site_invalid"),
        other => Ok(other.map(str::to_owned)),
    }
}

/// Set the label that subsequent audit records carry.
pub fn set(label: Option<String>) {
    *CURRENT.lock().unwrap_or_else(|e| e.into_inner()) = label;
}

pub(super) fn current() -> Option<String> {
    CURRENT.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn valid_accepts_short_lowercase_tokens_only() {
        for ok in ["nightly-sync", "a.b_c:d-1", &"a".repeat(MAX_LEN)] {
            assert!(valid(ok), "{ok}");
        }
        for bad in [
            "",
            "Upper",
            "has space",
            "a/b",
            "a=b",
            "é",
            &"a".repeat(MAX_LEN + 1),
        ] {
            assert!(!valid(bad), "{bad}");
        }
    }

    #[test]
    fn resolve_prefers_flag_over_env_and_refuses_invalid() {
        assert_eq!(resolve(Some("flag"), Some("env")), Ok(Some("flag".into())));
        assert_eq!(resolve(None, Some("env")), Ok(Some("env".into())));
        assert_eq!(resolve(None, Some("")), Ok(None));
        assert_eq!(resolve(None, None), Ok(None));
        assert_eq!(
            resolve(Some("BAD"), Some("env")),
            Err("caller_site_invalid")
        );
        assert_eq!(resolve(None, Some("BAD")), Err("caller_site_invalid"));
        assert_eq!(resolve(Some("ok"), Some("BAD")), Ok(Some("ok".into())));
    }
}
