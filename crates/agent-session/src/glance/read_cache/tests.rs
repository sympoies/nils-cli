use super::*;
use pretty_assertions::assert_eq;
use std::sync::Barrier;
use std::thread;

#[test]
fn write_fences_later_reader_from_an_in_flight_refresh() {
    let cache = ReadCache::default();
    let started = Barrier::new(2);
    let release = Barrier::new(2);
    let inventory = Reads::<(), &str>::default();

    thread::scope(|threads| {
        let first = threads.spawn(|| {
            inventory.get((), cache.generation.load(Ordering::Acquire), || {
                started.wait();
                release.wait();
                Some("before")
            })
        });
        started.wait();
        cache.invalidate();
        let after_write = cache.generation.load(Ordering::Acquire);
        let shared = &inventory;
        let second = threads.spawn(move || shared.get((), after_write, || Some("after")));

        release.wait();
        assert_eq!(first.join().unwrap().as_deref(), Some(&"before"));
        assert_eq!(second.join().unwrap().as_deref(), Some(&"after"));
    });
}

impl ReadCache {
    pub(crate) async fn hold_glance_capture_capacity(&self) -> tokio::sync::OwnedSemaphorePermit {
        self.glances.hold_capture_capacity().await
    }

    pub(crate) fn pending_glance_batch_readers(&self) -> Option<usize> {
        self.glances.pending_single_batch_readers()
    }

    pub(crate) fn test_generation(&self) -> u64 {
        self.generation.load(Ordering::Acquire)
    }
}
