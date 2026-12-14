//! macOS login Keychain access for the live agy login.
//!
//! agy 1.5.30 on macOS keeps its login in the generic-password item with
//! service `gemini` instead of the token file. The secret is written through
//! `security -i` on stdin as hex (`-X`), never on argv, and is never printed.

use std::io::Write;
use std::process::{Command, Stdio};

use nils_common::env as shared_env;

const KEYCHAIN_ENV: &str = "AGY_AUTH_KEYCHAIN";
const SECURITY_BIN_ENV: &str = "AGY_AUTH_SECURITY_BIN";
const SERVICE: &str = "gemini";
/// `security find-generic-password` exit status for a missing item.
const ITEM_NOT_FOUND: i32 = 44;
/// Longest `security -i` line; the interactive reader splits longer ones.
const MAX_INTERACTIVE_LINE: usize = 4032;

#[derive(Debug, PartialEq, Eq)]
pub enum KeychainError {
    /// The login Keychain is locked or needs interaction (for example over ssh).
    Locked,
    Failed(&'static str),
}

pub struct Item {
    pub account: Option<String>,
    pub secret: Vec<u8>,
}

/// Whether this host keeps the agy login in the Keychain.
///
/// `AGY_AUTH_KEYCHAIN=on|off` overrides the macOS default.
pub fn enabled() -> bool {
    match shared_env::env_non_empty(KEYCHAIN_ENV).as_deref() {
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

fn security() -> Command {
    let bin = shared_env::env_non_empty(SECURITY_BIN_ENV).unwrap_or_else(|| "security".into());
    let mut command = Command::new(bin);
    command.stdin(Stdio::null());
    command
}

fn is_locked(stderr: &[u8]) -> bool {
    let text = String::from_utf8_lossy(stderr).to_ascii_lowercase();
    text.contains("locked") || text.contains("interaction")
}

/// Read the login item, or `None` when there is none.
pub fn read() -> Result<Option<Item>, KeychainError> {
    let secret = security()
        .args(["find-generic-password", "-s", SERVICE, "-w"])
        .output()
        .map_err(|_| KeychainError::Failed("the security tool could not be started"))?;
    if secret.status.code() == Some(ITEM_NOT_FOUND) {
        return Ok(None);
    }
    if !secret.status.success() {
        return Err(if is_locked(&secret.stderr) {
            KeychainError::Locked
        } else {
            KeychainError::Failed("the login Keychain could not be read")
        });
    }
    let mut bytes = secret.stdout;
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
    }
    let attrs = security()
        .args(["find-generic-password", "-s", SERVICE])
        .output()
        .map_err(|_| KeychainError::Failed("the security tool could not be started"))?;
    Ok(Some(Item {
        account: account_from_attributes(&String::from_utf8_lossy(&attrs.stdout)),
        secret: bytes,
    }))
}

fn account_from_attributes(text: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let rest = line.trim().strip_prefix("\"acct\"<blob>=\"")?;
        rest.strip_suffix('"').map(str::to_string)
    })
}

/// Replace the login item with `item`.
pub fn write(item: &Item) -> Result<(), KeychainError> {
    let account = match item.account.as_deref() {
        Some(account) if account.contains(['"', '\n', '\\']) => {
            return Err(KeychainError::Failed("the Keychain account name is unsafe"));
        }
        Some(account) => format!("-a \"{account}\" "),
        None => String::new(),
    };
    let hex: String = item.secret.iter().map(|b| format!("{b:02x}")).collect();
    let line = format!("add-generic-password -U {account}-s \"{SERVICE}\" -X {hex}\n");
    if line.len() > MAX_INTERACTIVE_LINE {
        return Err(KeychainError::Failed(
            "the login item is too large to write",
        ));
    }
    let mut command = security();
    command
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|_| KeychainError::Failed("the security tool could not be started"))?;
    let wrote = child
        .stdin
        .take()
        .map(|mut stdin| stdin.write_all(line.as_bytes()))
        .transpose();
    let output = child
        .wait_with_output()
        .map_err(|_| KeychainError::Failed("the login Keychain item could not be written"))?;
    if wrote.is_err() || !output.status.success() {
        return Err(if is_locked(&output.stderr) {
            KeychainError::Locked
        } else {
            KeychainError::Failed("the login Keychain item could not be written")
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn account_is_read_from_item_attributes() {
        let text = "keychain: \"login.keychain-db\"\n    \"acct\"<blob>=\"example-account\"\n";
        assert_eq!(
            account_from_attributes(text).as_deref(),
            Some("example-account")
        );
        assert_eq!(account_from_attributes("\"acct\"<blob>=<NULL>"), None);
    }
}
