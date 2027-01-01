//! Conditional single-page GitHub reads. Authorization precedes lookup and
//! only the gated runner can request revalidation or admit a fresh retry.
use super::{BackendCall, BackendOutput, ForgeError, redact_tokens, schema};
use nils_common::forge_identity::{
    Authorization, provider_calls,
    responses::{ENTRY_LIMIT, Entry, Key, valid_etag},
};
use std::process::{Command, Output};

pub(crate) const MISS: &str = "github_conditional_miss";

pub(super) struct Request {
    key: Key,
    previous: Option<Entry>,
}

impl Request {
    pub(super) fn prepare(
        call: &BackendCall,
        auth: &Authorization,
        cmd: &mut Command,
    ) -> Option<Self> {
        if !call.revalidate {
            return None;
        }
        let args: Vec<_> = call
            .argv
            .iter()
            .map(|arg| arg.to_str())
            .collect::<Option<_>>()?;
        let (endpoint, projection) = representation(&args, &auth.selection.target.host)?;
        let key = Key::get(auth, endpoint, projection)?;
        let previous = key.load();
        cmd.arg("--include");
        if let Some(entry) = &previous {
            cmd.arg("-H")
                .arg(format!("If-None-Match: {}", entry.etag()));
        }
        Some(Self { key, previous })
    }

    pub(super) fn finish(
        self,
        auth: &Authorization,
        output: &mut Output,
    ) -> Result<Option<BackendOutput>, ForgeError> {
        let Some(response) = included(&output.stdout) else {
            if output.status.success() && output.stdout.starts_with(b"HTTP/") {
                auth.finish(false, None)
                    .map_err(|e| ForgeError::validation(schema(), e.code, e.to_string(), None))?;
                return Err(miss());
            }
            return Ok(None);
        };
        if response.status == 304 {
            provider_calls::record_not_modified();
            auth.finish_not_modified()
                .map_err(|e| ForgeError::validation(schema(), e.code, e.to_string(), None))?;
            // gh 2.108 exits 1 for 304, including an empty-input jq diagnostic.
            let expected_exit = match output.status.code() {
                Some(0) => output.stderr.is_empty(),
                Some(1) => matches!(
                    output.stderr.as_slice(),
                    b"gh: HTTP 304\n" | b"unexpected end of JSON input\n"
                ),
                _ => false,
            };
            if expected_exit
                && response.body.is_empty()
                && let Some(entry) = self.previous
                && response.etag.map(opaque_tag) == Some(opaque_tag(entry.etag()))
            {
                return Ok(Some(BackendOutput {
                    stdout: entry.into_body(),
                    stderr: String::new(),
                    status_success: true,
                    exit_code: 0,
                }));
            }
            return Err(miss());
        }
        if response.status == 200
            && output.status.success()
            && let Some(tag) = response.etag
            && !response.body.is_empty()
            && response.body.len() as u64 <= ENTRY_LIMIT
            && !tag.contains("[REDACTED]")
            && !response
                .body
                .to_ascii_lowercase()
                .contains("authorization:")
            && !tag.to_ascii_lowercase().contains("authorization:")
            && !response.body.contains("[REDACTED]")
            && redact_tokens(response.body) == response.body
            && redact_tokens(tag) == tag
        {
            self.key.save(tag, response.body);
        }
        output.stdout = response.body.as_bytes().to_vec();
        Ok(None)
    }
}

// If-None-Match compares opaque tags weakly. GitHub can omit the weak
// prefix on the 304 even when the original response included it.
fn opaque_tag(tag: &str) -> &str {
    tag.strip_prefix("W/").unwrap_or(tag)
}

fn miss() -> ForgeError {
    ForgeError::unavailable(
        schema(),
        MISS,
        "conditional response requires a fresh read",
        None,
    )
}

// Accept only ordinary GET shapes. Fields, headers, pagination, custom
// methods and input streams are intentionally outside this representation.
fn representation<'a>(args: &[&'a str], host: &'a str) -> Option<(&'a str, &'a str)> {
    let args = args.strip_prefix(&["api"])?;
    let args = args.strip_prefix(&["--hostname", host]).unwrap_or(args);
    let (path, projection) = match args {
        [path] => (*path, ""),
        [path, "--jq", filter] if !filter.is_empty() => (*path, *filter),
        _ => return None,
    };
    path.starts_with("repos/").then_some((path, projection))
}

struct Response<'a> {
    status: u16,
    etag: Option<&'a str>,
    body: &'a str,
}

fn included(bytes: &[u8]) -> Option<Response<'_>> {
    let text = std::str::from_utf8(bytes).ok()?.strip_prefix("HTTP/")?;
    let (status_line, mut remaining) = text.split_once('\n')?;
    let status = status_line.split_ascii_whitespace().nth(1)?.parse().ok()?;
    let mut etag = None;
    let mut valid = true;
    let body = loop {
        let (line, next) = remaining.split_once('\n')?;
        let line = line.trim_end_matches('\r');
        if line.is_empty() {
            break next;
        }
        match line.split_once(':') {
            Some((name, value)) if name.eq_ignore_ascii_case("etag") => {
                let value = value.trim();
                valid &= valid_etag(value) && etag.replace(value).is_none();
            }
            Some(_) => {}
            None => valid = false,
        }
        remaining = next;
    };
    if !valid {
        etag = None;
    }
    Some(Response { status, etag, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn only_single_gets_have_a_replayable_representation() {
        let host = "example.invalid:8443";
        let url = "repos/owner/repo/pulls/1/files?page=2";
        assert_eq!(
            representation(&["api", "--hostname", host, url, "--jq", ".name"], host),
            Some((url, ".name"))
        );
        for args in [
            &["api", "graphql"][..],
            &["api", url, "--paginate"],
            &["api", url, "-X", "POST"],
            &["api", url, "-f", "field=value"],
            &["api", "--hostname", "other.invalid", url],
            &["api", url, "-H", "Accept: text/plain"],
        ] {
            assert!(representation(args, host).is_none());
        }
    }

    #[test]
    fn only_one_well_formed_validator_can_be_used() {
        for tag in [
            "plain",
            "W/unquoted",
            "\"a\"\r\nX: value",
            "\"a\", \"b\"",
            "\"\"",
        ] {
            assert!(!valid_etag(tag));
        }
        assert!(valid_etag("W/\"review\""));
        let response = included(b"HTTP/2 304\nETag: \"one\"\r\nETag: \"two\"\r\n\r\n").unwrap();
        assert!(response.etag.is_none());
    }
}
