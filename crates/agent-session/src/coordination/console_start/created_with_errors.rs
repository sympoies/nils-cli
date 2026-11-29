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

/// The created session id an upstream error reports, when it has a safe shape.
pub(super) fn id(details: &Value) -> Option<&str> {
    details["created_session_id"].as_str().filter(|id| {
        !id.is_empty()
            && id.len() <= 128
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    })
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
}
