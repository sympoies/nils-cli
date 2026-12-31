use super::*;
use tokio::time::{Instant, sleep_until};

const MAX_RETRY_DELAY: Duration = Duration::from_secs(15);

fn accept_change(
    change: Option<ActivityChange>,
    controls: &ActivityChangeLoopControls,
    lifecycle: &watch::Sender<ActivityBrokerLifecycle>,
) -> bool {
    let warning = match change {
        None => "activity filesystem notification channel closed; activity stream disabled",
        Some(ActivityChange::RootLost)
            if !controls.watch_rearm.as_ref().is_some_and(|rearm| rearm()) =>
        {
            "activity sessions root watch could not be re-armed; activity stream disabled"
        }
        Some(_) => return true,
    };
    degrade_activity_broker(lifecycle, warning);
    false
}

pub(super) fn schedule_retry(
    lifecycle: &watch::Sender<ActivityBrokerLifecycle>,
    delay: Duration,
    code: &str,
) -> Option<String> {
    let mut first_failure = false;
    lifecycle.send_if_modified(|state| {
        first_failure = *state == ActivityBrokerLifecycle::Ready;
        if !first_failure && !matches!(state, ActivityBrokerLifecycle::Retrying(_)) {
            return false;
        }
        *state = ActivityBrokerLifecycle::Retrying(Instant::now() + delay);
        true
    });
    first_failure.then(|| {
        format!(
            "warning: {} activity stream snapshot refresh failed code={code}; retrying",
            activity_observed_at()
        )
    })
}

pub(super) async fn activity_change_loop_inner(
    log: Arc<ActivityEventLog>,
    lifecycle: watch::Sender<ActivityBrokerLifecycle>,
    session_collector: SessionCollector,
    context: CliContext,
    tmux_bin: PathBuf,
    mut changes: mpsc::Receiver<ActivityChange>,
    controls: ActivityChangeLoopControls,
) {
    let mut lifecycle_rx = lifecycle.subscribe();
    let mut shadow_poll = activity_stream::shadow_refresh_interval();
    shadow_poll.tick().await;
    let mut earliest = Instant::now();
    let mut delay = ACTIVITY_STREAM_MAX_REFRESH_CADENCE;
    let mut dirty = false;
    loop {
        let state = *lifecycle_rx.borrow_and_update();
        let retry_at = match state {
            ActivityBrokerLifecycle::Retrying(deadline) => Some(deadline),
            ActivityBrokerLifecycle::Ready => None,
            _ => return,
        };
        if retry_at.is_none() && !dirty {
            let change = tokio::select! {
                biased;
                _ = lifecycle_rx.changed() => return,
                change = changes.recv() => change,
                _ = shadow_poll.tick() => Some(ActivityChange::Refresh),
            };
            if !accept_change(change, &controls, &lifecycle) {
                return;
            }
        }

        // A retry already includes every change before its deadline. Neither
        // the quiet window nor a busy notification queue may move it.
        let now = Instant::now();
        let limit = if earliest > now {
            earliest
        } else {
            now + ACTIVITY_STREAM_MAX_REFRESH_CADENCE
        };
        let mut deadline =
            retry_at.unwrap_or_else(|| (now + ACTIVITY_STREAM_DEBOUNCE).clamp(earliest, limit));
        loop {
            tokio::select! {
                biased;
                _ = lifecycle_rx.changed() => return,
                _ = sleep_until(deadline) => break,
                change = changes.recv() => {
                    if !accept_change(change, &controls, &lifecycle) {
                        return;
                    }
                    if retry_at.is_none() {
                        deadline = (Instant::now() + ACTIVITY_STREAM_DEBOUNCE).clamp(earliest, limit);
                    }
                }
            }
        }
        let started_at = Instant::now();
        earliest = started_at + ACTIVITY_STREAM_MAX_REFRESH_CADENCE;
        if let Some(observer) = &controls.refresh_started {
            let _ = observer.send(started_at);
        }
        let result = claude_completion::activity_refresh_snapshot(
            session_collector.clone(),
            context.clone(),
            tmux_bin.clone(),
        )
        .await;

        // Check the capacity-one queue before restoring service. A lost root
        // must be rearmed first and changes during collection need another scan.
        if changes.is_closed() {
            accept_change(None, &controls, &lifecycle);
            return;
        }
        let queued = changes.try_recv().ok();
        dirty = queued.is_some();
        if dirty && !accept_change(queued, &controls, &lifecycle) {
            return;
        }
        match result {
            Ok(sessions) => {
                // Serialize the snapshot and Ready transition with terminal
                // errors from the watcher callback.
                lifecycle.send_if_modified(|state| {
                    if *state == ActivityBrokerLifecycle::Degraded {
                        return false;
                    }
                    log.publish_snapshot(sessions);
                    let recovered = matches!(state, ActivityBrokerLifecycle::Retrying(_));
                    *state = ActivityBrokerLifecycle::Ready;
                    recovered
                });
                delay = ACTIVITY_STREAM_MAX_REFRESH_CADENCE;
                if retry_at.is_some() {
                    shadow_poll.reset();
                }
            }
            Err(code) => {
                if let Some(warning) = schedule_retry(&lifecycle, delay, &code) {
                    eprintln!("{warning}");
                }
                delay = (delay * 2).min(MAX_RETRY_DELAY);
            }
        }
    }
}

pub(super) fn activity_publish_heartbeat_if_ready(
    log: &ActivityEventLog,
    lifecycle: &watch::Sender<ActivityBrokerLifecycle>,
) -> bool {
    let state = lifecycle.borrow();
    if *state != ActivityBrokerLifecycle::Ready {
        return false;
    }
    log.publish_heartbeat();
    true
}

pub(super) async fn activity_heartbeat_loop(
    log: Arc<ActivityEventLog>,
    lifecycle: watch::Sender<ActivityBrokerLifecycle>,
) {
    let mut interval = tokio::time::interval(ACTIVITY_STREAM_HEARTBEAT_INTERVAL);
    let mut lifecycle_rx = lifecycle.subscribe();
    interval.tick().await;
    while *lifecycle_rx.borrow_and_update() != ActivityBrokerLifecycle::Degraded {
        tokio::select! {
            biased;
            _ = lifecycle_rx.changed() => {}
            _ = interval.tick() => {
                activity_publish_heartbeat_if_ready(&log, &lifecycle);
            }
        }
    }
}
