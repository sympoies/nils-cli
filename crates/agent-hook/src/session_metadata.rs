//! Bounded display labels shared by hook projection and session records.

/// Offer a per-event channel. The environment grants no authority.
pub const DISPLAY_CHANNEL: &str = "AGENT_HOOK_CLAUDE_DISPLAY";
pub const DISPLAY_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// Bind the helper's rendered event status to the exact managed target and
/// stdin bytes. The socket and kernel credentials identify the invocation.
pub fn display_result(id: &str, event: &[u8], status: i32) -> [u8; 36] {
    use sha2::{Digest, Sha256};
    let mut result = [0; 36];
    result[..4].copy_from_slice(&status.to_be_bytes());
    result[4..].copy_from_slice(
        &Sha256::new()
            .chain_update(id.as_bytes())
            .chain_update([0])
            .chain_update(event)
            .finalize(),
    );
    result
}

#[cfg(target_os = "linux")]
pub fn request_display(result: &[u8; 36]) -> Option<std::os::unix::net::UnixDatagram> {
    use nix::sys::socket::{ControlMessage, MsgFlags, sendmsg};
    use std::io::IoSlice;
    use std::os::fd::{AsFd, AsRawFd};
    use std::os::unix::net::UnixDatagram;

    let control = UnixDatagram::from(std::io::stderr().as_fd().try_clone_to_owned().ok()?);
    if !control.local_addr().ok()?.is_unnamed() || !control.peer_addr().ok()?.is_unnamed() {
        return None;
    }
    let peer =
        nix::sys::socket::getsockopt(&control, nix::sys::socket::sockopt::PeerCredentials).ok()?;
    if peer.pid() != nix::unistd::getppid().as_raw() {
        return None;
    }
    // This pair is created *after* exec and successful rendering. Only the
    // event process holds the read end. Never receive anything on stderr.
    let (reader, writer) = UnixDatagram::pair().ok()?;
    reader.set_read_timeout(Some(DISPLAY_TIMEOUT)).ok()?;
    sendmsg::<()>(
        control.as_raw_fd(),
        &[IoSlice::new(result)],
        &[ControlMessage::ScmRights(&[writer.as_raw_fd()])],
        MsgFlags::MSG_DONTWAIT | MsgFlags::MSG_NOSIGNAL,
        None,
    )
    .ok()?;
    Some(reader)
}

pub fn model_label(value: &str) -> Option<String> {
    let lower = value.to_ascii_lowercase();
    let bot_credential = value.split_once(':').is_some_and(|(prefix, suffix)| {
        prefix.len() >= 6
            && prefix.bytes().all(|byte| byte.is_ascii_digit())
            && suffix.len() >= 20
            && suffix
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-'))
    });
    if value.is_empty()
        || value.len() > 128
        || !value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:[]".contains(&b))
        || !value.as_bytes()[0].is_ascii_alphanumeric()
        || [
            "sk-",
            "sk_live_",
            "sk_test_",
            "pk_live_",
            "rk_live_",
            "pypi-",
            "ghp_",
            "gho_",
            "ghu_",
            "ghs_",
            "ghr_",
            "github_pat_",
            "glpat-",
            "hf_",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "xoxr-",
            "xoxs-",
            "eyj",
            "npm_",
            "akia",
            "aiza",
        ]
        .iter()
        .any(|prefix| lower.starts_with(prefix))
        || bot_credential
    {
        return None;
    }
    Some(value.to_string())
}

pub fn effort_label(value: &str) -> Option<String> {
    matches!(
        value,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra" | "auto"
    )
    .then(|| value.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    #[test]
    fn session_model_credentials_are_unknown() {
        for value in [
            "sk-example",
            "ghp_example",
            "gho_example",
            "ghu_example",
            "ghs_example",
            "ghr_example",
            "xoxp-example",
            "xoxa-example",
            "eyJexample.example.example",
            "sk_live_synthetic_canary",
            "sk_test_synthetic_canary",
            "pk_live_synthetic_canary",
            "rk_live_synthetic_canary",
            "pypi-synthetic-canary",
            "123456:synthetic_public_canary",
        ] {
            assert_eq!(model_label(value), None);
        }
        assert_eq!(
            model_label("local-model:8b").as_deref(),
            Some("local-model:8b")
        );
    }
}
