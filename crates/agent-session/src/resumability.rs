//! Whether a session view may offer resume for a record.
//!
//! Manual resume of a stopped agy session is admitted by its own launch
//! plan, so agy records follow that rule here. Every other agent follows
//! the generic resume metadata. This flag is view-only: restart, fresh
//! startup, failover and automatic resume keep going through
//! `validate_resume_metadata`, which still refuses agy.

use crate::{SessionRecord, structured_runtime, validate_resume_metadata};

pub(crate) fn is_resumable(record: &SessionRecord) -> bool {
    if let Some(runtime) = structured_runtime::for_record(record) {
        runtime.resume_plan(record).is_ok()
    } else {
        validate_resume_metadata(record).is_ok()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use pretty_assertions::assert_eq;

    use crate::{AgentKind, ProviderResume, SESSION_DOCUMENT_VERSION, SessionRecord};

    use super::is_resumable;

    const CONVERSATION: &str = "f9bff36a-8b35-4a34-8be3-706623580c78";

    fn agy_record(provider_resume: Option<ProviderResume>) -> SessionRecord {
        SessionRecord {
            schema_version: SESSION_DOCUMENT_VERSION.to_string(),
            id: "agy-resume".to_string(),
            agent: AgentKind::Agy.as_str().to_string(),
            mode: "interactive".to_string(),
            coordination_mode: Default::default(),
            title: None,
            title_state: None,
            title_revision: 0,
            cwd: "/repo".to_string(),
            tmux_session: "agy-resume".to_string(),
            prompt_file: None,
            log_file: None,
            created_at: "2026-12-29T00:00:00Z".to_string(),
            updated_at: "2026-12-29T00:00:00Z".to_string(),
            provider_resume,
            runtime: None,
            public_metadata: None,
            agent_args: Vec::new(),
            agent_bin: None,
            lineage: None,
            work: None,
            role: None,
            extra: BTreeMap::new(),
            resume_sidecar_extra: BTreeMap::new(),
        }
    }

    /// The shape `agy::wait_ready` publishes: a captured conversation and no
    /// provider resume command, since resume loads it over ACP.
    fn published_resume(session_id: &str) -> ProviderResume {
        ProviderResume {
            provider: AgentKind::Agy.as_str().to_string(),
            session_id: session_id.to_string(),
            captured_at: "2026-12-29T00:00:00Z".to_string(),
            capture_method: "agy-acp-session-new".to_string(),
            resume_args: Vec::new(),
            extra: BTreeMap::new(),
        }
    }

    #[test]
    fn agy_with_a_published_conversation_is_resumable() {
        assert_eq!(
            is_resumable(&agy_record(Some(published_resume(CONVERSATION)))),
            true
        );
    }

    #[test]
    fn agy_without_a_published_conversation_is_not_resumable() {
        assert_eq!(is_resumable(&agy_record(None)), false);
        assert_eq!(
            is_resumable(&agy_record(Some(published_resume("not-a-uuid")))),
            false
        );
        let mut wrong_method = published_resume(CONVERSATION);
        wrong_method.capture_method = "other".to_string();
        assert_eq!(is_resumable(&agy_record(Some(wrong_method))), false);
        let mut non_interactive = agy_record(Some(published_resume(CONVERSATION)));
        non_interactive.mode = "autonomous".to_string();
        assert_eq!(is_resumable(&non_interactive), false);
    }

    #[test]
    fn agy_resumability_does_not_loosen_the_generic_resume_metadata() {
        // Restart, fresh startup, failover and automatic resume go through
        // `validate_resume_metadata`; only the view flag follows the agy
        // launch plan.
        let record = agy_record(Some(published_resume(CONVERSATION)));
        assert!(crate::validate_resume_metadata(&record).is_err());
    }
}
