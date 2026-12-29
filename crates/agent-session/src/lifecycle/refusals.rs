//! Keep refusal I/O off the runtime and its shared blocking pool.
use super::{Caller, CliContext, CliError, record_with_caller};
use std::sync::{OnceLock, mpsc};

enum Entry {
    Refusal(String, &'static str, CliError),
    #[cfg(test)]
    Flush(mpsc::Sender<()>),
}

#[derive(Default)]
pub(crate) struct Refusals(OnceLock<mpsc::SyncSender<Entry>>);

impl Refusals {
    pub(crate) fn submit(
        &self,
        context: &CliContext,
        id: &str,
        operation: &'static str,
        error: &CliError,
    ) {
        let sender = self.0.get_or_init(|| {
            let (sender, receiver) = mpsc::sync_channel(128);
            let context = context.clone();
            // Dropping the last server state closes the channel. A failed
            // thread start leaves a disconnected sender, so requests never retry it.
            if std::thread::Builder::new()
                .name("refusal-journal".into())
                .spawn(move || {
                    for entry in receiver {
                        match entry {
                            Entry::Refusal(id, operation, error) => record_with_caller(
                                &context,
                                None,
                                &id,
                                operation,
                                Caller::Unauthenticated,
                                Err(&error),
                                None,
                            ),
                            #[cfg(test)]
                            Entry::Flush(done) => {
                                let _ = done.send(());
                            }
                        }
                    }
                })
                .is_err()
            {
                eprintln!("warning: lifecycle-journal-unavailable");
            }
            sender
        });
        // Refusal history is best effort. Never queue a waiter behind disk I/O.
        let _ = sender.try_send(Entry::Refusal(id.to_owned(), operation, error.clone()));
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) {
        if let Some(sender) = self.0.get() {
            let (done, ack) = mpsc::channel();
            if sender.send(Entry::Flush(done)).is_ok() {
                let _ = ack.recv();
            }
        }
    }
}

// Unit tests remove the state directory as soon as the server fixture drops.
// Finish pending writes first, including in tests that never read the journal.
#[cfg(test)]
impl Drop for Refusals {
    fn drop(&mut self) {
        self.flush();
    }
}
