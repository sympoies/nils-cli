//! A delete removes the record that names the transcripts of a session. This
//! note keeps those names for a later run. It holds no message text.

use std::fs::{self, DirBuilder};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

use jiff::{SignedDuration, Timestamp};
use serde::{Deserialize, Serialize};

use super::Session;
use crate::{CliContext, CliError, SessionRecord};

const SCHEMA: &str = "agent-session.deleted-transcripts.v1";
/// Claude keeps a transcript this long by default.
const KEPT: SignedDuration = SignedDuration::from_hours(30 * 24);

#[derive(Serialize, Deserialize)]
struct Content {
    schema_version: String,
    deleted_at: String,
    #[serde(flatten)]
    session: Session,
}

pub(super) struct Note {
    path: PathBuf,
    expired: bool,
    pub(super) session: Session,
    /// The delete has not removed the record yet, so the last turn can change.
    pub(super) recorded: bool,
}

fn dir(context: &CliContext) -> PathBuf {
    context.state_dir.join("archive-reconcile/deleted")
}

/// Write the note of a session that a delete is about to remove. The delete
/// continues without it.
pub(crate) fn note(context: &CliContext, record: &SessionRecord) {
    let Some(session) = Session::of(context, record) else {
        return;
    };
    if !session.is_archived() || session.current.is_none() && session.earlier.is_empty() {
        return;
    }
    if write(&dir(context), session).is_err() {
        eprintln!("warning: archive-delete-note-failed");
    }
}

fn write(dir: &Path, session: Session) -> Result<(), CliError> {
    // A later session can have the same id.
    let name = format!("{}.{}.json", session.id, session.created_at);
    let content = Content {
        schema_version: SCHEMA.into(),
        deleted_at: Timestamp::now().to_string(),
        session,
    };
    let failed = |error: std::io::Error| CliError::runtime("io", error.to_string(), None);
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
        .map_err(failed)?;
    let bytes = serde_json::to_vec(&content).map_err(|error| failed(error.into()))?;
    crate::write_private_file(&dir.join(name), &bytes)
}

pub(super) fn notes(context: &CliContext, failures: &mut Vec<String>) -> Vec<Note> {
    let mut notes = Vec::new();
    for entry in fs::read_dir(dir(context)).into_iter().flatten().flatten() {
        let path = entry.path();
        // Any other name is an unfinished write.
        if !path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            continue;
        }
        let content = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Content>(&bytes).ok())
            .filter(|content| content.schema_version == SCHEMA)
            .and_then(|content| Some((content.deleted_at.parse::<Timestamp>().ok()?, content)));
        match content {
            Some((deleted_at, content)) => notes.push(Note {
                path,
                expired: Timestamp::now().duration_since(deleted_at) > KEPT,
                session: content.session,
                recorded: false,
            }),
            None => failures.push(format!("{}: unreadable note", path.display())),
        }
    }
    notes
}

/// Remove the notes that are too old and return their number. A host without a
/// periodic run has no other run that does this.
pub(crate) fn remove_expired(context: &CliContext) -> usize {
    notes(context, &mut Vec::new())
        .iter()
        .filter_map(|note| note.settle(false))
        .count()
}

impl Note {
    /// Remove the note after a run that stored everything, or when the provider
    /// has probably removed the transcripts. The second case is a failure.
    pub(super) fn settle(&self, complete: bool) -> Option<String> {
        let settled = complete && !self.recorded;
        if !settled && !self.expired {
            return None;
        }
        let path = self.path.display();
        match fs::remove_file(&self.path) {
            Err(error) => Some(format!("{path}: {error}")),
            Ok(()) if settled => None,
            Ok(()) => Some(format!("{path}: expired before its turns were stored")),
        }
    }
}
