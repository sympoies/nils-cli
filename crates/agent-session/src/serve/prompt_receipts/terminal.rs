//! Preserve terminal cleanup observations in structured prompt outcomes.
use super::*;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct ComposerCleanup {
    cleared: bool,
    remaining_input: String,
}

impl ComposerCleanup {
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
pub(super) fn nothing_sent(details: &Value) -> bool {
    details["pasted"] == false
        && details["submitted"] == false
        && (details["stage"] == "admission" || details["dispatched"] == false)
}

pub(super) fn safe_refusal(details: &Value) -> bool {
    if details["cleared"] == false {
        return false;
    }
    if details["pasted"] == true {
        return details["not_sent"] == true
            && details["submitted"] == false
            && details["dispatched"] != true
            && details["cleared"] == true
            && details["remaining_input"] == "empty";
    }
    nothing_sent(details) || details["not_sent"] == true
}

pub(super) fn failure(error: CliError) -> Response {
    let details = error.details().cloned().unwrap_or(Value::Null);
    let code = if safe_refusal(&details) {
        error.code()
    } else {
        "structured-prompt-outcome-unknown"
    };
    let mut response = envelope_err(CliError::data(code, error.message(), Some(details)));
    *response.status_mut() = StatusCode::CONFLICT;
    response
}
