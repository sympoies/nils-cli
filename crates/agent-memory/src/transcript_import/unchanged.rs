//! Remembers the transcripts of the last run, so that a periodic run reads only
//! those that changed. Without the file a run reads everything again, and the
//! writer still adds nothing twice.

use std::collections::BTreeMap;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;
use std::{fs, os::unix::fs::DirBuilderExt};

use super::{ImportOptions, Source};
use crate::key::sha256_hex;

pub(super) struct Unchanged {
    path: PathBuf,
    /// What applies to every transcript: the directory and the switches.
    options: String,
    known: BTreeMap<String, String>,
    seen: BTreeMap<usize, (String, String)>,
}

impl Unchanged {
    pub(super) fn load(path: &Path, options: &ImportOptions) -> Self {
        let known = fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            path: path.to_owned(),
            options: format!("{:?} {:?}", options.config, options.since),
            known: known.unwrap_or_default(),
            seen: BTreeMap::new(),
        }
    }

    /// Whether the files, the owner and the options are those of the last run.
    pub(super) fn skips(&mut self, index: usize, source: &Source) -> bool {
        let Some(state) = self.state(source) else {
            return false;
        };
        let key = format!("{}|{}", source.harness.name(), source.conversation);
        let same = self.known.get(&key) == Some(&state);
        self.seen.insert(index, (key, state));
        same
    }

    pub(super) fn failed(&mut self, index: usize) {
        self.seen.remove(&index);
    }

    /// Replace the list with the transcripts that this run completed.
    pub(super) fn save(self) -> io::Result<()> {
        let done: BTreeMap<_, _> = self.seen.into_values().collect();
        if done == self.known {
            return Ok(());
        }
        let dir = self.path.parent().unwrap_or(Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(&done)?)?;
        file.persist(&self.path)?;
        Ok(())
    }

    fn state(&self, source: &Source) -> Option<String> {
        let mut state = format!("{} {:?}", self.options, source.owner);
        for path in &source.files {
            let metadata = fs::metadata(path).ok()?;
            let modified = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
            state.push_str(&format!(" {path:?} {} {modified:?}", metadata.len()));
        }
        Some(sha256_hex(state.as_bytes()))
    }
}
