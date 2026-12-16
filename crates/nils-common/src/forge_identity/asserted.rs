//! The asserted principal: the environment value, or the one a queued job replays as.
use super::PRINCIPAL_ENV;
use std::cell::RefCell;
use std::ffi::OsString;

thread_local! { static OVERRIDE: RefCell<Option<String>> = const { RefCell::new(None) }; }

/// The principal asserted for this call: the replay override of the current thread
/// when one is active, otherwise the environment value.
pub(super) fn current() -> Option<OsString> {
    OVERRIDE
        .with(|p| p.borrow().clone())
        .map(OsString::from)
        .or_else(|| std::env::var_os(PRINCIPAL_ENV))
}

struct Restore(Option<String>);

impl Drop for Restore {
    fn drop(&mut self) {
        OVERRIDE.with(|p| *p.borrow_mut() = self.0.take());
    }
}

/// Run `f` asserting `principal`, as a queued job replays as the principal it was
/// queued under. The previous assertion is restored afterwards, also on unwind.
/// Session binding still applies: a session bound to another principal refuses it.
pub fn with_principal<T>(principal: &str, f: impl FnOnce() -> T) -> T {
    let _restore = Restore(OVERRIDE.with(|p| p.replace(Some(principal.to_string()))));
    f()
}
