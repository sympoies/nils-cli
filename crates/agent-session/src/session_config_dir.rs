//! One owner for the provider config directory a session runtime receives.

use super::*;

pub(crate) mod local_claude;

/// Provider config root the session's current runtime actually runs in.
///
/// A directory recorded on the record is what the runtime runs in, and an
/// applied Claude account binding supplies that directory while the record
/// names none. The order matters in both directions: an account switch on a
/// session that also carries a launch profile has no other directory to fall
/// back to, and a record that still holds a directory frozen beside the binding
/// disagrees with it until the relaunch repairs the record. Profile resume
/// identity keeps using [`crate::session_provider_config_dir`] alone.
pub(crate) fn effective(record: &SessionRecord) -> Option<PathBuf> {
    local_claude::directory(record)
        .or_else(|| session_provider_config_dir(record))
        .or_else(|| claude_account::config_dir_for_runtime(record))
}

/// Drops a launch-profile directory that an account import or a cross-host move
/// froze beside the binding. The binding owns the directory of an account-bound
/// Claude session, so the relaunch that applied it corrects the record once
/// rather than leaving a second reading path in place forever.
pub(crate) fn drop_frozen_account_directory(record: &mut SessionRecord) {
    if AgentKind::from_name(&record.agent) != Some(AgentKind::Claude)
        || session_agent_profile(record).is_some()
    {
        return;
    }
    if let Some(runtime) = record.runtime.as_mut() {
        runtime
            .extra
            .remove(AGENT_PROFILE_PROVIDER_CONFIG_DIR_RUNTIME_KEY);
    }
}
