//! A `/resume` typed in the Codex TUI of an app-server session.
use super::*;
use crate::conversation::Switch;

impl ProxyObserver {
    /// Whether the message belongs to a thread that the TUI opened but this
    /// session does not follow. It is no evidence for the bound thread.
    pub(super) fn shows_unfollowed(&mut self, record: &SessionRecord, value: &Value) -> bool {
        let Some(thread_id) = value
            .pointer("/params/threadId")
            .and_then(Value::as_str)
            .filter(|thread_id| self.unfollowed_threads.contains(*thread_id))
        else {
            return false;
        };
        let bound = thread_attached_path(record)
            .and_then(|path| fs::read_to_string(path).ok())
            .is_some_and(|bound| bound == projected_thread_binding(thread_id));
        if bound {
            // `rebind` moved the session to it, so the projection follows.
            self.unfollowed_threads.remove(thread_id);
            self.reducer = Some(FailureReducer::new(thread_id));
            self.pending_attention_requests.clear();
        }
        !bound
    }
}

impl ProxyProjection {
    /// Track a request that opens an existing thread, or a `thread/fork`, which
    /// also opens a side chat and names no thread to resume.
    pub(super) fn track_resume(&mut self, value: &Value) {
        let method = value.get("method").and_then(Value::as_str);
        if matches!(method, Some("thread/resume" | "thread/fork"))
            && let Some(key) = value.get("id").and_then(json_id_key)
            && let Some(thread_id) = value.pointer("/params/threadId").and_then(Value::as_str)
            && protocol_id_is_valid(thread_id)
            && self.pending_thread_resumes.len() < MAX_REDUCER_PENDING_TURNS
        {
            self.pending_thread_resumes.insert(
                key,
                (method == Some("thread/resume")).then(|| thread_id.into()),
            );
        }
    }

    /// The tracked request that this response answers, with the thread to
    /// resume.
    pub(super) fn answered_resume(&mut self, value: &Value) -> Option<Option<String>> {
        self.pending_thread_resumes
            .remove(&value.get("id").and_then(json_id_key)?)
    }

    /// Follow the resumed thread before the response reaches the TUI, so its
    /// first turn already belongs to the binding. Unlike a new thread, a switch
    /// that cannot be bound is shown and does not end the TUI connection.
    pub(super) async fn observe_resume_response(
        &mut self,
        value: Value,
        requested: Option<String>,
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
        if bound
            && !auxiliary
            && let Some(requested) = requested
        {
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
