//! Historical application evidence for resume admission only. A reconnecting
//! control still has to rebind before it can authorize live input.
use super::*;
use crate::start_resume::refusal;

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub(super) struct AppliedBinding {
    launch_id: String,
    account: String,
    revision: u64,
}

impl AppliedBinding {
    pub(super) fn capture(binding: &DurableBinding, launch_id: &str) -> Option<Self> {
        (binding.state == "bound"
            && binding.failure_reason.is_none()
            && binding.applied_runtime_id.as_deref() == Some(launch_id))
        .then(|| Self {
            launch_id: launch_id.to_owned(),
            account: binding.selected_account.clone(),
            revision: binding.revision,
        })
    }
}

/// The caller holds the source lock and must independently prove it stopped.
pub(crate) fn resume_source_binding(record: &SessionRecord) -> Result<(String, u64), CliError> {
    if let BindingSnapshot::Bound { account, revision } = binding_snapshot(record) {
        return Ok((account, revision));
    }
    let DecodedBinding::Valid(binding) = decode_binding(record) else {
        return Err(refusal("resume-source-unknown"));
    };
    if binding.state != "pending"
        || binding.applied_runtime_id.is_some()
        || binding.failure_reason.is_some()
    {
        return Err(refusal("resume-source-unknown"));
    }
    let Some(applied) = binding.reconnect_from else {
        return Err(
            crate::start_resume::unproven_codex_binding().with_hint(format!(
                "run `{} resume {}` to resume the existing session",
                crate::command_identity::executable(),
                record.id
            )),
        );
    };
    if applied.account != binding.selected_account
        || applied.revision != binding.revision
        || record
            .runtime
            .as_ref()
            .is_none_or(|runtime| runtime.launch_id != applied.launch_id)
    {
        return Err(refusal("resume-source-unknown"));
    }
    Ok((binding.selected_account, binding.revision))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn reconnect_evidence_cannot_authorize_input_or_survive_runtime_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: tmp.path().to_owned(),
            host: None,
        };
        let record = record_with_binding_value(json!({
            "schema_version": BINDING_SCHEMA_VERSION,
            "selected_account": "original", "revision": 2, "state": "bound",
            "applied_runtime_id": "runtime-binding-fixture", "updated_at": "2030-01-01T00:00:00Z"
        }));
        std::fs::create_dir_all(crate::session_dir(&context, &record.id)).unwrap();
        write_session_record(&context, &record).unwrap();
        let applied = ("original".to_owned(), 2);
        assert_eq!(resume_source_binding(&record).unwrap(), applied);
        let mut pending =
            prepare_control_reconnect(&context, &record.id, "runtime-binding-fixture").unwrap();
        assert_eq!(binding_snapshot(&pending), BindingSnapshot::Blocked);
        assert!(ensure_input_allowed(&pending).is_err());
        assert_eq!(
            account_for_control_rebind(&pending).unwrap(),
            Some(("original".to_owned(), 2))
        );
        assert_eq!(resume_source_binding(&pending).unwrap(), applied);
        mark_runtime_pending(&mut pending).unwrap();
        assert!(resume_source_binding(&pending).is_err());
    }
}
