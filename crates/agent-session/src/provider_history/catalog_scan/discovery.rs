//! Bounded directory turns across roots, followed by newest-file inspection.
use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Managed {
    pub sessions: Vec<HistorySession>,
    pub pending_agy: HashMap<String, Vec<String>>,
    pub sources: Vec<HistorySource>,
    pub files: Vec<Candidate>,
}

pub(super) struct Candidate {
    pub source: usize,
    pub path: PathBuf,
    modified: SystemTime,
}

struct Root<'a> {
    source: usize,
    ids: &'a BTreeSet<String>,
    pending: VecDeque<Directory>,
    nested: VecDeque<Directory>,
}

struct Directory {
    path: PathBuf,
    depth: usize,
    entries: Option<fs::ReadDir>,
    children: Vec<(SystemTime, PathBuf)>,
}

impl Directory {
    fn new(path: PathBuf, depth: usize) -> Self {
        Self {
            path,
            depth,
            entries: None,
            children: Vec::new(),
        }
    }
}

impl Managed {
    pub(super) fn discover<'a>(
        &mut self,
        roots: impl Iterator<Item = (HistorySource, &'a BTreeSet<String>)>,
        visited: &mut usize,
        deadline: Instant,
        truncated: &mut bool,
    ) {
        let mut active = VecDeque::new();
        for (source, ids) in roots {
            if deadline_expired(deadline) || active.len() >= SCAN_MAX_ENTRIES {
                *truncated = true;
                break;
            }
            active.push_back(Root {
                source: self.sources.len(),
                ids,
                pending: VecDeque::from([Directory::new(source.root.clone(), 0)]),
                nested: VecDeque::new(),
            });
            self.sources.push(source);
        }
        let mut seen = HashSet::new();
        let mut managed_roots = active.iter().filter(|root| root.ids.len() > 1).count();
        let mut deferred = VecDeque::new();
        while let Some(mut root) = active.pop_front() {
            if deadline_expired(deadline) {
                *truncated = true;
                break;
            }
            if !self.turn(&mut root, &mut seen, visited, deadline, truncated) {
                break;
            }
            if !root.pending.is_empty() {
                active.push_back(root);
                continue;
            }
            // A finished root must not spend another root's project turns
            // on nested entries. Resume those roots together once all direct
            // multi-ID batches finish, even if Codex is still scanning.
            if managed_roots > 0 && root.ids.len() > 1 {
                managed_roots -= 1;
            }
            if !root.nested.is_empty() {
                root.pending = std::mem::take(&mut root.nested);
                deferred.push_back(root);
            }
            if managed_roots == 0 {
                active.append(&mut deferred);
            }
        }
        // Keep the first configured source for overlapping physical paths.
        // A file has the same mtime through either spelling.
        self.files.sort_unstable_by(|a, b| {
            b.modified
                .cmp(&a.modified)
                .then_with(|| a.source.cmp(&b.source))
                .then_with(|| a.path.cmp(&b.path))
        });
    }

    // A paused directory has consumed a full batch, so at most 10_000 / 64
    // directory handles can remain open between turns.
    fn turn(
        &mut self,
        root: &mut Root<'_>,
        seen: &mut HashSet<PathBuf>,
        visited: &mut usize,
        deadline: Instant,
        truncated: &mut bool,
    ) -> bool {
        let source = &self.sources[root.source];
        let codex = source.provider == "codex";
        let max_depth = if codex { 6 } else { 2 };
        let mut dir = root.pending.pop_front().unwrap();
        let mut entries = match dir.entries.take() {
            Some(entries) => entries,
            None => {
                #[cfg(test)]
                if dir.depth == 1 && root.ids.len() > 1 {
                    tests::PROJECT_READS.with(|count| count.set(count.get() + 1));
                }
                let Ok(entries) = fs::read_dir(&dir.path) else {
                    return true;
                };
                entries
            }
        };
        for _ in 0..64 {
            let Some(entry) = entries.next() else {
                // Codex YYYY/MM/DD components sort chronologically. Claude
                // project names carry no date, so use directory mtimes.
                dir.children.sort_unstable_by(|(at, a), (bt, b)| {
                    if codex {
                        a.cmp(b)
                    } else {
                        at.cmp(bt).then_with(|| b.cmp(a))
                    }
                });
                if !codex && dir.depth == 1 {
                    root.nested.extend(
                        dir.children
                            .into_iter()
                            .rev()
                            .map(|(_, path)| Directory::new(path, 2)),
                    );
                } else {
                    for (_, path) in dir.children {
                        root.pending.push_front(Directory::new(path, dir.depth + 1));
                    }
                }
                return true;
            };
            let Ok(entry) = entry else { continue };
            if !scan_step(visited, deadline, truncated) {
                return false;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if kind.is_dir() && dir.depth < max_depth {
                if dir.depth == 0 && root.ids.len() == 1 {
                    // A direct probe still reaches a later managed project
                    // even when the first project exceeds the entry limit.
                    if !scan_step(visited, deadline, truncated) {
                        return false;
                    }
                    let file = path.join(format!("{}.jsonl", root.ids.first().unwrap()));
                    #[cfg(test)]
                    tests::NAMED_PROBES.with(|count| count.set(count.get() + 1));
                    if fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) {
                        inspect(source, file, seen, &mut self.sessions, deadline, truncated);
                    }
                }
                let modified = if codex {
                    SystemTime::UNIX_EPOCH
                } else {
                    modified(&entry)
                };
                dir.children.push((modified, path));
            } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                if dir.depth == 1
                    && root.ids.len() > 1
                    && path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|id| root.ids.contains(id))
                {
                    inspect(source, path, seen, &mut self.sessions, deadline, truncated);
                } else {
                    self.files.push(Candidate {
                        source: root.source,
                        path,
                        modified: modified(&entry),
                    });
                }
            }
        }
        dir.entries = Some(entries);
        if !codex && dir.depth > 0 {
            // Rotate both projects and their deferred subdirectories.
            root.pending.push_back(dir);
        } else {
            root.pending.push_front(dir);
        }
        true
    }
}

fn modified(entry: &fs::DirEntry) -> SystemTime {
    entry
        .metadata()
        .and_then(|meta| meta.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn inspect(
    source: &HistorySource,
    path: PathBuf,
    seen: &mut HashSet<PathBuf>,
    sessions: &mut Vec<HistorySession>,
    deadline: Instant,
    truncated: &mut bool,
) {
    let physical = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
    if seen.insert(physical)
        && let Some(session) = inspect_history_file(
            source,
            &path,
            deadline,
            &mut IncrementalCatalogStampCache::default(),
            truncated,
            false,
        )
    {
        sessions.push(session);
    }
}
