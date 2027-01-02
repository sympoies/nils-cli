use std::ffi::OsStr;
use std::process::Command;

/// Start with the Claude launch settings from provider_facts::CLAUDE_KEYS
/// removed. A fixture can still set its own values on the returned command.
pub fn command(binary: impl AsRef<OsStr>) -> Command {
    let mut command = Command::new(binary);
    crate::serve_fixture::cache::isolate(&mut command);
    for key in [
        "CLAUDE_CODE_MAX_CONTEXT_TOKENS",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
    ] {
        command.env_remove(key);
    }
    command
}
