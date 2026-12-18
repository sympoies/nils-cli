//! Audit records of the durable write queue, in the `forge.identity.audit.v1` stream.
use super::{LoadedPolicy, Operation, Result, Target, append_audit};
use serde::Serialize;

/// One queue event. It names the job, never its arguments or payload.
pub struct WriteJobEvent<'a> {
    /// `write_queued`, `write_replayed` or `write_replay_skipped`.
    pub outcome: &'static str,
    pub principal: &'a str,
    pub target: &'a Target,
    pub job_id: &'a str,
    pub reason: &'a str,
    pub not_before: Option<i64>,
    /// The replay outcome, when there is one.
    pub result: Option<&'a str>,
}

impl LoadedPolicy {
    pub fn audit_write_job(&self, event: &WriteJobEvent<'_>) -> Result<()> {
        #[derive(Serialize)]
        struct Record<'a> {
            schema_version: &'static str,
            timestamp: String,
            policy_version: u32,
            policy_digest: &'a str,
            principal: &'a str,
            target: &'a Target,
            operation: Operation,
            outcome: &'static str,
            job_id: &'a str,
            reason: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            not_before: Option<i64>,
            #[serde(skip_serializing_if = "Option::is_none")]
            result: Option<&'a str>,
        }
        append_audit(&Record {
            schema_version: "forge.identity.audit.v1",
            timestamp: jiff::Timestamp::now().to_string(),
            policy_version: 1,
            policy_digest: &self.digest,
            principal: event.principal,
            target: event.target,
            operation: Operation::ApiWrite,
            outcome: event.outcome,
            job_id: event.job_id,
            reason: event.reason,
            not_before: event.not_before,
            result: event.result,
        })
    }
}
