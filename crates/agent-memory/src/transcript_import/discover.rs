//! Finds provider transcripts and the session record that owns each one.
//! Provider directories are only listed and read.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::{self, DirEntry, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use super::{CompressedRolloutErrors, Harness, Owner, Source, compressed};

/// A Codex `session_meta` line carries the full instructions of the session.
const CODEX_HEADER_LIMIT: u64 = 16 << 20;
/// `sessions/<year>/<month>/<day>/rollout-*.jsonl`.
const CODEX_DEPTH: usize = 3;
/// Codex moves the rollout of an archived thread to this directory next to
/// `sessions`. It has no date directories.
const CODEX_ARCHIVED: &str = "archived_sessions";
const AGY_LOG: &str = ".system_generated/logs/transcript_full.jsonl";

/// A provider directory: Claude `projects`, Codex `sessions` or agy `brain`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Root {
    pub harness: Harness,
    pub path: PathBuf,
}

/// Which session record owns each provider conversation.
#[derive(Clone, Debug, Default)]
pub struct Owners(HashMap<(Harness, String), Claims>);

#[derive(Clone, Debug, Default)]
struct Claims {
    /// `None` if the claims do not name one owner.
    owner: Option<Owner>,
    /// Every session that ran the conversation.
    sessions: HashSet<String>,
}

pub(super) enum Ownership<'a> {
    Owned(&'a Owner),
    /// The claims on the conversation do not name one owner.
    Conflicting,
    Unknown,
}

impl Owners {
    /// Record that `owner` ran `conversation`. Claim in order of creation: the
    /// first record keeps a conversation that a later one with the same role
    /// resumed, but its last turn is treated as the most careful claim asks.
    /// Records with different roles leave it without an owner.
    pub fn claim(&mut self, harness: Harness, conversation: &str, owner: &Owner) {
        let claims = self.0.entry((harness, conversation.to_string()));
        let claims = claims.or_insert_with(|| Claims {
            owner: Some(owner.clone()),
            sessions: HashSet::new(),
        });
        match &mut claims.owner {
            Some(first) if first.role == owner.role => {
                first.last_turn = first.last_turn.min(owner.last_turn);
            }
            _ => claims.owner = None,
        }
        claims.sessions.insert(owner.session_id.clone());
    }

    /// Leave `conversation` without an owner, whatever claims it.
    pub fn dispute(&mut self, harness: Harness, conversation: &str) {
        let claims = self.0.entry((harness, conversation.to_string()));
        claims.or_default().owner = None;
    }

    /// The conversations that `session` ran, each with all sessions that did.
    pub fn conversations_of<'a>(
        &'a self,
        session: &'a str,
    ) -> impl Iterator<Item = (Harness, &'a str, &'a HashSet<String>)> {
        let claimed = self.0.iter();
        let claimed = claimed.filter(move |(_, claims)| claims.sessions.contains(session));
        claimed.map(|((harness, id), claims)| (*harness, id.as_str(), &claims.sessions))
    }

    /// Whether `session` ran any conversation.
    pub fn names(&self, session: &str) -> bool {
        let mut claims = self.0.values();
        claims.any(|claims| claims.sessions.contains(session))
    }

    /// Whether `session` ran `conversation`, also if another session owns it.
    pub(super) fn claimed_by(&self, harness: Harness, conversation: &str, session: &str) -> bool {
        let claims = self.0.get(&(harness, conversation.to_string()));
        claims.is_some_and(|claims| claims.sessions.contains(session))
    }

    pub(super) fn of(&self, harness: Harness, conversation: &str) -> Ownership<'_> {
        match self.0.get(&(harness, conversation.to_string())) {
            Some(claims) => match &claims.owner {
                Some(owner) => Ownership::Owned(owner),
                None => Ownership::Conflicting,
            },
            None => Ownership::Unknown,
        }
    }
}

/// Every transcript under `roots`, one source per conversation with its files
/// in chronological order. A path that cannot be read is added to `failures`.
pub fn discover(
    roots: &[Root],
    owners: &Owners,
    failures: &mut Vec<String>,
    compressed: &mut CompressedRolloutErrors,
) -> Vec<Source> {
    let mut scan = Scan {
        found: BTreeMap::new(),
        compressed,
        seen: HashSet::new(),
        failures,
    };
    for root in roots {
        match root.harness {
            Harness::Claude => scan.claude(&root.path),
            Harness::Codex => {
                scan.codex(&root.path, 0);
                scan.codex(&root.path.with_file_name(CODEX_ARCHIVED), CODEX_DEPTH);
            }
            Harness::Agy => scan.agy(&root.path),
        }
    }
    let sources = scan
        .found
        .into_iter()
        .map(|((harness, conversation), mut files)| {
            files.sort();
            Source {
                harness,
                owner: match owners.of(harness, &conversation) {
                    Ownership::Owned(owner) => Some(owner.clone()),
                    Ownership::Conflicting | Ownership::Unknown => None,
                },
                conversation,
                files: files.into_iter().map(|(_, path)| path).collect(),
            }
        });
    sources.collect()
}

struct Scan<'a> {
    found: BTreeMap<(Harness, String), Vec<(SystemTime, PathBuf)>>,
    compressed: &'a mut CompressedRolloutErrors,
    /// Account directories can link to one shared tree.
    seen: HashSet<PathBuf>,
    failures: &'a mut Vec<String>,
}

impl Scan<'_> {
    fn claude(&mut self, root: &Path) {
        for project in self.list(root) {
            if !is_dir(&project) {
                continue;
            }
            for file in self.list(&project.path()) {
                let path = file.path();
                // Subagent logs are sidechains of a listed conversation.
                if let Some(id) = jsonl_stem(&path).filter(|id| !id.starts_with("agent-")) {
                    self.add(Harness::Claude, id.to_string(), path);
                }
            }
        }
    }

    fn codex(&mut self, dir: &Path, depth: usize) {
        for entry in self.list(dir) {
            let path = entry.path();
            if is_dir(&entry) {
                if depth < CODEX_DEPTH {
                    self.codex(&path, depth + 1);
                }
            } else if entry.file_type().is_ok_and(|kind| kind.is_file())
                && let Some(stem) = rollout_stem(&path)
            {
                let compressed = compressed::is_compressed(&path);
                // Codex can leave both representations during compression.
                if compressed
                    && fs::symlink_metadata(path.with_extension(""))
                        .is_ok_and(|meta| meta.is_file())
                {
                    continue;
                }
                let file = match File::open(&path) {
                    Ok(file) => file,
                    Err(error) => {
                        self.failed(&path, error);
                        continue;
                    }
                };
                let thread = if compressed {
                    compressed::decoder(file).and_then(thread_header)
                } else {
                    thread_header(file)
                };
                match thread {
                    Ok(Thread::Subagent) => {}
                    Ok(Thread::Conversation(id)) => self.add(Harness::Codex, id, path),
                    Ok(Thread::Unstated) => self.add(Harness::Codex, stem.to_string(), path),
                    Err(error) if compressed => {
                        let physical = fs::canonicalize(&path).unwrap_or(path);
                        if self.seen.insert(physical) {
                            self.compressed.record(&error);
                        }
                    }
                    Err(error) => self.failed(&path, error),
                }
            }
        }
    }

    fn agy(&mut self, root: &Path) {
        for conversation in self.list(root) {
            let path = conversation.path().join(AGY_LOG);
            if is_dir(&conversation)
                && let Ok(id) = conversation.file_name().into_string()
            {
                self.add(Harness::Agy, id, path);
            }
        }
    }

    fn add(&mut self, harness: Harness, conversation: String, path: PathBuf) {
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() => metadata,
            Ok(_) => return,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return,
            Err(error) => return self.failed(&path, error),
        };
        let physical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if self.seen.insert(physical) {
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            self.found
                .entry((harness, conversation))
                .or_default()
                .push((modified, path));
        }
    }

    fn list(&mut self, dir: &Path) -> Vec<DirEntry> {
        let entries = fs::read_dir(dir).and_then(|entries| entries.collect::<io::Result<_>>());
        entries.unwrap_or_else(|error| {
            if error.kind() != io::ErrorKind::NotFound {
                self.failed(dir, error);
            }
            Vec::new()
        })
    }

    fn failed(&mut self, path: &Path, error: io::Error) {
        self.failures.push(format!("{}: {error}", path.display()));
    }
}

fn is_dir(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

fn jsonl_stem(path: &Path) -> Option<&str> {
    path.file_name()?.to_str()?.strip_suffix(".jsonl")
}

fn rollout_stem(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    name.strip_suffix(".jsonl")
        .filter(|s| s.starts_with("rollout-"))
}

enum Thread {
    Conversation(String),
    Subagent,
    Unstated,
}

/// The thread a rollout was started for, from its first line.
fn thread_header(reader: impl Read) -> io::Result<Thread> {
    let mut line = Vec::new();
    BufReader::new(reader)
        .take(CODEX_HEADER_LIMIT)
        .read_until(b'\n', &mut line)?;
    let header: serde_json::Value = serde_json::from_slice(&line).unwrap_or_default();
    let payload = &header["payload"];
    if payload["source"]["subagent"].is_null() {
        let id = payload["id"].as_str().filter(|id| !id.is_empty());
        Ok(id.map_or(Thread::Unstated, |id| Thread::Conversation(id.to_string())))
    } else {
        Ok(Thread::Subagent)
    }
}
