//! One bounded tmux observation for the serve read cache.
use super::*;
use crate::{SessionRecord, TmuxRuntimeIdentity, managed_tmux_pane_target};
use std::time::Instant;

pub(crate) const WINDOW: Duration = Duration::from_millis(250);
pub(crate) const COMMAND_TIMEOUT: Duration = Duration::from_secs(1);
const MAX_INVENTORY_BYTES: usize = 1024 * 1024;
pub(crate) const IDENTITY_FORMAT: &str =
    "#{pid}|#{session_id}|#{session_created}|#{pane_id}|#{pane_pid}";

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) struct PaneIdentity {
    server_pid: u32,
    session_id: String,
    session_created: u64,
    pane_id: String,
    pane_pid: i32,
}

impl PaneIdentity {
    pub(crate) fn parse(fields: [&str; 5]) -> Option<Self> {
        let [server_pid, session_id, created, pane_id, pane_pid] = fields;
        let server_pid: u32 = server_pid.parse().ok()?;
        let session_created: u64 = created.parse().ok()?;
        let pane_pid = pane_pid.parse().ok()?;
        (server_pid > 1
            && session_created > 0
            && crate::valid_tmux_session_id(session_id)
            && crate::valid_tmux_pane_id(pane_id)
            && pane_pid > 1)
            .then(|| Self {
                server_pid,
                session_id: session_id.to_owned(),
                session_created,
                pane_id: pane_id.to_owned(),
                pane_pid,
            })
    }

    pub(crate) fn matches_runtime(&self, expected: &TmuxRuntimeIdentity) -> bool {
        self.session_id == expected.session_id
            && self.pane_id == expected.pane_id
            && self.pane_pid == expected.pane_pid
    }
}

pub(crate) struct Snapshot {
    pub(crate) inventory: TmuxSessionSnapshots,
    started: Instant,
    managed: BTreeMap<String, PaneIdentity>,
    server_available: bool,
}

impl Snapshot {
    pub(crate) fn fresh_for_admission(&self) -> bool {
        self.server_available && self.started.elapsed() < WINDOW
    }

    pub(crate) fn managed(&self, session: &str) -> Option<&PaneIdentity> {
        self.managed.get(session)
    }
}

pub(crate) fn refresh(tmux: &Path) -> Option<Snapshot> {
    let started = Instant::now();
    let started_at = Timestamp::now();
    let mut command = Command::new(tmux);
    command
        .env("LC_ALL", "C")
        .args(["list-panes", "-a", "-F"])
        .arg(format!(
            "{TMUX_SESSION_SNAPSHOT_FORMAT}|{IDENTITY_FORMAT}|#{{window_index}}|#{{pane_index}}"
        ));
    let output = crate::run_output_with_timeout_and_strict_cap(
        command,
        COMMAND_TIMEOUT,
        MAX_INVENTORY_BYTES,
    )
    .ok()?;
    let server_available = output.status.success();
    if !server_available && !tmux_output_reports_absent(&output) {
        return None;
    }

    let mut fork_candidates = BTreeSet::new();
    let mut activities = BTreeMap::new();
    let mut managed = BTreeMap::new();
    let raw = String::from_utf8_lossy(&output.stdout);
    for line in raw.lines() {
        // Names may contain pipes. All other fields have fixed positions.
        let fields: Vec<_> = line.rsplitn(9, '|').collect();
        let &[
            pane_index,
            window_index,
            pane_pid,
            pane_id,
            created,
            session_id,
            server_pid,
            activity,
            session,
        ] = fields.as_slice()
        else {
            return None;
        };
        let identity = PaneIdentity::parse([server_pid, session_id, created, pane_id, pane_pid])?;

        let activity = snapshot_activity(session, activity, &mut fork_candidates);
        activities
            .entry(session.to_owned())
            .and_modify(|current: &mut Option<i64>| *current = (*current).max(activity))
            .or_insert(activity);
        if window_index == "0" && pane_index == "0" {
            managed.insert(session.to_owned(), identity);
        }
    }

    Some(Snapshot {
        inventory: TmuxSessionSnapshots {
            started_at,
            fork_candidates,
            sessions: activities
                .into_iter()
                .map(|(session, activity)| {
                    (
                        session,
                        TmuxSessionSnapshot {
                            last_terminal_activity_at: activity
                                .and_then(format_tmux_window_activity),
                        },
                    )
                })
                .collect(),
        },
        started,
        managed,
        server_available,
    })
}

pub(crate) fn live_identity(tmux: &Path, record: &SessionRecord) -> Option<PaneIdentity> {
    let mut command = Command::new(tmux);
    command
        .env("LC_ALL", "C")
        .args(["display-message", "-p", "-t"])
        .arg(managed_tmux_pane_target(&record.tmux_session))
        .arg(IDENTITY_FORMAT);
    let output =
        crate::run_output_with_timeout_and_strict_cap(command, COMMAND_TIMEOUT, 1024).ok()?;
    if !output.status.success() {
        return None;
    }
    let raw = std::str::from_utf8(&output.stdout).ok()?;
    let fields: Vec<_> = raw.trim_end().split('|').collect();
    PaneIdentity::parse(fields.try_into().ok()?)
}
