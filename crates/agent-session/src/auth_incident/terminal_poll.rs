//! Cache only passive sampling evidence, never tmux input or runtime authority.
use jiff::Timestamp;

use crate::{SessionRecord, tmux_inventory::quiet_since_sample};

pub(crate) enum TerminalObservation {
    Live(PanePoll),
    Absent,
    Unavailable,
}

#[derive(Default)]
pub(crate) struct PanePoll {
    pub(crate) activity: Option<String>,
    pub(crate) sample: Option<PaneSample>,
}

pub(crate) struct PaneSample {
    launch_id: String,
    generation: u64,
    tmux_session: String,
    activity: String,
    activity_revision: Option<u64>,
    sampled_at: String,
}

impl PanePoll {
    pub(super) fn unchanged(
        &self,
        record: &SessionRecord,
        revision: Option<u64>,
        now: Timestamp,
    ) -> bool {
        let (Some(runtime), Some(sample)) = (&record.runtime, &self.sample) else {
            return false;
        };
        runtime.launch_id == sample.launch_id
            && runtime.generation == sample.generation
            && record.tmux_session == sample.tmux_session
            && revision == sample.activity_revision
            && self.activity.as_deref() == Some(sample.activity.as_str())
            && quiet_since_sample(self.activity.as_deref(), &sample.sampled_at, now)
    }

    pub(super) fn record_sample(
        &mut self,
        record: &SessionRecord,
        revision: Option<u64>,
        sampled_at: Timestamp,
    ) {
        self.sample =
            record
                .runtime
                .as_ref()
                .zip(self.activity.as_ref())
                .map(|(runtime, activity)| PaneSample {
                    launch_id: runtime.launch_id.clone(),
                    generation: runtime.generation,
                    tmux_session: record.tmux_session.clone(),
                    activity: activity.clone(),
                    activity_revision: revision,
                    sampled_at: sampled_at.to_string(),
                });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth_incident::{sample_pane, tests::record};
    use crate::tmux_inventory::QUIET_REPROBE_SECONDS;
    use crate::{CliContext, session_dir, write_session_record};
    use std::{fs, io, os::unix::process::ExitStatusExt, process};

    #[test]
    fn auth_fallback_samples_on_demand_and_drops_stale_incarnations() {
        let tmp = tempfile::TempDir::new().unwrap();
        let context = CliContext {
            state_dir: tmp.path().join("state"),
            host: None,
        };
        let mut record = record();
        fs::create_dir_all(session_dir(&context, &record.id)).unwrap();
        write_session_record(&context, &record).unwrap();
        // The test sets both the clock and the capture result, so neither host
        // speed nor a second boundary can change what it sees.
        let at = |millis: i64| Timestamp::from_millisecond(1_900_000_000_000 + millis).unwrap();
        let captures =
            |record: &SessionRecord, pane: &mut PanePoll, revision, millis, succeeds: bool| {
                let mut captured = false;
                sample_pane(&context, record, pane, revision, at(millis), || {
                    captured = true;
                    if !succeeds {
                        return Err(io::ErrorKind::TimedOut.into());
                    }
                    Ok(process::Output {
                        status: process::ExitStatus::from_raw(0),
                        stdout: b"idle\n".to_vec(),
                        stderr: Vec::new(),
                    })
                })
                .unwrap();
                captured
            };
        let mut pane = PanePoll {
            activity: Some(at(0).to_string()),
            ..Default::default()
        };

        assert!(captures(&record, &mut pane, None, 10_000, false));
        assert!(
            captures(&record, &mut pane, None, 10_999, true),
            "a timed-out capture must not be cached"
        );
        assert!(
            !captures(&record, &mut pane, None, 11_000, true),
            "a quiet pane must be reused across a second boundary"
        );
        assert!(
            captures(&record, &mut pane, Some(1), 11_000, true),
            "a hook revision must invalidate the sample"
        );
        let expiry = 11_000 + QUIET_REPROBE_SECONDS * 1_000;
        assert!(!captures(&record, &mut pane, Some(1), expiry - 1, true));
        assert!(
            captures(&record, &mut pane, Some(1), expiry, true),
            "an idle sample must expire"
        );

        pane.activity = Some(at(1_000).to_string());
        assert!(
            captures(&record, &mut pane, Some(1), expiry, true),
            "new pane activity must invalidate the sample"
        );

        record.runtime.as_mut().unwrap().launch_id = "replacement".into();
        write_session_record(&context, &record).unwrap();
        assert!(
            captures(&record, &mut pane, Some(1), expiry, true),
            "a replaced runtime must invalidate the sample"
        );
    }
}
