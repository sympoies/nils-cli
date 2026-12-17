//! Operator-owned crew configuration.
//!
//! The variable names below are assumptions pending the crew owner's answer
//! (see the S1 pull request, "Open questions for the crew owner").

use std::ffi::OsString;
use std::fs::File;
use std::io::Read;
use std::net::IpAddr;
use std::path::Path;

use reqwest::Url;

use super::ENV_INVALID;
use crate::Failure;

const PREFIX: &str = "REMOTE_CLI_CREW_";

pub(super) const URL_VAR: &str = "REMOTE_CLI_CREW_URL";
pub(super) const FROM_VAR: &str = "REMOTE_CLI_CREW_FROM";
pub(super) const TOKEN_FILE_VAR: &str = "REMOTE_CLI_CREW_TOKEN_FILE";

const MAX_TOKEN_BYTES: u64 = 4096;

/// Validated crew base URL, `from` selector, and bearer token.
///
/// Deliberately not `Debug`: the token must never reach a log line.
pub struct CrewEnv {
    pub(super) base: Url,
    pub(super) from: String,
    pub(super) token: String,
}

impl CrewEnv {
    pub fn from_env() -> Result<Self, Failure> {
        Self::from_lookup(|name| std::env::var_os(name))
    }

    fn from_lookup(get: impl Fn(&str) -> Option<OsString>) -> Result<Self, Failure> {
        let text = |name: &str| get(name).and_then(|value| value.into_string().ok());
        let base = parse_base_url(&text(URL_VAR).ok_or(ENV_INVALID)?)?;
        let from = text(FROM_VAR).ok_or(ENV_INVALID)?;
        validate_from(&from)?;
        let token_file = get(TOKEN_FILE_VAR).ok_or(ENV_INVALID)?;
        let token = read_token(Path::new(&token_file))?;
        Ok(Self { base, from, token })
    }
}

/// Keep the operator's crew settings out of child processes: ssh expands
/// the environment in some diagnostics, and only the wrapper needs them.
pub(crate) fn scrub(command: &mut std::process::Command) {
    // Everything with the prefix is the operator's, not only the names read
    // here.
    for (name, _) in std::env::vars_os() {
        if name.as_encoded_bytes().starts_with(PREFIX.as_bytes()) {
            command.env_remove(name);
        }
    }
}

/// `from` is a selector, never access control, but it is still pinned to a
/// conservative alphabet so it needs no escaping in the query string.
pub(super) fn validate_from(from: &str) -> Result<(), Failure> {
    let ok = !from.is_empty()
        && from
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok { Ok(()) } else { Err(ENV_INVALID) }
}

fn parse_base_url(raw: &str) -> Result<Url, Failure> {
    let url = Url::parse(raw).map_err(|_| ENV_INVALID)?;
    let transport_ok = match url.scheme() {
        "https" => true,
        // Plain http is refused except toward loopback (local stub servers).
        "http" => url.host_str().is_some_and(|host| {
            host.eq_ignore_ascii_case("localhost")
                || host
                    .trim_matches(['[', ']'])
                    .parse::<IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        }),
        _ => false,
    };
    let clean = url.host().is_some()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if transport_ok && clean {
        Ok(url)
    } else {
        Err(ENV_INVALID)
    }
}

fn read_token(path: &Path) -> Result<String, Failure> {
    let mut raw = Vec::new();
    File::open(path)
        .and_then(|file| file.take(MAX_TOKEN_BYTES + 1).read_to_end(&mut raw))
        .map_err(|_| ENV_INVALID)?;
    let token = String::from_utf8(raw).map_err(|_| ENV_INVALID)?;
    let token = token.trim_end_matches(['\n', '\r']);
    let ok = !token.is_empty()
        && token.len() as u64 <= MAX_TOKEN_BYTES
        && token.bytes().all(|b| b.is_ascii_graphic());
    if ok {
        Ok(token.to_string())
    } else {
        Err(ENV_INVALID)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn from_accepts_only_the_selector_alphabet() {
        for ok in ["a", "agent-1", "A.b_c-9"] {
            assert!(validate_from(ok).is_ok(), "{ok}");
        }
        for bad in ["", " ", "a b", "a/b", "a&b=c", "a%20b", "a\n", "é"] {
            assert!(validate_from(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn base_url_requires_https_except_loopback_and_no_userinfo_or_query() {
        for ok in [
            "https://crew.example.test",
            "https://crew.example.test/prefix",
            "http://127.0.0.1:8080",
            "http://localhost:8080",
            "http://[::1]:8080",
        ] {
            assert!(parse_base_url(ok).is_ok(), "{ok}");
        }
        for bad in [
            "http://crew.example.test",
            "http://10.0.0.1",
            "ftp://crew.example.test",
            "https://user:pw@crew.example.test",
            "https://user@crew.example.test",
            "https://crew.example.test/?k=v",
            "https://crew.example.test/#frag",
            "not a url",
        ] {
            assert!(parse_base_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn token_file_is_trimmed_and_must_be_one_printable_token() {
        let dir = tempfile::tempdir().unwrap();
        let write = |body: &[u8]| {
            let path = dir.path().join("token");
            std::fs::write(&path, body).unwrap();
            path
        };
        assert_eq!(read_token(&write(b"abc123\n")).unwrap(), "abc123");
        for bad in [&b""[..], b"\n", b"two words", b"a\nb", b"\xff\xfe"] {
            assert!(read_token(&write(bad)).is_err(), "{bad:?}");
        }
        assert!(read_token(&dir.path().join("missing")).is_err());
    }
}
