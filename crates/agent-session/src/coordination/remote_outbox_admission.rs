//! Bounds every new outbox entry passes: the pending caps, the retained
//! identities and the journal byte budget.
use super::*;

impl Journal {
    /// Refuse a new entry for a full outbox. Call after `compact`.
    pub(super) fn check_room(&self, host: &str, destination: &str) -> Result<(), CliError> {
        let pending = self.remote_outbox.len();
        let pending_to_destination = self
            .remote_outbox
            .iter()
            .filter(|item| item.envelope.to.machine == destination)
            .count();
        let identities = pending + self.retained.len();
        let refusal = if pending_to_destination >= MAX_PENDING_PER_DESTINATION {
            Some((
                "local federation outbox has too many undelivered messages for this destination",
                "federation-pending-destination",
                pending_to_destination,
                MAX_PENDING_PER_DESTINATION,
            ))
        } else if pending >= MAX_PENDING {
            Some((
                "local federation outbox has too many undelivered messages",
                "federation-pending",
                pending,
                MAX_PENDING,
            ))
        } else if identities >= MAX_RETAINED_IDS {
            Some((
                "local federation outbox retained-ID limit reached",
                "federation-retained-ids",
                identities,
                MAX_RETAINED_IDS,
            ))
        } else {
            None
        };
        match refusal {
            Some(refusal) => Err(self.quota(refusal, host, destination)),
            None => Ok(()),
        }
    }
}

impl LockedJournal {
    /// Add one entry and return the encoded journal for the caller to write,
    /// or drop the entry again when it would exceed the byte budget.
    pub(super) fn push_bounded(&mut self, item: Outbox, host: &str) -> Result<Vec<u8>, CliError> {
        let destination = item.envelope.to.machine.clone();
        self.registry.remote_outbox.push(item);
        let bytes = self.encode()?;
        let budget = MAX_JOURNAL_BYTES - JOURNAL_HEADROOM_BYTES;
        if bytes.len() as u64 > budget {
            self.registry.remote_outbox.pop();
            return Err(self.registry.quota(
                (
                    "local federation journal byte budget reached",
                    "federation-journal-bytes",
                    bytes.len(),
                    budget as usize,
                ),
                host,
                &destination,
            ));
        }
        Ok(bytes)
    }
}
