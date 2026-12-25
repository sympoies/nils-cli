//! Fail-closed validation of crew-served ssh config and host-key references.
//!
//! The directive allowlist and the `Host` pattern alphabet are assumptions
//! pending the crew owner's answers (see the S1 pull request). Crew's own
//! `Host *` directives (BatchMode, StrictHostKeyChecking, UpdateHostKeys,
//! forwarding, ConnectTimeout) are allowed: crew owns them. The wrapper owns
//! `UserKnownHostsFile`, `GlobalKnownHostsFile`, `IdentityFile` and
//! `IdentitiesOnly`, so crew config must not set them, nor anything that runs
//! a local command or pulls in other files.
//!
//! The wrapper cannot override crew's values (ssh keeps the first value it
//! sees), so it requires crew's effective config to already be safe: batch
//! mode, strict host-key checking, no host-key updates and a bounded connect
//! timeout. The same first-value rule yields the destination, port and
//! `HostKeyAlias` the host key is scanned and pinned for.

use super::{CONFIG_REJECTED, HOST_KEY_UNSUPPORTED};
use crate::Failure;

/// Lowercased directive names crew config may use. Anything else, including
/// `include`, `match`, `proxycommand`, `proxyjump`, `localcommand`,
/// `permitlocalcommand`, `knownhostscommand`, `userknownhostsfile`,
/// `globalknownhostsfile`, `identityfile` and `identitiesonly`, is rejected.
const ALLOWED: &[&str] = &[
    "host",
    "hostname",
    "user",
    "port",
    "addressfamily",
    "preferredauthentications",
    "pubkeyauthentication",
    "passwordauthentication",
    "kbdinteractiveauthentication",
    "hostkeyalias",
    "hostkeyalgorithms",
    "batchmode",
    "stricthostkeychecking",
    "updatehostkeys",
    "connecttimeout",
    "serveraliveinterval",
    "serveralivecountmax",
    "forwardagent",
    "forwardx11",
    "forwardx11trusted",
    "clearallforwardings",
];

struct Block<'a> {
    patterns: Vec<&'a str>,
    directives: Vec<(String, &'a str)>,
}

/// What the wrapper needs from the effective config of one alias.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Settings {
    pub hostname: String,
    pub port: u16,
    /// May come from a `Host *` block: it is not necessarily per host.
    pub host_key_alias: String,
    pub connect_timeout: u32,
}

/// Check `text` against the allowlist and return the effective settings for
/// `alias`, refusing a config whose safety settings are not already in force.
pub(super) fn validate_config(text: &str, alias: &str) -> Result<Settings, Failure> {
    let blocks = parse(text)?;
    if !blocks.iter().any(|block| block.patterns.contains(&alias)) {
        return Err(CONFIG_REJECTED);
    }
    // ssh takes the first value it finds, in file order.
    let effective = |name: &str| {
        blocks
            .iter()
            .filter(|block| block.patterns.iter().any(|p| *p == alias || *p == "*"))
            .flat_map(|block| &block.directives)
            .find(|(key, _)| key == name)
            .map(|(_, value)| *value)
    };
    let is = |name: &str, yes: bool| {
        effective(name).is_some_and(|value| {
            let on = value.eq_ignore_ascii_case("yes") || value.eq_ignore_ascii_case("true");
            let off = value.eq_ignore_ascii_case("no") || value.eq_ignore_ascii_case("false");
            if yes { on } else { off }
        })
    };
    if !(is("batchmode", true) && is("stricthostkeychecking", true) && is("updatehostkeys", false))
    {
        return Err(CONFIG_REJECTED);
    }
    let connect_timeout = effective("connecttimeout")
        .and_then(|value| value.parse::<u32>().ok())
        .filter(|secs| (1..=i32::MAX as u32).contains(secs))
        .ok_or(CONFIG_REJECTED)?;
    let port = match effective("port") {
        None => 22,
        Some(value) => value
            .parse::<u16>()
            .ok()
            .filter(|port| *port != 0)
            .ok_or(CONFIG_REJECTED)?,
    };
    let hostname = effective("hostname").unwrap_or(alias);
    let host_key_alias = effective("hostkeyalias").ok_or(CONFIG_REJECTED)?;
    if !(plain_name(hostname) && plain_name(host_key_alias)) {
        return Err(CONFIG_REJECTED);
    }
    Ok(Settings {
        hostname: hostname.to_string(),
        port,
        host_key_alias: host_key_alias.to_string(),
        connect_timeout,
    })
}

/// A route alias becomes the ssh destination, so it has to be a plain host
/// label: no `user@` part and nothing option-like.
pub(super) fn plain_alias(alias: &str) -> bool {
    plain_name(alias) && !alias.starts_with('-') && !alias.contains(':')
}

/// A name that is safe as an ssh-keyscan destination and as the host field
/// of a known_hosts line: no token (`%h`), quote, comma, wildcard, marker
/// (`@`), hash (`|`) or whitespace.
pub(super) fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':'))
}

fn parse(text: &str) -> Result<Vec<Block<'_>>, Failure> {
    // Directives before the first `Host` line apply to every host.
    let mut blocks = vec![Block {
        patterns: vec!["*"],
        directives: Vec::new(),
    }];
    for line in text.lines() {
        // ssh separates words only at spaces and tabs. Any other whitespace
        // (for instance U+00A0) would be read by ssh as part of a word but
        // split here, so the validated block could differ from the one ssh
        // matches.
        if line
            .chars()
            .any(|c| (c.is_control() || c.is_whitespace()) && c != '\t' && c != ' ')
        {
            return Err(CONFIG_REJECTED);
        }
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let split = line
            .find(|c: char| c.is_whitespace() || c == '=')
            .unwrap_or(line.len());
        let key = line[..split].to_ascii_lowercase();
        let value = line[split..].trim_start();
        let value = value.strip_prefix('=').unwrap_or(value).trim();
        // ssh expands `${VAR}` in some paths, which would put the wrapper's
        // own environment into ssh diagnostics.
        if !ALLOWED.contains(&key.as_str()) || value.is_empty() || value.contains('$') {
            return Err(CONFIG_REJECTED);
        }
        if key == "host" {
            let patterns: Vec<&str> = value.split_whitespace().collect();
            if !patterns.iter().all(|p| valid_pattern(p)) {
                return Err(CONFIG_REJECTED);
            }
            blocks.push(Block {
                patterns,
                directives: Vec::new(),
            });
            continue;
        }
        // Crew's host-key verification is meaningless if ssh may skip it.
        if key == "stricthostkeychecking"
            && !(value.eq_ignore_ascii_case("yes") || value.eq_ignore_ascii_case("true"))
        {
            return Err(CONFIG_REJECTED);
        }
        blocks
            .last_mut()
            .expect("blocks starts non-empty")
            .directives
            .push((key, value));
    }
    Ok(blocks)
}

/// Literal names and a bare `*` only. Other wildcards, negation and quoting
/// would need ssh's full pattern semantics to evaluate safely. `@` is out
/// because ssh splits `user@` off the destination before matching `Host`.
fn valid_pattern(pattern: &str) -> bool {
    pattern == "*"
        || (!pattern.is_empty()
            && pattern
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':')))
}

/// The fingerprint is a trust reference the wrapper verifies itself:
/// `SHA256:<unpadded base64>` of the host key (32 bytes, so 43 base64
/// characters). Full public keys and other digests are unsupported.
pub(super) fn validate_host_key(fingerprint: &str) -> Result<(), Failure> {
    let ok = fingerprint.strip_prefix("SHA256:").is_some_and(|digest| {
        digest.len() == 43
            && digest
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
    });
    if ok {
        Ok(())
    } else {
        Err(HOST_KEY_UNSUPPORTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::{assert_eq, assert_ne};

    const CREW_STYLE: &str = "\
# crew-managed
Host *
    BatchMode yes
    StrictHostKeyChecking yes
    UpdateHostKeys no
    ForwardAgent no
    ClearAllForwardings yes
    ConnectTimeout 6

Host web-1
    HostName 192.0.2.10
    User deploy
    Port 22
    HostKeyAlias web-1.crew
    HostKeyAlgorithms ssh-ed25519
";

    fn with(extra: &str) -> String {
        format!("{CREW_STYLE}{extra}\n")
    }

    #[test]
    fn crews_own_host_star_block_is_accepted() {
        let settings = validate_config(CREW_STYLE, "web-1").unwrap();
        assert_eq!(
            settings,
            Settings {
                hostname: "192.0.2.10".into(),
                port: 22,
                host_key_alias: "web-1.crew".into(),
                connect_timeout: 6,
            }
        );
    }

    #[test]
    fn effective_values_follow_first_match_in_file_order() {
        // `Host *` comes first, so its Port, HostKeyAlias and ConnectTimeout
        // win over the alias block. HostName falls back to the alias.
        let text = "\
Host *
  BatchMode yes
  StrictHostKeyChecking yes
  UpdateHostKeys no
  ConnectTimeout 9
  Port 2200
  HostKeyAlias shared.crew
Host web-1
  Port 2222
  HostKeyAlias web-1.crew
  ConnectTimeout 1
";
        assert_eq!(
            validate_config(text, "web-1").unwrap(),
            Settings {
                hostname: "web-1".into(),
                port: 2200,
                host_key_alias: "shared.crew".into(),
                connect_timeout: 9,
            }
        );
    }

    #[test]
    fn crews_safety_settings_must_already_be_in_force() {
        for (from, to) in [
            ("    BatchMode yes\n", ""),
            ("BatchMode yes", "BatchMode no"),
            ("    StrictHostKeyChecking yes\n", ""),
            ("    UpdateHostKeys no\n", ""),
            ("UpdateHostKeys no", "UpdateHostKeys yes"),
            ("    ConnectTimeout 6\n", ""),
            ("ConnectTimeout 6", "ConnectTimeout 0"),
            ("ConnectTimeout 6", "ConnectTimeout soon"),
            ("Port 22\n", "Port 0\n"),
            ("Port 22\n", "Port 70000\n"),
        ] {
            let text = CREW_STYLE.replace(from, to);
            assert_ne!(text, CREW_STYLE, "{from:?} is not in the fixture");
            assert_eq!(
                validate_config(&text, "web-1"),
                Err(CONFIG_REJECTED),
                "{from:?} -> {to:?}"
            );
        }
        // An alias block that has the value is as good as `Host *`.
        let alias_only = "Host web-1\n  BatchMode yes\n  StrictHostKeyChecking yes\n  UpdateHostKeys no\n  ConnectTimeout 3\n  HostKeyAlias a\n";
        assert!(validate_config(alias_only, "web-1").is_ok());
    }

    #[test]
    fn whitespace_other_than_space_and_tab_is_rejected() {
        for separator in ['\u{a0}', '\u{2003}', '\u{3000}', '\u{85}', '\u{b}'] {
            let text = CREW_STYLE.replace("Host web-1", &format!("Host web-1{separator}other"));
            assert_eq!(validate_config(&text, "web-1"), Err(CONFIG_REJECTED));
        }
        let tabbed = CREW_STYLE.replace("Host web-1", "Host\tweb-1\tother");
        assert!(validate_config(&tabbed, "web-1").is_ok());
    }

    #[test]
    fn a_missing_host_key_alias_alone_is_rejected() {
        let text = CREW_STYLE.replace("    HostKeyAlias web-1.crew\n", "");
        assert_ne!(text, CREW_STYLE);
        assert_eq!(validate_config(&text, "web-1"), Err(CONFIG_REJECTED));
    }

    #[test]
    fn user_parts_and_environment_expansion_are_rejected() {
        for (from, to) in [
            ("Host web-1", "Host ops@web-1"),
            ("User deploy", "User ${HOME}"),
            ("User deploy", "User $HOME"),
        ] {
            let text = CREW_STYLE.replace(from, to);
            assert_eq!(
                validate_config(&text, "web-1"),
                Err(CONFIG_REJECTED),
                "{to}"
            );
            assert_eq!(
                validate_config(&text, "ops@web-1"),
                Err(CONFIG_REJECTED),
                "{to}"
            );
        }
    }

    #[test]
    fn route_aliases_must_be_plain_and_not_option_like() {
        for ok in ["web-1", "web_1.example", "a"] {
            assert!(plain_alias(ok), "{ok}");
        }
        for bad in ["", "-web", "ops@web", "a b", "a,b", "a*", "a/b", "a%h"] {
            assert!(!plain_alias(bad), "{bad}");
        }
    }

    #[test]
    fn destination_and_alias_must_be_plain_names() {
        for (from, to) in [
            ("HostName 192.0.2.10", "HostName %h.example"),
            ("HostName 192.0.2.10", "HostName a,b"),
            ("HostName 192.0.2.10", "HostName \"a\""),
            ("HostKeyAlias web-1.crew", "HostKeyAlias web-1.crew,*"),
            ("HostKeyAlias web-1.crew", "HostKeyAlias @revoked"),
            ("HostKeyAlias web-1.crew", "HostKeyAlias |1|x"),
            ("HostKeyAlias web-1.crew", "HostKeyAlias a!b"),
        ] {
            let text = CREW_STYLE.replace(from, to);
            assert_eq!(
                validate_config(&text, "web-1"),
                Err(CONFIG_REJECTED),
                "{to}"
            );
        }
    }

    #[test]
    fn forbidden_directives_are_rejected_in_any_spelling() {
        for line in [
            "Include /etc/ssh/extra",
            "include=/etc/ssh/extra",
            "Match exec \"true\"",
            "MATCH all",
            "LocalCommand id",
            "localcommand=id",
            "PermitLocalCommand yes",
            "KnownHostsCommand /bin/true",
            "ProxyCommand nc %h %p",
            "ProxyJump jump",
            "UserKnownHostsFile /dev/null",
            "uSeRkNoWnHoStSfIlE=/dev/null",
            "GlobalKnownHostsFile /etc/ssh/known",
            "IdentityFile /crew/id",
            "identitiesonly=yes",
            "Tag x",
            "StrictHostKeyChecking no",
            "StrictHostKeyChecking=accept-new",
        ] {
            assert_eq!(
                validate_config(&with(&format!("    {line}")), "web-1"),
                Err(CONFIG_REJECTED),
                "{line}"
            );
        }
    }

    #[test]
    fn key_equals_value_and_mixed_case_allowed_directives_parse() {
        let text = "host web-1\n  hostkeyalias=a.crew\n  USER = deploy\n  batchmode=YES\n  StrictHostKeyChecking = True\n  updatehostkeys=No\n  connecttimeout = 4\n";
        assert_eq!(validate_config(text, "web-1").unwrap().connect_timeout, 4);
    }

    #[test]
    fn host_key_alias_is_required_for_the_alias() {
        let missing = "Host *\n  BatchMode yes\nHost web-1\n  HostName h\n";
        assert_eq!(validate_config(missing, "web-1"), Err(CONFIG_REJECTED));
        // An alias set only for a different host does not count.
        let other = "Host web-2\n  HostKeyAlias w2\nHost web-1\n  HostName h\n";
        assert_eq!(validate_config(other, "web-1"), Err(CONFIG_REJECTED));
        // Nor does a config without any block for the alias.
        assert_eq!(validate_config(CREW_STYLE, "db-1"), Err(CONFIG_REJECTED));
    }

    #[test]
    fn unknown_directives_odd_patterns_and_control_bytes_are_rejected() {
        for text in [
            "Host web-1\n  HostKeyAlias a\n  SomethingNew yes\n",
            "Host web-*\n  HostKeyAlias a\n",
            "Host web-1 !web-2\n  HostKeyAlias a\n",
            "Host web-1\n  HostKeyAlias a\u{0}\n",
            "Host web-1\n  HostKeyAlias\n",
        ] {
            assert_eq!(
                validate_config(text, "web-1"),
                Err(CONFIG_REJECTED),
                "{text:?}"
            );
        }
    }

    #[test]
    fn host_key_must_be_a_sha256_fingerprint() {
        let fp = "SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8";
        assert_eq!(validate_host_key(fp), Ok(()));
        for bad in [
            "",
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA",
            "MD5:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff",
            "SHA256:short",
            "SHA256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8=",
            "sha256:nThbg6kXUpJWGl7E1IGOCspRomTxdCARLviKw6E5SY8",
        ] {
            assert_eq!(validate_host_key(bad), Err(HOST_KEY_UNSUPPORTED), "{bad}");
        }
    }
}
