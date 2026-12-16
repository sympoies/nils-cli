//! Authorization of the single read fallback attempt for a rate-limited `api_read`.
use super::{
    Authorization, LoadedPolicy, Operation, QuotaScope, Result, Selection, Target, append_audit,
    probe,
};
use serde::Serialize;
use std::path::Path;

impl LoadedPolicy {
    /// Authorize the one read fallback of the principal that `primary` selected, or
    /// `Ok(None)` when none applies (see `Policy::resolve_read_fallback`). The attempt
    /// is always `ApiRead`, is verified and audited as its own selection, and inherits
    /// the primary's session binding. A failure to verify the fallback is an error the
    /// caller must discard in favour of the primary's.
    pub fn authorize_read_fallback(
        &self,
        target: &Target,
        path: Option<&Path>,
        gh: &std::ffi::OsStr,
        primary: &Selection,
    ) -> Result<Option<Authorization>> {
        if primary.operation != Operation::ApiRead {
            return Ok(None);
        }
        let Some(mut selected) =
            self.policy
                .resolve_read_fallback(&primary.principal, target, path)
        else {
            return Ok(None);
        };
        selected.session_binding = primary.session_binding.clone();
        probe::with_deadline(None, || {
            let result = self.verify(&selected, gh);
            match &result {
                Ok((auth, verification)) => {
                    self.audit_verified(
                        Some(&auth.selection),
                        target,
                        Operation::ApiRead,
                        "authorized",
                        Some(&auth.actor),
                        Some(verification),
                    )?;
                    verification.commit();
                }
                Err(e) => self.audit(Some(&selected), target, Operation::ApiRead, e.code, None)?,
            }
            result.map(|(auth, _)| Some(auth))
        })
    }

    /// The quota identity of the fallback `authorize_read_fallback` would use, so a
    /// throttled fallback drops its own reading and never the primary's.
    pub fn fallback_quota_scope(
        &self,
        target: &Target,
        path: Option<&Path>,
        gh: &std::ffi::OsStr,
        primary: &Selection,
    ) -> Option<QuotaScope> {
        let mut selected = self
            .policy
            .resolve_read_fallback(&primary.principal, target, path)?;
        selected.session_binding = primary.session_binding.clone();
        probe::with_deadline(None, || {
            let token = self.credential_token(&selected, gh).ok()?;
            (!token.is_empty()).then(|| QuotaScope::new(&selected, &token))
        })
    }

    /// Record a read fallback decision in the identity audit stream. `result` is one of
    /// `attempted`, `skipped_same_credential`, `skipped_unresolved` or `fallback_limited`.
    pub fn audit_read_fallback(
        &self,
        primary: &Selection,
        fallback_principal: &str,
        fallback_profile_id: Option<&str>,
        result: &str,
    ) -> Result<()> {
        #[derive(Serialize)]
        struct Record<'a> {
            schema_version: &'static str,
            timestamp: String,
            policy_version: u32,
            policy_digest: &'a str,
            principal: &'a str,
            fallback_principal: &'a str,
            target: &'a Target,
            operation: Operation,
            profile_id: &'a str,
            fallback_profile_id: Option<&'a str>,
            outcome: &'static str,
            reason: &'static str,
            result: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            session_binding: Option<&'a super::session::SessionBinding>,
        }
        append_audit(&Record {
            schema_version: "forge.identity.audit.v1",
            timestamp: jiff::Timestamp::now().to_string(),
            policy_version: 1,
            policy_digest: &self.digest,
            principal: &primary.principal,
            fallback_principal,
            target: &primary.target,
            operation: Operation::ApiRead,
            profile_id: &primary.profile_id,
            fallback_profile_id,
            outcome: "read_fallback",
            reason: "backend_rate_limited",
            result,
            session_binding: primary.session_binding.as_ref().map(|d| &d.binding),
        })
    }
}
