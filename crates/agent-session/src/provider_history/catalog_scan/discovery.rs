//! Match registry IDs without probing every ID in every project.
use super::*;
use std::collections::VecDeque;

#[derive(Default)]
pub(super) struct Managed {
    pub sessions: Vec<HistorySession>,
    pub walked: HashMap<PathBuf, Walk>,
}

#[derive(Default)]
pub(super) struct Walk {
    pub paths: Vec<PathBuf>,
    pub remaining: Vec<(PathBuf, usize)>,
}

struct Project<'a> {
    source: &'a HistorySource,
    ids: &'a BTreeSet<String>,
    path: PathBuf,
    entries: Option<fs::ReadDir>,
}

impl Managed {
    pub(super) fn discover<'a>(
        &mut self,
        roots: impl Iterator<Item = (&'a HistorySource, &'a BTreeSet<String>)>,
        visited: &mut usize,
        deadline: Instant,
        truncated: &mut bool,
    ) {
        let mut seen = HashSet::new();
        let mut projects = VecDeque::new();
        for (source, ids) in roots {
            if *truncated || deadline_expired(deadline) {
                *truncated = true;
                return;
            }
            let Ok(entries) = fs::read_dir(&source.root) else {
                continue;
            };
            let walk = self.walked.entry(source.root.clone()).or_default();
            for entry in entries.flatten() {
                if !scan_step(visited, deadline, truncated) {
                    return;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                    walk.paths.push(path);
                } else if kind.is_dir() {
                    if ids.len() == 1 {
                        // One named lookup reaches a later project even if an
                        // earlier one has more files than the entire budget.
                        if !scan_step(visited, deadline, truncated) {
                            return;
                        }
                        let file = path.join(format!("{}.jsonl", ids.first().unwrap()));
                        walk.remaining.push((path, 1));
                        #[cfg(test)]
                        tests::NAMED_PROBES.with(|count| count.set(count.get() + 1));
                        if fs::symlink_metadata(&file).is_ok_and(|meta| meta.is_file()) {
                            inspect(
                                source,
                                file,
                                &mut seen,
                                &mut self.sessions,
                                deadline,
                                truncated,
                            );
                        }
                    } else {
                        projects.push_back(Project {
                            source,
                            ids,
                            path,
                            entries: None,
                        });
                    }
                }
            }
        }

        // Give later projects a turn before exhausting a crowded one. Only
        // cursors that consumed a full batch stay open (at most 10_000 / 64).
        const BATCH: usize = 64;
        'projects: while let Some(mut project) = projects.pop_front() {
            if deadline_expired(deadline) {
                *truncated = true;
                return;
            }
            let source = project.source;
            let mut entries = match project.entries.take() {
                Some(entries) => entries,
                None => {
                    #[cfg(test)]
                    tests::PROJECT_READS.with(|count| count.set(count.get() + 1));
                    let Ok(entries) = fs::read_dir(&project.path) else {
                        continue;
                    };
                    entries
                }
            };
            let walk = self.walked.get_mut(&source.root).unwrap();
            for _ in 0..BATCH {
                let Some(entry) = entries.next() else {
                    continue 'projects;
                };
                let Ok(entry) = entry else { continue };
                if !scan_step(visited, deadline, truncated) {
                    return;
                }
                let Ok(kind) = entry.file_type() else {
                    continue;
                };
                let path = entry.path();
                if kind.is_dir() {
                    walk.remaining.push((path, 2));
                } else if kind.is_file() && path.extension().is_some_and(|ext| ext == "jsonl") {
                    if path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .is_some_and(|id| project.ids.contains(id))
                    {
                        inspect(
                            source,
                            path,
                            &mut seen,
                            &mut self.sessions,
                            deadline,
                            truncated,
                        );
                    } else {
                        walk.paths.push(path);
                    }
                }
            }
            project.entries = Some(entries);
            projects.push_back(project);
        }
    }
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
