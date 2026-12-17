//! Authentication and polling acquisitions share the waiter's original budget.
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::coordination::{
    LockedRegistry, RegistryMaintenance, capability, capability_token_from_file, lock_holder,
    lock_registry_within, mailbox,
};
use crate::{CliContext, CliError, SessionRecord};

pub(in crate::coordination) struct WaitBudget<'a> {
    started: Instant,
    timeout: Duration,
    deadline_epoch_millis: i64,
    cancelled: Option<&'a AtomicBool>,
    timeout_error: fn() -> CliError,
}

impl<'a> WaitBudget<'a> {
    pub(in crate::coordination) fn new(
        timeout: Duration,
        cancelled: Option<&'a AtomicBool>,
        timeout_error: fn() -> CliError,
    ) -> Self {
        Self {
            started: Instant::now(),
            timeout,
            deadline_epoch_millis: mailbox::now_epoch_millis()
                .saturating_add(i64::try_from(timeout.as_millis()).unwrap_or(i64::MAX)),
            cancelled,
            timeout_error,
        }
    }

    pub(in crate::coordination) fn remaining(&self) -> Duration {
        self.timeout.saturating_sub(self.started.elapsed())
    }

    /// Wall-clock deadline of this budget, in epoch milliseconds. A message
    /// is an in-budget arrival only when its publication timestamp is at or
    /// before this bound. The bound is what keeps a waiter descheduled across
    /// expiry from delivering mail published after the budget: the deadline
    /// read (#4357) and every loop iteration observe the same bound.
    pub(in crate::coordination) fn deadline_epoch_millis(&self) -> i64 {
        self.deadline_epoch_millis
    }

    pub(in crate::coordination) fn authenticate(
        &self,
        context: &CliContext,
        session_id: &str,
        capability_file: &Path,
    ) -> Result<(SessionRecord, String), CliError> {
        let token = capability_token_from_file(Some(capability_file))?;
        capability::authenticate_token_with_lock(context, session_id, &token, || {
            self.lock_registry(context)
        })
    }

    /// One non-blocking acquisition at an exhausted deadline: the final
    /// re-read may complete only when the registry lock is free, and a
    /// contended lock keeps the plain timeout error. Observational
    /// maintenance persists nothing past the deadline.
    pub(in crate::coordination) fn lock_registry_final(
        &self,
        context: &CliContext,
    ) -> Result<LockedRegistry, CliError> {
        match lock_registry_within(
            context,
            RegistryMaintenance::Observational,
            lock_holder::HolderClass::Observational,
            Duration::ZERO,
        ) {
            Ok(locked) => Ok(locked),
            Err(error) if error.code() == "coordination-lock-timeout" => {
                Err((self.timeout_error)())
            }
            Err(error) => Err(error),
        }
    }

    pub(in crate::coordination) fn lock_registry(
        &self,
        context: &CliContext,
    ) -> Result<LockedRegistry, CliError> {
        let mut backoff = Duration::from_millis(10);
        loop {
            if self
                .cancelled
                .is_some_and(|flag| flag.load(Ordering::Acquire))
            {
                return Err(CliError::runtime(
                    "wait-cancelled",
                    "message wait was cancelled",
                    None,
                ));
            }
            let remaining = self.remaining();
            if remaining.is_zero() {
                return Err((self.timeout_error)());
            }
            match lock_registry_within(
                context,
                RegistryMaintenance::Full,
                lock_holder::HolderClass::FullMaintenance,
                remaining.min(super::CANCELLATION_CHECK_INTERVAL),
            ) {
                Ok(locked) => {
                    if self.remaining().is_zero() {
                        return Err((self.timeout_error)());
                    }
                    return Ok(locked);
                }
                Err(error) if error.code() == "coordination-lock-timeout" => {}
                Err(error) => return Err(error),
            }
            // Retry directly: polling may already have consumed the notification.
            std::thread::sleep(backoff.min(self.remaining()));
            backoff = backoff.saturating_mul(2).min(Duration::from_millis(100));
        }
    }
}
