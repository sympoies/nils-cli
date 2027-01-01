use super::AuthError;
use serde_json::Value;
use std::process::Output;

/// Only fixed diagnostics may leave the classifier. Both streams can contain
/// credentials, including in an OAuth error description.
pub(super) fn classify(output: &Output) -> AuthError {
    let mut reason = "unknown";
    let exit = output.status.code().unwrap_or(-1);
    for stream in [&output.stderr, &output.stdout] {
        for line in String::from_utf8_lossy(stream).lines().map(str::trim) {
            // Diagnostic literals from the Claude Code 2.1.354 executable.
            let detail = line
                .strip_prefix("Login from refresh token failed: ")
                .unwrap_or(line);
            if matches!(
                detail,
                "invalid_grant"
                    | "OAuth refresh token is no longer valid; run /login to re-authenticate"
            ) || (detail.starts_with('{')
                && serde_json::from_str::<Value>(detail)
                    .is_ok_and(|object| object["error"] == "invalid_grant"))
            {
                return AuthError::runtime(
                    "refresh-rejected",
                    format!("claude auth login exited {exit} (token refused)"),
                );
            }
            if detail.starts_with("getaddrinfo ENOTFOUND ") {
                reason = "network error";
            } else if detail
                == "CLAUDE_CODE_OAUTH_SCOPES is required when using CLAUDE_CODE_OAUTH_REFRESH_TOKEN."
            {
                reason = "client startup error";
            }
        }
    }
    AuthError::runtime(
        "refresh-failed",
        format!("claude auth login exited {exit} ({reason})"),
    )
}
