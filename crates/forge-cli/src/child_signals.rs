//! Track only process groups created for timed child commands.
use std::sync::atomic::{AtomicI32, Ordering};

static GROUPS: [AtomicI32; 256] = [const { AtomicI32::new(0) }; 256];

pub(crate) struct ChildGroupGuard(Option<usize>);

/// Register a group until its child is reaped and output collected. If all 256
/// slots are occupied, the returned guard is a no-op and the group is untracked.
pub(crate) fn register(pgid: i32) -> ChildGroupGuard {
    debug_assert!(pgid > 0);
    ChildGroupGuard(GROUPS.iter().position(|slot| {
        slot.compare_exchange(0, pgid, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }))
}

impl Drop for ChildGroupGuard {
    fn drop(&mut self) {
        if let Some(index) = self.0 {
            GROUPS[index].store(0, Ordering::SeqCst);
        }
    }
}

extern "C" fn forward(sig: libc::c_int) {
    for slot in &GROUPS {
        let pgid = slot.load(Ordering::SeqCst);
        if pgid > 0 {
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
        }
    }
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

/// Install termination forwarding for the binary, preserving ignored signals.
pub fn install_termination_forwarding() {
    for sig in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
        unsafe {
            let previous = libc::signal(sig, forward as *const () as libc::sighandler_t);
            if previous == libc::SIG_IGN {
                libc::signal(sig, libc::SIG_IGN);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn guard_drop_clears_slot_and_full_registry_is_a_noop_guard() {
        let guards: Vec<_> = (1..=256).map(|n| register(i32::MAX - n)).collect();
        assert!(
            GROUPS
                .iter()
                .any(|slot| slot.load(Ordering::SeqCst) == i32::MAX - 1)
        );
        assert!(register(i32::MAX).0.is_none());
        drop(guards);
        assert!(
            !GROUPS
                .iter()
                .any(|slot| slot.load(Ordering::SeqCst) == i32::MAX - 1)
        );
    }
}
