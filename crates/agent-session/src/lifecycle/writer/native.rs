//! Bind native transport requests to the writer. Only fixed codes and
//! outcomes cross the error boundary.
use super::*;
use crate::{CliError, lineage::SessionRef};
use serde_json::Value;

impl From<Refusal> for CliError {
    fn from(error: Refusal) -> Self {
        let code = match error.outcome {
            Outcome::Changed => "lifecycle-changed",
            Outcome::Denied => "lifecycle-denied",
            Outcome::EvidenceNeeded => "lifecycle-evidence-needed",
            _ => "lifecycle-reconcile",
        };
        CliError::runtime(
            code,
            format!("{:?}", error.outcome),
            Some(serde_json::json!({"reason":error.code})),
        )
    }
}

pub(crate) fn key(input: Option<&str>) -> std::result::Result<&str, CliError> {
    input.filter(|k| code(k)).ok_or_else(|| {
        CliError::usage(
            "invalid-request-id",
            "a valid lifecycle operation key is required",
            None,
        )
    })
}

// CLI and blocking serve handlers share the same synchronous native writers.
// Never enter a second runtime on a serve thread.
pub(super) fn exchange<T: Send>(future: impl Future<Output = Result<T>> + Send) -> Result<T> {
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|_| missing("authority-runtime"))?
                    .block_on(future)
            })
            .join()
            .map_err(|_| uncertain())?
    })
}

pub(crate) fn reparent(
    context: &CliContext,
    (settings, actor): (policy::Settings, Principal),
    key: &str,
    child: &SessionRecord,
    parent: Option<&SessionRef>,
    if_revision: u64,
    apply: impl FnOnce(&mut SessionRecord) -> std::result::Result<Value, CliError> + Send,
) -> std::result::Result<Value, CliError> {
    let change = if let Some(next) = parent {
        let record = crate::load_session_record(context, &next.session_id)
            .map_err(|_| missing("successor"))?;
        let successor = Target::from_record(&record)?;
        if next.session_id != successor.session_id
            || next.session_created_at != successor.created_at
            || next
                .session_incarnation
                .as_ref()
                .is_some_and(|v| *v != successor.incarnation)
        {
            return Err(changed().into());
        }
        Change::Reparent {
            successor,
            work_id: child.id.clone(),
            if_revision,
        }
    } else {
        Change::ClearParent { if_revision }
    };
    let op = Operation::for_target(context, actor, key, Target::from_record(child)?, change)?;
    let writer = Writer::new(context);
    let checked = exchange(writer.inspect(&op))?;
    if let Inspection::Complete(proof) = checked {
        proof.verify(context, &op, Step::Reparent)?;
        return Ok(serde_json::json!({"session_id":child.id,"lineage":child.lineage}));
    }
    let mut result = None;
    let execution = exchange(writer.execute(&op, checked, |step| {
        let outcome = (|| {
            if policy::read(context)?.as_ref() != Some(&settings) {
                return Err(changed().into());
            }
            let mut record = crate::load_session_record(context, &child.id)?;
            let value = apply(&mut record)?;
            crate::write_session_document(context, &record)?;
            Ok(value)
        })();
        let proof = outcome
            .as_ref()
            .ok()
            .and_then(|_| Proof::expected(&op, step).ok());
        result = Some(outcome);
        proof
    }));
    match result {
        Some(Err(error)) => Err(error),
        value => {
            execution?;
            value.ok_or_else(uncertain)?
        }
    }
}
