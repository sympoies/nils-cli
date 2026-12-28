//! Removal of the rows of a session or of a speaker. Marks beside the archive
//! keep the removed rows out.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::batch::{Removal, months, remove_rows};
use crate::key::dedup_id;
use crate::lock::{IMPORT_WAIT, Lock};
use crate::writer::{private_dir, spool_dir, spool_lock};
use crate::{ArchiveConfig, Cls, Row};

/// The harness and the provider id of a conversation.
pub type Conversation = (String, String);

/// The mark of one session. It holds no message text.
#[derive(Debug, Serialize, Deserialize)]
struct Mark {
    v: u8,
    session_id: String,
    removed_at: String,
    /// What the session ran. A later session can own these conversations.
    conversations: BTreeSet<Conversation>,
}

/// A session to remove, and the conversations that its records name.
#[derive(Debug, Clone, Default)]
pub struct Session {
    pub id: String,
    pub conversations: BTreeSet<Conversation>,
}

fn dir(archive: &Path) -> PathBuf {
    let mut path = archive.as_os_str().to_owned();
    path.push(".removed");
    path.into()
}

fn mark_file(archive: &Path, session: &str) -> PathBuf {
    dir(archive).join(format!("{session}.json"))
}

/// Has one empty file for each removed row, named after its `id`.
fn row_marks(archive: &Path) -> PathBuf {
    dir(archive).join("rows")
}

/// The marks of a host.
#[derive(Default)]
pub(crate) struct Marks {
    sessions: BTreeSet<String>,
    conversations: BTreeSet<Conversation>,
    rows: BTreeSet<String>,
}

impl Marks {
    /// A mark that cannot be read is an error, because its rows could return.
    pub(crate) fn load(archive: &Path) -> io::Result<Self> {
        let mut marks = Self::default();
        let entries = match fs::read_dir(dir(archive)) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(marks),
            entries => entries?,
        };
        marks.rows = marked_rows(archive)?;
        for entry in entries {
            let path = entry?.path();
            // Any other name is an unfinished write.
            if path
                .extension()
                .is_some_and(|extension| extension == "json")
            {
                let mark = read(&path)?;
                marks.sessions.insert(mark.session_id);
                marks.conversations.extend(mark.conversations);
            }
        }
        Ok(marks)
    }

    /// Whether import and reconcile hold `row` back. They name the owner of a
    /// conversation, which can be another session than the one that ran the
    /// turn, so the conversation counts too.
    pub(crate) fn hold(&self, row: &Row) -> bool {
        let id = row.provider_session_id.clone().unwrap_or_default();
        self.sessions.contains(&row.session_id)
            || self.conversations.contains(&(row.harness.clone(), id))
            || self.rows.contains(&row.id)
    }
}

fn marked_rows(archive: &Path) -> io::Result<BTreeSet<String>> {
    match fs::read_dir(row_marks(archive)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        rows => rows?
            .map(|row| Ok(row?.file_name().to_string_lossy().into_owned()))
            .collect(),
    }
}

fn read(path: &Path) -> io::Result<Mark> {
    serde_json::from_slice(&fs::read(path)?)
        .map_err(|error| io::Error::other(format!("{}: {error}", path.display())))
}

/// Whether each row was removed or belongs to a removed session. A caller that writes holds
/// the lock of the month, so a removal either finds the row or is seen here.
pub(crate) fn refused(archive: &Path, rows: &[Row]) -> io::Result<Vec<bool>> {
    // Only import and reconcile name a batch.
    if rows.iter().any(|row| row.batch.is_some()) {
        let marks = Marks::load(archive)?;
        return Ok(rows.iter().map(|row| marks.hold(row)).collect());
    }
    // Live capture names the session that ran the turn. It has little time, so
    // it looks only for the marks of its own rows.
    let marks = row_marks(archive);
    rows.iter()
        .map(|row| {
            let session = mark_file(archive, &row.session_id).try_exists()?;
            Ok(session || marks.join(&row.id).try_exists()?)
        })
        .collect()
}

/// Add `conversations` to the mark of `session`, which is created if needed.
/// A mark that already has them keeps its bytes.
fn mark(archive: &Path, session: &str, conversations: &BTreeSet<Conversation>) -> io::Result<()> {
    let dir = dir(archive);
    private_dir(&dir)?;
    let _lock = Lock::on(File::open(&dir)?, IMPORT_WAIT)?;
    let path = mark_file(archive, session);
    let known = path.try_exists()?;
    let mut mark = match known {
        true => read(&path)?,
        false => Mark {
            v: 1,
            session_id: session.into(),
            removed_at: jiff::Timestamp::now().to_string(),
            conversations: BTreeSet::new(),
        },
    };
    if known && conversations.is_subset(&mark.conversations) {
        return Ok(());
    }
    mark.conversations.extend(conversations.iter().cloned());
    let mut file = tempfile::NamedTempFile::new_in(&dir)?;
    file.write_all(&serde_json::to_vec(&mark)?)?;
    file.as_file().sync_all()?;
    file.persist(&path)?;
    File::open(&dir)?.sync_all()?;
    // The directory itself can be new.
    match dir.parent() {
        Some(parent) => File::open(parent)?.sync_all(),
        None => Ok(()),
    }
}

fn mark_rows(archive: &Path, ids: &BTreeSet<String>) -> io::Result<()> {
    let marks = row_marks(archive);
    private_dir(&marks)?;
    for id in ids {
        let mut options = OpenOptions::new();
        let options = options.write(true).create_new(true).mode(0o600);
        match options.open(marks.join(id)) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            file => file?.sync_all()?,
        }
    }
    for dir in marks.ancestors().take(3) {
        File::open(dir)?.sync_all()?;
    }
    Ok(())
}

/// The rows to remove.
pub enum Selection {
    /// Every row of these sessions, also a later one.
    Sessions(Vec<Session>),
    /// The user rows whose `who` is exactly this, and the answers of these turns.
    Speaker(String),
}

/// What a removal found.
pub struct Removed {
    pub removal: Removal,
    /// Rows that waited in the spool.
    pub spooled: io::Result<usize>,
    /// Rows under other roles that the selection would match.
    pub other_roles: usize,
    /// Prompts under the role that name no speaker. A speaker does not match
    /// them.
    pub no_speaker: usize,
    /// Selected prompts whose provider gave no turn id. An import cannot know
    /// that it reads the same prompt again.
    pub no_turn_id: usize,
}

#[derive(Default)]
struct Spoken {
    ids: BTreeSet<String>,
    no_speaker: BTreeSet<String>,
    no_turn_id: BTreeSet<String>,
}

impl Spoken {
    fn look(&mut self, row: &Value, speaker: &str) {
        let field = |key: &str| row[key].as_str().unwrap_or_default();
        let (id, human) = (field("id"), field("cls") == Cls::Human.as_str());
        // The id becomes the name of a file.
        if field("speaker") != "user" || id.len() != 64 || !is_hex(id) {
            return;
        }
        if row["who"].is_null() && human {
            self.no_speaker.insert(id.into());
        }
        if row["who"] != *speaker {
            return;
        }
        self.ids.insert(id.into());
        if human {
            let turn = field("turn_id");
            let provider = row["provider_session_id"].as_str();
            let provider = provider.unwrap_or(field("session_id"));
            // The answer can be in another month, or can still arrive.
            let answer = dedup_id(field("harness"), provider, turn, Cls::Final);
            self.ids.insert(answer);
            if turn.starts_with("text:") {
                self.no_turn_id.insert(id.into());
            }
        }
    }
}

fn is_hex(id: &str) -> bool {
    id.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Remove the selected rows of `host` under `role`, and mark them so that no
/// writer stores them again. The marks come first: if a removal stops, no row
/// can return, and the next one removes the rest. An error means that no row was
/// removed. Without `execute` the rows are only counted.
pub fn remove(
    config: &ArchiveConfig,
    host: &str,
    role: &str,
    selection: &Selection,
    execute: bool,
) -> io::Result<Removed> {
    let archive = &config.dir;
    let (of_role, others): (Vec<_>, Vec<_>) = months(archive, host)?
        .into_iter()
        .partition(|(of, _)| of == role);
    let nothing = |_: &[Value]| Ok(());
    let mut spoken = Spoken::default();
    if let Selection::Speaker(speaker) = selection {
        let mut look = |row: &Value| {
            spoken.look(row, speaker);
            false
        };
        let read = remove_rows(config, host, of_role.clone(), &mut look, &nothing, false);
        if let Some(failure) = read.failures.into_iter().next() {
            return Err(io::Error::other(failure));
        }
        let mut look = |row: &Value| row["role"] == role && look(row);
        remove_spooled(archive, &mut look, &nothing, false)?;
    }
    if execute {
        match selection {
            Selection::Sessions(sessions) => {
                for session in sessions {
                    mark(archive, &session.id, &session.conversations)?;
                }
            }
            Selection::Speaker(_) => mark_rows(archive, &spoken.ids)?,
        }
    }
    // A removal that stopped can have removed a prompt but not its answer.
    let mut ids = marked_rows(archive)?;
    ids.append(&mut spoken.ids);
    let selected = |row: &Value| match selection {
        Selection::Sessions(sessions) => {
            let mut sessions = sessions.iter();
            sessions.any(|session| row["session_id"] == *session.id)
        }
        Selection::Speaker(_) => row["id"].as_str().is_some_and(|id| ids.contains(id)),
    };
    // A row can name a conversation that no record names any more.
    let before = |rows: &[Value]| {
        let Selection::Sessions(sessions) = selection else {
            return Ok(());
        };
        for session in sessions {
            let of = rows.iter().filter(|row| row["session_id"] == *session.id);
            let ran = of.filter_map(|row| {
                let harness = row["harness"].as_str()?;
                let id = row["provider_session_id"].as_str()?;
                Some((harness.to_owned(), id.to_owned()))
            });
            mark(archive, &session.id, &ran.collect())?;
        }
        Ok(())
    };
    let mut matches = selected;
    let mut removal = remove_rows(config, host, of_role, &mut matches, &before, execute);
    let mut matches = |row: &Value| row["role"] == role && selected(row);
    let spooled = remove_spooled(archive, &mut matches, &before, execute);

    let mut matches = |row: &Value| match selection {
        Selection::Sessions(_) => selected(row),
        Selection::Speaker(speaker) => row["speaker"] == "user" && row["who"] == **speaker,
    };
    let other = remove_rows(config, host, others, &mut matches, &nothing, false);
    removal.failures.extend(other.failures);
    Ok(Removed {
        removal,
        spooled,
        other_roles: other.months.iter().map(|month| month.rows).sum(),
        no_speaker: spoken.no_speaker.difference(&ids).count(),
        no_turn_id: spoken.no_turn_id.len(),
    })
}

fn remove_spooled(
    archive: &Path,
    matches: &mut dyn FnMut(&Value) -> bool,
    before: &dyn Fn(&[Value]) -> io::Result<()>,
    execute: bool,
) -> io::Result<usize> {
    let dir = spool_dir(archive);
    if !dir.try_exists()? {
        return Ok(0);
    }
    let _lock = match execute {
        true => Some(spool_lock(&dir, IMPORT_WAIT)?),
        false => None,
    };
    let mut rows = 0;
    for entry in fs::read_dir(&dir)? {
        let path = entry?.path();
        let content = match fs::read(&path) {
            // A writer without the lock can store and remove its own row.
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            content => content?,
        };
        let Ok(row) = serde_json::from_slice::<Value>(&content) else {
            continue;
        };
        if !matches(&row) {
            continue;
        }
        if execute {
            before(std::slice::from_ref(&row))?;
            match fs::remove_file(&path) {
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                removed => removed?,
            }
        }
        rows += 1;
    }
    if execute && rows != 0 {
        File::open(&dir)?.sync_all()?;
    }
    Ok(rows)
}
