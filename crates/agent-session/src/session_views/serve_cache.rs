//! Serve session collection backed by the shared tmux snapshot.
use super::*;
use crate::glance::ReadCache;

pub(crate) fn serve_collector(cache: std::sync::Arc<ReadCache>) -> crate::serve::SessionCollector {
    std::sync::Arc::new(move |context, tmux| {
        list_sessions_with_shadow_sampling(
            context,
            Some(tmux),
            true,
            false,
            InventorySource::Cached(&cache),
        )
    })
}

#[cfg(test)]
pub(crate) fn default_session_collector() -> crate::serve::SessionCollector {
    serve_collector(Default::default())
}

// Never journal disappearance from an inventory that predates the record
// being projected. A request begun before a write can see the new file.
pub(super) fn inventory_cannot_confirm_absence(
    inventory: Option<&TmuxSessionSnapshots>,
    record: &SessionRecord,
) -> bool {
    inventory.is_none_or(|inventory| {
        !inventory.contains_key(&record.tmux_session)
            && record
                .updated_at
                .parse::<jiff::Timestamp>()
                .is_ok_and(|updated| updated >= inventory.started_at)
    })
}
