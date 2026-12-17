//! Commit-path publication stamping for the registry
//! (sympoies/nils-cli#4863).

use super::LockedRegistry;
use super::mailbox;

impl LockedRegistry {
    /// Record a message admitted for publication. The commit stamps its
    /// publication when the registry is saved, so the wait deadline gate
    /// binds eligibility to committed publication rather than to a sample
    /// taken before admission (sympoies/nils-cli#4863).
    pub fn admit_message(&mut self, message: mailbox::StoredMessage) {
        self.registry.messages.push(message);
        self.admitted += 1;
    }

    /// Stamp publication as the commit begins, after every admission step
    /// and under the exclusive lock: the wait deadline gate binds
    /// eligibility to this stamp, so a sender descheduled before the
    /// commit publishes a row the deadline read excludes, and rows an
    /// older writer left unstamped keep the created-time bound.
    pub fn stamp_admitted(&mut self) {
        for message in self.registry.messages.iter_mut().rev().take(self.admitted) {
            if message.published_at_epoch_millis.is_none() {
                message.published_at_epoch_millis = Some(mailbox::now_epoch_millis());
            }
        }
        self.admitted = 0;
    }
}
