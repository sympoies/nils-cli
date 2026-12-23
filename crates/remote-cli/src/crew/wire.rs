//! Response shapes of the crew service.
//!
//! The host list follows the service contract `crew.ssh-hosts.v1`. Only the
//! fields the wrapper uses are read. The optional `X-Crew-Ssh-Inventory-Pin`
//! header on the config response is still an assumption.

use reqwest::header::{CONTENT_TYPE, HeaderMap};
use serde::Deserialize;

use super::CREW_INVALID;
use super::client::Reply;
use crate::Failure;

const REVISION_HEADER: &str = "x-crew-ssh-revision";
const PIN_HEADER: &str = "x-crew-ssh-inventory-pin";
const MAX_TOKEN_LEN: usize = 128;

#[derive(Deserialize)]
struct HostsWire {
    sources: Sources,
    hosts: Vec<HostEntry>,
}

#[derive(Deserialize)]
struct Sources {
    inventory_pin: String,
}

#[derive(Deserialize)]
pub(super) struct HostEntry {
    pub name: String,
    pub from: String,
    pub host_key: KeyReference,
}

/// The host key crew vouches for: its type (`ssh-ed25519`) and its
/// `SHA256:<base64>` fingerprint. Not a key.
#[derive(Deserialize)]
pub(crate) struct KeyReference {
    #[serde(rename = "type")]
    pub key_type: String,
    pub fingerprint: String,
}

pub(super) struct Hosts {
    pub inventory_pin: String,
    pub entries: Vec<HostEntry>,
}

pub(super) struct Config {
    pub text: String,
    pub revision: String,
    pub inventory_pin: Option<String>,
}

pub(super) fn parse_hosts(reply: &Reply) -> Result<Hosts, Failure> {
    let wire: HostsWire = serde_json::from_slice(&reply.body).map_err(|_| CREW_INVALID)?;
    Ok(Hosts {
        inventory_pin: provenance_token(&wire.sources.inventory_pin)?,
        entries: wire.hosts,
    })
}

pub(super) fn parse_config(reply: Reply) -> Result<Config, Failure> {
    let is_text = reply
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .split(';')
                .next()
                .is_some_and(|mime| mime.trim().eq_ignore_ascii_case("text/plain"))
        });
    if !is_text {
        return Err(CREW_INVALID);
    }
    let revision = header_token(&reply.headers, REVISION_HEADER)?.ok_or(CREW_INVALID)?;
    let inventory_pin = header_token(&reply.headers, PIN_HEADER)?;
    let text = String::from_utf8(reply.body).map_err(|_| CREW_INVALID)?;
    Ok(Config {
        text,
        revision,
        inventory_pin,
    })
}

fn header_token(headers: &HeaderMap, name: &str) -> Result<Option<String>, Failure> {
    headers
        .get(name)
        .map(|value| {
            value
                .to_str()
                .map_err(|_| CREW_INVALID)
                .and_then(provenance_token)
        })
        .transpose()
}

/// Provenance values are echoed to the operator, so keep them to a short run
/// of printable, non-space ASCII.
fn provenance_token(value: &str) -> Result<String, Failure> {
    let ok = !value.is_empty()
        && value.len() <= MAX_TOKEN_LEN
        && value.bytes().all(|b| b.is_ascii_graphic());
    if ok {
        Ok(value.to_string())
    } else {
        Err(CREW_INVALID)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reqwest::header::HeaderValue;

    fn reply(body: &str, headers: &[(&'static str, &str)]) -> Reply {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, HeaderValue::from_str(value).unwrap());
        }
        Reply {
            headers: map,
            body: body.as_bytes().to_vec(),
        }
    }

    #[test]
    fn provenance_tokens_are_short_printable_and_non_empty() {
        assert!(provenance_token("rev-1").is_ok());
        for bad in ["", "a b", "a\tb", "é", &"x".repeat(MAX_TOKEN_LEN + 1)] {
            assert!(provenance_token(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn config_requires_text_plain_and_revision() {
        let ok = [
            ("content-type", "Text/Plain; charset=utf-8"),
            (REVISION_HEADER, "r1"),
        ];
        assert_eq!(parse_config(reply("Host a\n", &ok)).unwrap().revision, "r1");
        let json = [
            ("content-type", "application/json"),
            (REVISION_HEADER, "r1"),
        ];
        assert!(parse_config(reply("Host a\n", &json)).is_err());
        let no_rev = [("content-type", "text/plain")];
        assert!(parse_config(reply("Host a\n", &no_rev)).is_err());
    }

    #[test]
    fn hosts_require_a_non_empty_inventory_pin() {
        let good = r#"{"sources":{"inventory_pin":"p"},"hosts":[]}"#;
        assert!(parse_hosts(&reply(good, &[])).is_ok());
        for bad in [
            r#"{"sources":{"inventory_pin":""},"hosts":[]}"#,
            r#"{"sources":{},"hosts":[]}"#,
            r#"{"hosts":[]}"#,
            r#"{"sources":{"inventory_pin":"p"}}"#,
            r#"{"inventory_pin":"p","hosts":[]}"#,
            "[]",
        ] {
            assert!(parse_hosts(&reply(bad, &[])).is_err(), "{bad}");
        }
    }
}
