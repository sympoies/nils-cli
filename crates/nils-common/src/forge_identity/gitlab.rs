//! A stored GitLab session supplies the credential. Only the pinned HTTPS
//! request sees the bearer header, on stdin.
use super::{
    Authorization, Error, Operation, Result, Target, actor_probe_with_retry, clean_gh,
    parse_included_http_response, probe,
};
use serde_json::{Value, json};
use std::process::Command;

pub(super) fn clean(command: &mut Command) {
    for key in [
        "OAUTH_TOKEN",
        "GITLAB_TOKEN",
        "GITLAB_ACCESS_TOKEN",
        "GLAB_TOKEN",
        "GITLAB_HOST",
        "GITLAB_URI",
        "GL_HOST",
        "GITLAB_REPO",
        "GLAB_API_HOST",
        "GLAB_API_PROTOCOL",
        "GLAB_IS_OAUTH2",
        "GLAB_DEBUG",
        "GITLAB_CI",
        "CI_JOB_TOKEN",
        "GLAB_ENABLE_CI_AUTOLOGIN",
    ] {
        command.env_remove(key);
    }
}

fn missing() -> Error {
    Error::with_detail("identity_credential_missing",
        "authenticate the expected account with glab auth login --hostname HOST for the selected GitLab host".into())
}

pub(super) fn session(host: &str) -> Result<String> {
    let mut command = Command::new("glab");
    clean_gh(&mut command);
    command
        .args(["config", "get", "token", "--host", host])
        .env("GLAB_CHECK_UPDATE", "false")
        .env("GLAB_SEND_TELEMETRY", "false")
        .env("NO_PROMPT", "true");
    let output = probe::run(&mut command).map_err(|e| {
        if e.code == "identity_probe_unavailable" {
            missing()
        } else {
            e
        }
    })?;
    if !output.status.success() {
        return Err(missing());
    }
    let answer = String::from_utf8(output.stdout).map_err(|_| missing())?;
    let token = answer.trim_end_matches(['\r', '\n']);
    if token.is_empty() || token.bytes().any(|b| !b.is_ascii_graphic()) {
        return Err(missing());
    }
    Ok(token.to_owned())
}

fn unavailable(classification: &'static str, retryable: bool) -> Error {
    Error::new("identity_actor_unavailable").with_details(json!({
        "retryable": retryable,
        "next_action": if retryable { "retry_request" } else { "check_identity_configuration" },
        "cause": {"operation": "gitlab_actor_lookup", "classification": classification}
    }))
}

impl Target {
    /// The same validated project URL is used for planning and execution.
    pub fn gitlab_project_url(&self) -> Result<String> {
        let target = Target::new_gitlab(&self.host, &self.repo)?;
        let path = target.repo.replace('/', "%2F");
        Ok(format!("https://{}/api/v4/projects/{path}", target.host))
    }
}

impl Authorization {
    pub(super) fn gitlab_actor(&self) -> Result<Value> {
        let url = format!("https://{}/api/v4/user", self.selection.target.host);
        actor_probe_with_retry(|| self.gitlab_get(&url))
    }

    /// Fetch only the authorized project's metadata, with no redirect or retry.
    pub fn gitlab_project(&self) -> Result<Value> {
        if !self.gitlab || self.selection.operation != Operation::ApiRead {
            return Err(Error::new("identity_provider_unsupported"));
        }
        let endpoint = self.selection.target.gitlab_project_url()?;
        let unavailable = || Error::new("identity_gitlab_project_unavailable");
        let value = self
            .gitlab_get(&endpoint)
            .map_err(|error| match error.code {
                "identity_actor_unavailable" => unavailable(),
                _ => error,
            })?;
        if value.to_string().contains(&self.token) {
            return Err(unavailable());
        }
        Ok(value)
    }

    fn gitlab_get(&self, endpoint: &str) -> Result<Value> {
        let mut command = probe::https_curl();
        clean_gh(&mut command);
        command.args(["--header", "@-", "--url", endpoint]);
        let header = format!("Authorization: Bearer {}\n", self.token);
        let output = probe::run_with_stdin(&mut command, header.as_bytes()).map_err(|error| {
            if error.code == "identity_probe_unavailable" {
                unavailable("curl_unavailable", false)
            } else {
                error
            }
        })?;
        let (status, _, _, body) = parse_included_http_response(&output.stdout);
        if matches!(status, Some(401 | 403)) {
            self.invalidate_verification();
        }
        match status {
            Some(401) => Err(missing()),
            Some(200) if output.status.success() => {
                serde_json::from_slice(body).map_err(|_| unavailable("invalid_response", false))
            }
            Some(code) => Err(unavailable(
                "http_error",
                code == 429 || (500..600).contains(&code),
            )),
            None => Err(unavailable(
                "transport",
                matches!(output.status.code(), Some(6 | 7 | 18 | 52 | 55 | 56)),
            )),
        }
    }
}
