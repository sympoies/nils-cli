//! A start whose session exists but whose later step failed.
//!
//! Once the session record or runtime exists, no error may read as "not started": the failure keeps
//! its own code, and gains the created session id, `outcome: created_with_errors`, and an exit code
//! that no not-created failure uses.
use crate::CliError;
use serde_json::{Value, json};

/// Exit code of `start --via-console` when the session exists but a later step failed.
pub(crate) const EXIT: i32 = 20;
pub(super) const OUTCOME: &str = "created_with_errors";

fn valid_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
}

/// The created session id an upstream error reports, when it has a safe shape.
pub(super) fn id(details: &Value) -> Option<&str> {
    valid_id(&details["created_session_id"])
}

/// The created session id an upstream Console error reports.
///
/// For `create-outcome-unknown` only, `error.session_id` is also accepted with
/// the same shape check as `error.details.created_session_id`. When both fields
/// are present and disagree, neither is reported.
pub(super) fn upstream_id(error: &Value) -> Option<&str> {
    let details_raw = error
        .pointer("/details/created_session_id")
        .filter(|value| !value.is_null());
    let details_id = details_raw.and_then(valid_id);
    if error["code"] != "create-outcome-unknown" {
        return details_id;
    }
    let session_raw = error.get("session_id").filter(|value| !value.is_null());
    let session_id = session_raw.and_then(valid_id);
    match (details_raw.is_some(), session_raw.is_some()) {
        (true, true) => match (details_id, session_id) {
            (Some(a), Some(b)) if a == b => Some(a),
            _ => None,
        },
        (true, false) => details_id,
        (false, true) => session_id,
        (false, false) => None,
    }
}

/// The daemon's answer: only the id, never upstream details.
pub(super) fn daemon_details(id: &str) -> Value {
    json!({"created_session_id":id,"safe_to_retry":false})
}

/// Re-type a failure as created-with-errors, keeping its code.
pub(super) fn mark(mut error: CliError, id: &str) -> CliError {
    error.0.message = format!(
        "session {id} was created but a later step failed: {}",
        error.message()
    );
    error.0.exit_code = EXIT;
    let details = error.details_mut().get_or_insert_with(|| json!({}));
    details["created_session_id"] = json!(id);
    details["safe_to_retry"] = json!(false);
    details["outcome"] = json!(OUTCOME);
    error
}

/// The same typed failure for a retry of an operation whose receipt recorded one.
pub(super) fn replayed(body: &Value) -> Option<CliError> {
    let reconciliation = &body["reconciliation"];
    if reconciliation["state"] != OUTCOME {
        return None;
    }
    let code = reconciliation["failure_code"]
        .as_str()
        .filter(|code| super::is_code(code))?;
    let id = id(&json!({"created_session_id":body["session"]["id"]}))?.to_owned();
    Some(mark(
        CliError::runtime(code, "the earlier attempt of this operation failed", None),
        &id,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn unrecorded_failure_after_creation_still_names_the_session() {
        let refusal = CliError::runtime(
            "example-account-step-refused",
            "refused",
            Some(daemon_details("created-child")),
        );
        for result in [Ok(json!({"session":{"id":"created-child"}})), Err(refusal)] {
            let error = super::super::persist_failed(&result);
            let details = error.details().expect("typed details");
            assert_eq!(id(details), Some("created-child"), "{details}");
            assert_eq!(mark(error, "created-child").into_inner().exit_code, EXIT);
        }
        // A failure that never named a session keeps the plain not-recorded error.
        let error = super::super::persist_failed(&Err(CliError::runtime("refused", "no", None)));
        assert_eq!(id(error.details().expect("typed details")), None);
    }

    #[test]
    fn upstream_id_accepts_session_id_only_for_create_outcome_unknown() {
        assert_eq!(
            upstream_id(&json!({
                "code": "create-outcome-unknown",
                "session_id": "edge-child-1"
            })),
            Some("edge-child-1")
        );
        assert_eq!(
            upstream_id(&json!({
                "code": "create-outcome-unknown",
                "session_id": "edge-child-1",
                "details": {"created_session_id": "edge-child-1"}
            })),
            Some("edge-child-1")
        );
        assert_eq!(
            upstream_id(&json!({
                "code": "create-outcome-unknown",
                "details": {"created_session_id": "details-child-1"}
            })),
            Some("details-child-1")
        );
        for rejected in [
            json!({"code": "create-outcome-unknown"}),
            json!({"code": "create-outcome-unknown", "session_id": ""}),
            json!({"code": "create-outcome-unknown", "session_id": "bad/id"}),
            json!({"code": "create-outcome-unknown", "session_id": 42}),
            json!({"code": "create-outcome-unknown", "session_id": "a".repeat(129)}),
            json!({
                "code": "create-outcome-unknown",
                "session_id": "edge-child-1",
                "details": {"created_session_id": "details-child-2"}
            }),
            json!({
                "code": "create-outcome-unknown",
                "session_id": "edge-child-1",
                "details": {"created_session_id": "bad id"}
            }),
            json!({
                "code": "create-outcome-unknown",
                "session_id": "bad id",
                "details": {"created_session_id": "details-child-2"}
            }),
            json!({"message": "bad gateway", "session_id": "ignored-child"}),
            json!({"code": "console-start-unavailable", "session_id": "ignored-child"}),
            json!({"code": "agent-profile-unavailable", "session_id": "ignored-child"}),
        ] {
            assert_eq!(upstream_id(&rejected), None, "{rejected}");
        }
        assert_eq!(
            upstream_id(&json!({
                "code": "console-start-unavailable",
                "session_id": "ignored-child",
                "details": {"created_session_id": "details-child-1"}
            })),
            Some("details-child-1")
        );
    }
}
