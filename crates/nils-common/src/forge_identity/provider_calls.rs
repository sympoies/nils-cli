//! Per-invocation GitHub dispatch counts, shared only with explicit workers.
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
struct Counts {
    rest: AtomicU64,
    graphql: AtomicU64,
    not_modified: AtomicU64,
}

#[derive(Clone, Default)]
pub struct Invocation(Arc<Counts>);

thread_local! {
    static CURRENT: RefCell<Invocation> = RefCell::default();
}

#[must_use]
pub struct Scope(Invocation);

impl Drop for Scope {
    fn drop(&mut self) {
        CURRENT.with_borrow_mut(|current| std::mem::swap(current, &mut self.0));
    }
}

impl Invocation {
    pub fn current() -> Self {
        CURRENT.with(|slot| slot.borrow().clone())
    }

    pub fn enter(&self) -> Scope {
        Scope(CURRENT.with(|slot| slot.replace(self.clone())))
    }
}

#[derive(Debug, Default, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub rest: u64,
    pub graphql: u64,
    pub not_modified: u64,
}

pub fn record_not_modified() {
    CURRENT.with_borrow(|calls| calls.0.not_modified.fetch_add(1, Relaxed));
}

pub fn snapshot() -> Snapshot {
    CURRENT.with_borrow(|calls| Snapshot {
        rest: calls.0.rest.load(Relaxed),
        graphql: calls.0.graphql.load(Relaxed),
        not_modified: calls.0.not_modified.load(Relaxed),
    })
}

#[derive(Clone, Copy)]
pub enum Api {
    Rest,
    Graphql,
}

impl Api {
    pub fn record(self) {
        CURRENT.with_borrow(|calls| {
            let count = match self {
                Self::Rest => &calls.0.rest,
                Self::Graphql => &calls.0.graphql,
            };
            count.fetch_add(1, Relaxed);
        });
    }
}
