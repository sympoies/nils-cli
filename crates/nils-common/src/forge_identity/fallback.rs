//! Authorization of the single read fallback attempt for a rate-limited `api_read`.
use super::{Authorization, LoadedPolicy, Operation, Result, Selection, Target, probe};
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
}
