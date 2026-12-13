//! Whether this host keeps the agy login in the macOS login Keychain.

use nils_common::env as shared_env;

/// `AGY_AUTH_KEYCHAIN=on|off` overrides the macOS default.
pub fn enabled() -> bool {
    match shared_env::env_non_empty("AGY_AUTH_KEYCHAIN").as_deref() {
        Some("off") => false,
        Some("on") => true,
        _ => cfg!(target_os = "macos"),
    }
}

/// Over ssh the login Keychain is locked, and agy reports a signed-in user as
/// signed out.
pub fn locked_by_ssh() -> bool {
    enabled()
        && ["SSH_CONNECTION", "SSH_TTY"]
            .iter()
            .any(|name| shared_env::env_non_empty(name).is_some())
}
