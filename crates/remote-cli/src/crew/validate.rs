//! Fail-closed validation of crew-served ssh config and host-key references.
//!
//! The directive allowlist and the `Host` pattern alphabet are assumptions
//! pending the crew owner's answers (see the S1 pull request). Crew's own
//! `Host *` directives (BatchMode, StrictHostKeyChecking, UpdateHostKeys,
//! forwarding, ConnectTimeout) are allowed: crew owns them. The wrapper owns
//! `UserKnownHostsFile` and `GlobalKnownHostsFile`, so crew config must not
//! set them, nor anything that runs a local command or pulls in other files.

use super::{CONFIG_REJECTED, HOST_KEY_UNSUPPORTED};
use crate::Failure;

/// Lowercased directive names crew config may use. Anything else, including
/// `include`, `match`, `proxycommand`, `proxyjump`, `localcommand`,
/// `permitlocalcommand`, `knownhostscommand`, `userknownhostsfile` and
/// `globalknownhostsfile`, is rejected.
const ALLOWED: &[&str] = &[
    "host",
    "hostname",
    "user",
    "port",
    "addressfamily",
    "identityfile",
    "identitiesonly",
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

/// Check `text` against the allowlist and require that it gives `alias` a
/// `HostKeyAlias`.
pub(super) fn validate_config(text: &str, alias: &str) -> Result<(), Failure> {
    let blocks = parse(text)?;
    let matching = || {
        blocks
            .iter()
            .filter(|block| block.patterns.iter().any(|p| *p == alias || *p == "*"))
    };
    if !blocks.iter().any(|block| block.patterns.contains(&alias)) {
        return Err(CONFIG_REJECTED);
    }
    // ssh takes the first value it finds, in file order.
    let has_alias = matching()
        .flat_map(|block| &block.directives)
        .any(|(key, value)| key == "hostkeyalias" && !value.is_empty());
    if has_alias {
        Ok(())
    } else {
        Err(CONFIG_REJECTED)
    }
}

fn parse(text: &str) -> Result<Vec<Block<'_>>, Failure> {
    // Directives before the first `Host` line apply to every host.
    let mut blocks = vec![Block {
        patterns: vec!["*"],
        directives: Vec::new(),
    }];
    for line in text.lines() {
        if line.chars().any(|c| c.is_control() && c != '\t') {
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
        if !ALLOWED.contains(&key.as_str()) || value.is_empty() {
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
/// would need ssh's full pattern semantics to evaluate safely.
fn valid_pattern(pattern: &str) -> bool {
    pattern == "*"
        || (!pattern.is_empty()
            && pattern.bytes().all(|b| {
                b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b':' | b'@')
            }))
}

/// `host_key` is a trust reference the wrapper verifies itself: a
/// `SHA256:<unpadded base64>` fingerprint of the host key (32 bytes, so 43
/// base64 characters). Full public keys and other digests are unsupported.
pub(super) fn validate_host_key(host_key: &str) -> Result<(), Failure> {
    let ok = host_key.strip_prefix("SHA256:").is_some_and(|digest| {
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
    use pretty_assertions::assert_eq;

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
    IdentityFile /etc/crew/id_ed25519
    HostKeyAlias web-1.crew
    HostKeyAlgorithms ssh-ed25519
";

    fn with(extra: &str) -> String {
        format!("{CREW_STYLE}{extra}\n")
    }

    #[test]
    fn crews_own_host_star_block_is_accepted() {
        assert_eq!(validate_config(CREW_STYLE, "web-1"), Ok(()));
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
        let text = "host web-1\n  hostkeyalias=a.crew\n  USER = deploy\n";
        assert_eq!(validate_config(text, "web-1"), Ok(()));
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
