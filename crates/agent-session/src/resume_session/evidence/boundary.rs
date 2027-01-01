//! Write boundaries of a resume. Tests stop a resume at each of them.

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Boundary {
    AttemptSaved,
    RecordWritten,
    ActivityWritten,
    SpawnConsumed,
    Spawned,
    SpawnSaved,
    IdentityPersisted,
    BrokerCommitted,
    BrokerActivated,
    Released,
    CleanedUp,
    StopSaved,
    Revoked,
    RecordRestored,
    ActivityRestored,
    Settled,
}

#[cfg(test)]
thread_local! {
    static ARMED: std::cell::RefCell<Option<Armed>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
type Armed = (Boundary, Box<dyn FnOnce()>);

/// Run `action` once, when a resume on this thread reaches `boundary`.
#[cfg(test)]
pub(in crate::resume_session) fn on_reaching(boundary: Boundary, action: impl FnOnce() + 'static) {
    ARMED.set(Some((boundary, Box::new(action))));
}

/// Unwind at `boundary`, leaving durable state as an abrupt exit would.
#[cfg(test)]
pub(in crate::resume_session) fn crash_at(boundary: Boundary) {
    on_reaching(boundary, move || {
        std::panic::resume_unwind(Box::new(boundary));
    });
}

#[inline]
pub(crate) fn reached(boundary: Boundary) {
    #[cfg(test)]
    if let Some((_, action)) =
        ARMED.with_borrow_mut(|armed| armed.take_if(|armed| armed.0 == boundary))
    {
        action();
    }
    #[cfg(not(test))]
    let _ = boundary;
}
