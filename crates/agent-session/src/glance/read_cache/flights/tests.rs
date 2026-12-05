use super::*;
use tokio::sync::OwnedSemaphorePermit;

impl GlanceFlights {
    pub(in crate::glance::read_cache) async fn hold_capture_capacity(
        &self,
    ) -> OwnedSemaphorePermit {
        self.0
            .active
            .clone()
            .acquire_many_owned(MAX_CONCURRENT_GLANCE_PROBES as u32)
            .await
            .expect("glance probe semaphore is open")
    }

    pub(in crate::glance::read_cache) fn pending_single_batch_readers(&self) -> Option<usize> {
        let pending = self.0.pending.lock().unwrap();
        if pending.len() == 1 {
            pending.values().next().map(watch::Sender::receiver_count)
        } else {
            None
        }
    }
}
