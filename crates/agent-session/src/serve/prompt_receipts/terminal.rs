//! Preserve terminal cleanup observations in structured prompt outcomes.
use super::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ComposerCleanup {
    cleared: bool,
    remaining_input: String,
}

impl ComposerCleanup {
    pub(super) fn restored(&self) -> bool {
        self.cleared && self.remaining_input == "empty"
    }

    pub(super) fn from_details(details: &Value) -> Option<Self> {
        let cleared = details["cleared"].as_bool()?;
        let remaining = details["remaining_input"].as_str()?;
        matches!(
            remaining,
            "empty" | "pasted_text" | "different_text" | "unobservable"
        )
        .then(|| Self {
            cleared,
            remaining_input: remaining.to_string(),
        })
    }
}

/// Nothing reached the provider: every flag is an explicit `false`, so a
/// missing or null one proves nothing. A native refusal reports `dispatched`;
/// other failures prove it only by failing at admission.
fn nothing_sent(details: &Value) -> bool {
    details["pasted"] == false
        && details["submitted"] == false
        && (details["stage"] == "admission" || details["dispatched"] == false)
}

/// Only the sender can attest that Enter was withheld. Neither a nominal
/// refusal code nor removal of a paste prefix establishes an empty baseline.
pub(super) fn refusal(code: &str, details: &Value) -> bool {
    if details["submitted"] == true || details["dispatched"] == true {
        return false;
    }
    if details["pasted"] == true
        || details.get("cleared").is_some()
        || details.get("remaining_input").is_some()
        || details.get("enter_presses").is_some()
    {
        return details["pasted"] == true
            && details["not_sent"] == true
            && details["enter_presses"] == 0
            && ComposerCleanup::from_details(details).is_some_and(|cleanup| cleanup.restored());
    }
    nothing_sent(details)
        || (details["not_sent"] == true && details["pasted"] == false)
        || matches!(
            code,
            "busy"
                | "idle-boundary-command-unsupported"
                | "empty-prompt"
                | "prompt-too-large"
                | "unsafe-prompt-control"
                | "session-incarnation-conflict"
                | "structured-prompt-unsupported"
                | "structured-prompt-unavailable"
                | "agent-blocked"
        )
}

pub(in crate::serve) fn direct_failure(error: CliError) -> Response {
    if let Some(details) = error.details()
        && details["pasted"] == true
        && !refusal(error.code(), details)
    {
        return envelope_err(CliError::runtime(
            "structured-prompt-outcome-unknown",
            "structured prompt submission outcome is unknown",
            Some(details.clone()),
        ));
    }
    envelope_err(error)
}

pub(super) fn failure(error: CliError) -> Response {
    let mut details = error.details().cloned().unwrap_or(Value::Null);
    if let Some(failure) = bridge::ProviderFailure::of_error(error.code(), &details) {
        details["provider_failure"] = json!(failure);
    }
    let code = if refusal(error.code(), &details) {
        error.code()
    } else {
        "structured-prompt-outcome-unknown"
    };
    let mut response = envelope_err(CliError::data(code, error.message(), Some(details)));
    *response.status_mut() = StatusCode::CONFLICT;
    response
}
