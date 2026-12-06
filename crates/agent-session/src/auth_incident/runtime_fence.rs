//! Lets a daemon owner hold its read-cache write guard across the runtime
//! stop and resume segments of authentication recovery and failover.
//!
//! The incident tick runs synchronously on one worker thread, so the owner
//! installs its guard factory for the duration of that tick. Callers that do
//! not install one (the CLI) hold nothing.

use std::cell::RefCell;

type Hook = Box<dyn Fn() -> Box<dyn Send>>;

thread_local! {
    static HOOK: RefCell<Option<Hook>> = const { RefCell::new(None) };
}

pub(crate) struct Installed;

impl Drop for Installed {
    fn drop(&mut self) {
        HOOK.with(|hook| hook.borrow_mut().take());
    }
}

pub(crate) fn install(hook: impl Fn() -> Box<dyn Send> + 'static) -> Installed {
    HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    Installed
}

/// Hold the installed guard, if any, until the returned value is dropped.
pub(crate) fn hold() -> Box<dyn Send> {
    HOOK.with(|hook| match hook.borrow().as_ref() {
        Some(hook) => hook(),
        None => Box::new(()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn hold_runs_only_the_installed_hook_for_the_installing_scope() {
        let held = Arc::new(AtomicUsize::new(0));
        drop(hold());
        assert_eq!(held.load(Ordering::SeqCst), 0);
        {
            let counter = held.clone();
            let _installed = install(move || {
                counter.fetch_add(1, Ordering::SeqCst);
                Box::new(())
            });
            drop(hold());
            assert_eq!(held.load(Ordering::SeqCst), 1);
        }
        drop(hold());
        assert_eq!(held.load(Ordering::SeqCst), 1);
    }
}
