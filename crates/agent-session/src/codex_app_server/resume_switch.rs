//! A `/resume` typed in the Codex TUI of an app-server session.
use super::*;
use crate::conversation::Switch;

impl ProxyObserver {
    /// Whether the message belongs to a thread that the TUI opened but this
    /// session does not follow. It is no evidence for the bound thread.
    pub(super) fn shows_unfollowed(&self, value: &Value) -> bool {
        value
            .pointer("/params/threadId")
            .and_then(Value::as_str)
            .is_some_and(|thread_id| self.unfollowed_threads.contains(thread_id))
    }
}

impl ProxyProjection {
    pub(super) fn track_resume(&mut self, value: &Value) {
        if value.get("method").and_then(Value::as_str) == Some("thread/resume")
            && let Some(key) = value.get("id").and_then(json_id_key)
            && let Some(thread_id) = value.pointer("/params/threadId").and_then(Value::as_str)
            && protocol_id_is_valid(thread_id)
            && self.pending_thread_resumes.len() < MAX_REDUCER_PENDING_TURNS
        {
            self.pending_thread_resumes
                .insert(key, thread_id.to_string());
        }
    }

    /// The thread of the tracked request that this response answers.
    pub(super) fn answered_resume(&mut self, value: &Value) -> Option<String> {
        self.pending_thread_resumes
            .remove(&value.get("id").and_then(json_id_key)?)
    }

    /// Follow the resumed thread before the response reaches the TUI, so its
    /// first turn already belongs to the binding. Unlike a new thread, a switch
    /// that cannot be bound is shown and does not end the TUI connection.
    pub(super) async fn observe_resume_response(
        &mut self,
        value: Value,
        requested: String,
    ) -> Result<(), String> {
        let resumed = value
            .pointer("/result/thread/id")
            .and_then(Value::as_str)
            .map(str::to_string);
        let auxiliary = value
            .pointer("/result/thread/auxiliary")
            .and_then(Value::as_bool)
            == Some(true);
        let bound = thread_attached_path(&self.record).is_some_and(Path::is_file);
        let mut unfollowed = auxiliary;
        if bound && !auxiliary {
            let context = self.context.clone();
            let record = self.record.clone();
            let thread_id = resumed.clone();
            let switch = tokio::task::spawn_blocking(move || match thread_id {
                Some(thread_id) => crate::conversation::follow(&context, &record, &thread_id),
                None => crate::conversation::observe_refused_resume(&context, &record, &requested)
                    .map(|()| Switch::Bound),
            })
            .await
            .map_err(|_| "conversation switch worker failed".to_string())?
            .unwrap_or_else(|error| {
                eprintln!(
                    "warning: Codex conversation switch was not followed: {}",
                    error.code()
                );
                Switch::Unfollowed
            });
            if switch == Switch::Followed {
                self.enqueue_acknowledged_server(value, resumed).await?;
                self.requires_thread_binding = false;
                return Ok(());
            }
            unfollowed = switch == Switch::Unfollowed;
        }
        // After an error the TUI stays in the thread that it showed before.
        if bound
            && unfollowed
            && let Some(thread_id) = resumed
        {
            self.enqueue(ProxyObservation::Unfollowed(thread_id));
        }
        self.enqueue(ProxyObservation::Server {
            value,
            persisted_thread: None,
            binding_ack: None,
        });
        Ok(())
    }
}

#[cfg(test)]
mod tests;
