//! Removal of the rows of a session or of a speaker. Marks beside the archive
//! keep the removed rows out.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::batch::{Month, Removal, months, remove_rows, row};
use crate::key::dedup_id;
use crate::lock::{IMPORT_WAIT, Lock};
use crate::writer::{admission_file, private_dir, spool_dir, spool_lock};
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

/// The rows of a speaker under one role.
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
        if field("speaker") != "user" {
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

/// The months of a host under one role, and the spooled rows of this role.
struct Stored<'a> {
    config: &'a ArchiveConfig,
    host: &'a str,
    role: &'a str,
}

impl Stored<'_> {
    fn months(&self) -> io::Result<Vec<(String, String)>> {
        let months = months(&self.config.dir, self.host)?.into_iter();
        Ok(months.filter(|(role, _)| role == self.role).collect())
    }

    fn remove(
        &self,
        months: &[(String, String)],
        matches: &mut dyn FnMut(&Value) -> bool,
        execute: bool,
    ) -> Removal {
        remove_rows(self.config, self.host, months.to_vec(), matches, execute)
    }

    fn remove_spooled(
        &self,
        matches: &mut dyn FnMut(&Value) -> bool,
        execute: bool,
    ) -> io::Result<usize> {
        let mut matches = |row: &Value| row["role"] == *self.role && matches(row);
        remove_spooled(&self.config.dir, &mut matches, execute)
    }

    /// A row can go from the spool to a month meanwhile, so the spool is first.
    fn spoken(&self, speaker: &str) -> io::Result<Spoken> {
        let mut spoken = Spoken::default();
        let mut look = |row: &Value| {
            spoken.look(row, speaker);
            false
        };
        self.remove_spooled(&mut look, false)?;
        let read = self.remove(&self.months()?, &mut look, false);
        match read.failures.into_iter().next() {
            Some(failure) => Err(io::Error::other(failure)),
            None => Ok(spoken),
        }
    }

    /// Mark the sessions, also with the conversations that only their rows
    /// name. Returns the months that could be read.
    fn mark_sessions(
        &self,
        sessions: &[Session],
        failures: &mut Vec<String>,
    ) -> io::Result<Vec<(String, String)>> {
        let archive = &self.config.dir;
        let mut ran: BTreeMap<&str, BTreeSet<Conversation>> = BTreeMap::new();
        let mut look = |row: &Value| {
            if let Some(session) = sessions.iter().find(|of| row["session_id"] == *of.id)
                && let Some(harness) = row["harness"].as_str()
                && let Some(id) = row["provider_session_id"].as_str()
            {
                let conversations = ran.entry(&session.id).or_default();
                conversations.insert((harness.into(), id.into()));
            }
            false
        };
        {
            // A writer that sees the mark drops a spooled row. This lock keeps
            // the row until it was read here.
            let spool = spool_dir(archive);
            private_dir(&spool)?;
            let _lock = spool_lock(&spool, IMPORT_WAIT)?;
            for session in sessions {
                mark(archive, &session.id, &session.conversations)?;
            }
            wait_for_writers(archive)?;
            self.remove_spooled(&mut look, false)?;
        }
        let mut readable = Vec::new();
        for month in self.months()? {
            // The lock of the month waits for a writer that saw no mark.
            let month = [month];
            let read = self.remove(&month, &mut look, true);
            if read.failures.is_empty() {
                readable.extend(month);
            }
            failures.extend(read.failures);
        }
        for (session, conversations) in &ran {
            mark(archive, session, conversations)?;
        }
        Ok(readable)
    }
}

/// Wait until each writer that saw no mark has saved its receipts.
fn wait_for_writers(archive: &Path) -> io::Result<()> {
    Lock::on(admission_file(archive)?, IMPORT_WAIT).map(drop)
}

/// Remove the selected rows of `host` under `role`, and mark them so that no
/// writer stores them again. All marks come first: if a removal stops, no row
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
    let stored = Stored { config, host, role };
    let roles = roles(archive, host)?;
    let mut removal = Removal::default();
    let mut spoken = Spoken::default();
    if let Selection::Speaker(speaker) = selection {
        spoken = stored.spoken(speaker)?;
        if execute {
            mark_rows(archive, &spoken.ids)?;
            wait_for_writers(archive)?;
        }
    }
    let months = match selection {
        Selection::Sessions(sessions) if execute => {
            stored.mark_sessions(sessions, &mut removal.failures)?
        }
        _ => stored.months()?,
    };

    let selected = |row: &Value, ids: &BTreeSet<String>| match selection {
        Selection::Sessions(sessions) => {
            let mut sessions = sessions.iter();
            sessions.any(|session| row["session_id"] == *session.id)
        }
        Selection::Speaker(_) => row["id"].as_str().is_some_and(|id| ids.contains(id)),
    };
    // Only the prompt of a speaker shows whose answer is left. So the answers go
    // first, and a removal that stopped can be repeated.
    let steps: &[bool] = match selection {
        Selection::Speaker(_) if execute => &[true, false],
        _ => &[false],
    };
    let mut rows: BTreeMap<_, usize> = BTreeMap::new();
    let mut spooled = Ok(0);
    for only_answers in steps {
        let mut matches = |row: &Value| {
            selected(row, &spoken.ids) && !(*only_answers && row["speaker"] == "user")
        };
        let done = stored.remove(&months, &mut matches, execute);
        for month in done.months {
            *rows.entry((month.role, month.month)).or_default() += month.rows;
        }
        removal.failures.extend(done.failures);
        let before = spooled.unwrap_or_default();
        let waited = stored.remove_spooled(&mut matches, execute);
        spooled = waited.map(|rows| before + rows);
        if *only_answers && (spooled.is_err() || !removal.failures.is_empty()) {
            break;
        }
    }
    let rows = rows.into_iter();
    removal.months = rows
        .map(|((role, month), rows)| Month { role, month, rows })
        .collect();

    let mut other_roles = 0;
    for role in roles.iter().filter(|other| *other != role) {
        let other = Stored { config, host, role };
        let count = || {
            let ids = match selection {
                Selection::Speaker(speaker) => other.spoken(speaker)?.ids,
                Selection::Sessions(_) => BTreeSet::new(),
            };
            let mut matches = |row: &Value| selected(row, &ids);
            let spooled = other.remove_spooled(&mut matches, false)?;
            let found = other.remove(&other.months()?, &mut matches, false);
            let rows: usize = found.months.iter().map(|month| month.rows).sum();
            Ok::<_, io::Error>((rows + spooled, found.failures))
        };
        let (rows, failures) = count().unwrap_or_else(|error| (0, vec![error.to_string()]));
        other_roles += rows;
        removal.failures.extend(failures);
    }
    Ok(Removed {
        removal,
        spooled,
        other_roles,
        no_speaker: spoken.no_speaker.difference(&spoken.ids).count(),
        no_turn_id: spoken.no_turn_id.len(),
    })
}

/// The roles that have a month or a spooled row.
fn roles(archive: &Path, host: &str) -> io::Result<BTreeSet<String>> {
    let months = months(archive, host)?.into_iter();
    let mut roles: BTreeSet<_> = months.map(|(role, _)| role).collect();
    let mut look = |row: &Value| {
        roles.extend(row["role"].as_str().map(str::to_owned));
        false
    };
    remove_spooled(archive, &mut look, false)?;
    Ok(roles)
}

fn remove_spooled(
    archive: &Path,
    matches: &mut dyn FnMut(&Value) -> bool,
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
        if !row(&content).is_some_and(|row| matches(&row)) {
            continue;
        }
        if execute {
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
