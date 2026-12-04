use super::runtime;
use crate::{CliContext, SessionRecord};
use std::path::Path;

pub(super) fn text_reason(
    context: &CliContext,
    session: &SessionRecord,
    dir: &Path,
) -> Option<&'static str> {
    if !dir.try_exists().ok()? {
        return Some("notice-receiver-not-attached");
    }
    let error = runtime::require_readiness(context, session).err()?;
    (error.details()?.get("reason")?.as_str()? == "module-readiness-unavailable")
        .then_some("notice-runtime-unavailable")
}
