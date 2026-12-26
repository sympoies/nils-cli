//! One owner for the provider config directory a session runtime receives.

use super::*;

/// Provider config root the session's current runtime actually runs in.
///
/// A real launch profile keeps the root it declared. An applied Claude account
/// binding outranks a directory frozen when the conversation was imported or
/// moved, so an account switch reaches the next launch through the binding. A
/// binding that is not applied to the current runtime names no directory the
/// session runs in, and every other record keeps the root recorded on it.
/// Profile resume identity keeps using [`crate::session_provider_config_dir`]
/// alone.
pub(crate) fn effective(record: &SessionRecord) -> Option<PathBuf> {
    if AgentKind::from_name(&record.agent) == Some(AgentKind::Claude)
        && session_agent_profile(record).is_none()
        && let Some(bound) = claude_account::config_dir_for_runtime(record)
    {
        return Some(bound);
    }
    session_provider_config_dir(record)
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
