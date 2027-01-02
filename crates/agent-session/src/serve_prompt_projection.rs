//! Bounded incremental prompt and message projection for session lists.
use super::*;

pub(in crate::serve) type ProviderLastPromptTrackerOpener = dyn Fn(
        ProviderPromptSource,
        crate::notice::launch::Lookup<crate::notice::launch::BoundRow>,
        Option<crate::conversation::clear_card::Receipt>,
        Option<std::path::PathBuf>,
        Option<String>,
    ) -> Option<ProviderLastPromptTracker>
    + Send
    + Sync;

impl ProviderPromptDiscoveryRegistry {
    #[cfg(test)]
    pub(in crate::serve) fn with_resolver_and_tracker_opener<F, G>(
        resolver: F,
        tracker_opener: G,
    ) -> Self
    where
        F: Fn(&crate::SessionRecord) -> Option<ProviderPromptSource> + Send + Sync + 'static,
        G: Fn(
                ProviderPromptSource,
                crate::notice::launch::Lookup<crate::notice::launch::BoundRow>,
                Option<crate::conversation::clear_card::Receipt>,
                Option<std::path::PathBuf>,
                Option<String>,
            ) -> Option<ProviderLastPromptTracker>
            + Send
            + Sync
            + 'static,
    {
        Self {
            entries: tokio::sync::Mutex::new(HashMap::new()),
            resolver: Arc::new(resolver),
            scan_permits: Arc::new(tokio::sync::Semaphore::new(
                PROVIDER_PROMPT_DISCOVERY_MAX_CONCURRENT_SCANS,
            )),
            tracker_opener: Arc::new(tracker_opener),
            recovery_permits: Arc::new(tokio::sync::Semaphore::new(
                PROVIDER_PROMPT_RECOVERY_MAX_CONCURRENT_SCANS,
            )),
        }
    }

    pub(in crate::serve) async fn last_prompt_projection(
        &self,
        record: &crate::SessionRecord,
        state_dir: Option<&std::path::Path>,
    ) -> Option<LastPromptProjection> {
        let key = ProviderPromptDiscoveryKey::from_record(record)?;
        let source = match self.cached_source_or_start_scan(record, &key).await {
            Ok(source) => source,
            Err(projection) => return Some(*projection),
        };
        let Some(slot) = self.entries.lock().await.get(&key).cloned() else {
            return Some(LastPromptProjection {
                state: LastPromptState::Unavailable,
                continuity: None,
                prompt: None,
                message: None,
            });
        };
        let (tracker_cell, unavailable_until_current, continuity) = {
            let mut state = slot.lock().await;
            if state.last_prompt_in_flight {
                return Some(LastPromptProjection {
                    state: if state.last_prompt_invalidated {
                        LastPromptState::Unavailable
                    } else {
                        LastPromptState::Pending
                    },
                    continuity: Some(state.last_prompt_continuity.clone()),
                    prompt: None,
                    message: None,
                });
            }
            state.last_prompt_in_flight = true;
            (
                state.last_prompt_tracker.clone(),
                state.last_prompt_invalidated,
                state.last_prompt_continuity.clone(),
            )
        };
        let tracker_opener = self.tracker_opener.clone();
        let recovery_permits = self.recovery_permits.clone();
        let state_dir = state_dir.map(std::path::Path::to_path_buf);
        let record = record.clone();
        // The work owns its single-flight completion. Dropping a list request
        // must not leave the slot pending after its blocking refresh finishes.
        tokio::spawn(async move {
            let task_cell = tracker_cell.clone();
            let cached_source = source.clone();
            let cached_state = state_dir.clone();
            let cached_record = record.clone();
            let cached_opener = tracker_opener.clone();
            let (cached, message) = tokio::task::spawn_blocking(move || {
                let Ok(mut tracker) = task_cell.lock() else {
                    return (ProviderLastPromptRefresh::Invalidated, None);
                };
                rebind_late_launch(
                    &mut tracker,
                    cached_state.as_deref(),
                    &cached_record,
                    &cached_source,
                    &cached_opener,
                );
                let Some(tracker) = tracker.as_mut() else {
                    return (ProviderLastPromptRefresh::Pending, None);
                };
                let refresh = tracker.cached_refresh();
                let message = if matches!(refresh, ProviderLastPromptRefresh::Current(_)) {
                    tracker.last_message()
                } else {
                    None
                };
                (refresh, message)
            })
            .await
            .unwrap_or((ProviderLastPromptRefresh::Invalidated, None));
            match cached {
                ProviderLastPromptRefresh::Current(prompt) => {
                    let mut state = slot.lock().await;
                    if Arc::ptr_eq(&state.last_prompt_tracker, &tracker_cell) {
                        state.last_prompt_in_flight = false;
                        state.last_prompt_invalidated = false;
                        Some(LastPromptProjection {
                            state: LastPromptState::Current,
                            continuity: Some(state.last_prompt_continuity.clone()),
                            prompt,
                            message,
                        })
                    } else {
                        Some(LastPromptProjection {
                            state: LastPromptState::Unavailable,
                            continuity: Some(state.last_prompt_continuity.clone()),
                            prompt: None,
                            message: None,
                        })
                    }
                }
                ProviderLastPromptRefresh::Pending => {
                    Self::spawn_last_prompt_refresh(
                        slot,
                        tracker_cell,
                        source,
                        tracker_opener,
                        recovery_permits,
                        state_dir,
                        record,
                    );
                    Some(LastPromptProjection {
                        state: if unavailable_until_current {
                            LastPromptState::Unavailable
                        } else {
                            LastPromptState::Pending
                        },
                        continuity: Some(continuity),
                        prompt: None,
                        message: None,
                    })
                }
                ProviderLastPromptRefresh::Invalidated => {
                    let mut state = slot.lock().await;
                    if Arc::ptr_eq(&state.last_prompt_tracker, &tracker_cell) {
                        state.source = None;
                        state.last_prompt_tracker = Arc::new(StdMutex::new(None));
                        state.last_prompt_in_flight = false;
                        state.last_prompt_invalidated = true;
                        state.last_prompt_continuity = uuid::Uuid::new_v4().simple().to_string();
                        state.next_scan_at = None;
                        state.backoff = PROVIDER_PROMPT_PENDING_POLL_INTERVAL;
                    }
                    Some(LastPromptProjection {
                        state: LastPromptState::Unavailable,
                        continuity: Some(state.last_prompt_continuity.clone()),
                        prompt: None,
                        message: None,
                    })
                }
            }
        })
        .await
        .ok()
        .flatten()
    }

    #[cfg(test)]
    pub(in crate::serve) async fn last_prompt(
        &self,
        record: &crate::SessionRecord,
    ) -> Option<LastPrompt> {
        self.last_prompt_projection(record, None)
            .await
            .and_then(|projection| projection.prompt)
    }

    fn spawn_last_prompt_refresh(
        slot: Arc<tokio::sync::Mutex<ProviderPromptDiscoverySlot>>,
        tracker_cell: Arc<StdMutex<Option<ProviderLastPromptTracker>>>,
        source: ProviderPromptSource,
        tracker_opener: Arc<ProviderLastPromptTrackerOpener>,
        recovery_permits: Arc<tokio::sync::Semaphore>,
        state_dir: Option<PathBuf>,
        record: crate::SessionRecord,
    ) {
        tokio::spawn(async move {
            loop {
                let Ok(_permit) = recovery_permits.clone().acquire_owned().await else {
                    let mut state = slot.lock().await;
                    if Arc::ptr_eq(&state.last_prompt_tracker, &tracker_cell) {
                        state.last_prompt_in_flight = false;
                        state.last_prompt_invalidated = true;
                        state.last_prompt_continuity = uuid::Uuid::new_v4().simple().to_string();
                    }
                    return;
                };
                let task_cell = tracker_cell.clone();
                let task_source = source.clone();
                let task_opener = tracker_opener.clone();
                let task_state = state_dir.clone();
                let task_record = record.clone();
                let refresh = tokio::task::spawn_blocking(move || {
                    let Ok(mut tracker) = task_cell.lock() else {
                        return ProviderLastPromptRefresh::Invalidated;
                    };
                    if tracker.is_none() {
                        let stamp = task_state.as_deref().map(|state| {
                            crate::provider_prompt::NoticeEvidenceStamp::read(state, &task_record)
                        });
                        let binding = task_state
                            .as_deref()
                            .and_then(|state| {
                                let provider = task_record.provider_resume.as_ref()?;
                                Some(crate::notice::launch::binding_for_source(
                                    state,
                                    &provider.provider,
                                    &provider.session_id,
                                    crate::session_agent_profile(&task_record),
                                    task_source.path(),
                                    std::time::Instant::now() + Duration::from_secs(2),
                                ))
                            })
                            .unwrap_or(crate::notice::launch::Lookup::Missing);
                        let card = task_state.as_deref().and_then(|state| {
                            let provider = task_record.provider_resume.as_ref()?;
                            crate::conversation::clear_card::receipt_of_session(
                                state,
                                &task_record.id,
                                &provider.provider,
                                &provider.session_id,
                            )
                        });
                        *tracker = task_opener(
                            task_source.clone(),
                            binding,
                            card,
                            task_state.clone(),
                            crate::session_agent_profile(&task_record).map(str::to_owned),
                        );
                        if let Some(open) = tracker.as_mut() {
                            open.set_evidence_stamp(stamp);
                        }
                    } else {
                        rebind_late_launch(
                            &mut tracker,
                            task_state.as_deref(),
                            &task_record,
                            &task_source,
                            &task_opener,
                        );
                    }
                    let Some(tracker) = tracker.as_mut() else {
                        return ProviderLastPromptRefresh::Invalidated;
                    };
                    tracker.refresh()
                })
                .await
                .unwrap_or(ProviderLastPromptRefresh::Invalidated);
                drop(_permit);

                let mut state = slot.lock().await;
                if !Arc::ptr_eq(&state.last_prompt_tracker, &tracker_cell) {
                    return;
                }
                match refresh {
                    ProviderLastPromptRefresh::Current(_) => {
                        state.last_prompt_in_flight = false;
                        return;
                    }
                    ProviderLastPromptRefresh::Pending => {
                        drop(state);
                        tokio::task::yield_now().await;
                    }
                    ProviderLastPromptRefresh::Invalidated => {
                        state.source = None;
                        state.last_prompt_tracker = Arc::new(StdMutex::new(None));
                        state.last_prompt_in_flight = false;
                        state.last_prompt_invalidated = true;
                        state.last_prompt_continuity = uuid::Uuid::new_v4().simple().to_string();
                        state.next_scan_at = None;
                        state.backoff = PROVIDER_PROMPT_PENDING_POLL_INTERVAL;
                        return;
                    }
                }
            }
        });
    }
}

/// Reopen the tracker when a launch notice or a clear-card receipt becomes
/// readable after it was opened, so the late digest binds the first rows.
fn rebind_late_launch(
    tracker: &mut Option<ProviderLastPromptTracker>,
    state: Option<&std::path::Path>,
    record: &crate::SessionRecord,
    source: &ProviderPromptSource,
    opener: &Arc<ProviderLastPromptTrackerOpener>,
) {
    let Some(open) = tracker.as_ref() else { return };
    let awaiting_launch = open.needs_launch_binding();
    let awaiting_card = !open.has_card();
    if !awaiting_launch && !awaiting_card {
        return;
    }
    let Some(state) = state else { return };
    let Some(provider) = record.provider_resume.as_ref() else {
        return;
    };
    let existing_card = open.card().cloned();
    let card = if awaiting_card {
        crate::conversation::clear_card::receipt_of_session(
            state,
            &record.id,
            &provider.provider,
            &provider.session_id,
        )
    } else {
        existing_card
    };
    let card_appeared = awaiting_card && card.is_some();
    let incomplete = open.is_incomplete_lookup();
    let pending_pair = open.has_pending_pair();
    let unbound_header = open.has_unbound_header_prompt();
    let current_stamp = crate::provider_prompt::NoticeEvidenceStamp::read(state, record);
    let evidence_changed = open.evidence_stamp() != Some(&current_stamp);
    let launch_changed = open
        .evidence_stamp()
        .is_some_and(|previous| current_stamp.launch_changed(previous));
    let launch_ready = incomplete
        || pending_pair
        || launch_changed
        || (unbound_header && evidence_changed)
        || (open.awaiting_launch_growth()
            && current_stamp.needs_first_frame(&state.join("sessions").join(&record.id)));
    if !launch_ready && !card_appeared {
        return;
    }
    let binding = crate::notice::launch::binding_for_source(
        state,
        &provider.provider,
        &provider.session_id,
        crate::session_agent_profile(record),
        source.path(),
        std::time::Instant::now() + Duration::from_secs(2),
    );
    if !incomplete
        && !pending_pair
        && !(unbound_header && evidence_changed)
        && matches!(binding, crate::notice::launch::Lookup::Missing)
        && !card_appeared
    {
        // An ordinary submission can settle its origin without changing the preview.
        if launch_changed && let Some(open) = tracker.as_mut() {
            open.set_evidence_stamp(Some(current_stamp));
        }
        return;
    }
    if incomplete && !unbound_header && binding.is_incomplete() {
        return;
    }
    *tracker = opener(
        source.clone(),
        binding,
        card,
        Some(state.to_path_buf()),
        crate::session_agent_profile(record).map(str::to_owned),
    );
    if let Some(open) = tracker.as_mut() {
        open.set_evidence_stamp(Some(current_stamp));
    }
}

#[cfg(test)]
#[test]
fn initial_prompt_submission_rechecks_a_stationary_transcript() {
    use crate::notice::{initial_prompt, launch::Lookup};
    use crate::provider_prompt::{NoticeEvidenceStamp, ProviderKind};
    use pretty_assertions::assert_eq;

    let tmp = tempfile::tempdir().unwrap();
    let context = crate::CliContext {
        state_dir: tmp.path().join("state"),
        host: None,
    };
    let record =
        crate::serve::tests::provider_discovery_record("early", "early-pane", "early-launch", 1);
    let dir = crate::session_dir(&context, &record.id);
    crate::ensure_private_dir(&dir).unwrap();
    crate::write_session_record(&context, &record).unwrap();
    let id = &record.provider_resume.as_ref().unwrap().session_id;
    let path = tmp.path().join("prompt.jsonl");
    let prompt = "ordinary initial task";
    let row = serde_json::json!({"type":"user","sessionId":id,"isSidechain":false,"message":{"role":"user","content":prompt}});
    std::fs::write(&path, format!("{row}\n")).unwrap();
    initial_prompt::prepare(&context, &record, prompt, false).unwrap();
    let source = ProviderPromptSource::test_path(ProviderKind::Claude, id, path);
    let opener: Arc<ProviderLastPromptTrackerOpener> =
        Arc::new(ProviderLastPromptTracker::open_source_unvalidated);
    let mut tracker = opener(
        source.clone(),
        Lookup::Missing,
        None,
        Some(context.state_dir.clone()),
        None,
    );
    tracker
        .as_mut()
        .unwrap()
        .set_evidence_stamp(Some(NoticeEvidenceStamp::read(&context.state_dir, &record)));
    let marker = dir.join(initial_prompt::ORDINARY);
    let read =
        || serde_json::from_slice::<serde_json::Value>(&std::fs::read(&marker).unwrap()).unwrap();
    initial_prompt::submitted(&context, &record, prompt, false).unwrap();
    rebind_late_launch(
        &mut tracker,
        Some(&context.state_dir),
        &record,
        &source,
        &opener,
    );
    assert_eq!(read()["state"], "accepted");
}
