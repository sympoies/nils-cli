//! One bounded Codex metadata walk shared within a single query.
use std::collections::BTreeMap;

use super::*;

/// Complete, transient discovery of one configured Codex history root.
///
/// This is not a persistent source cache or mutation authority. Callers must
/// validate a selected source's current identity before consuming its body.
/// A truncated walk never supplies a snapshot, even for an already seen id.
pub struct CodexHistorySnapshot {
    matches: BTreeMap<String, BTreeSet<ProviderHistoryMatch>>,
}

impl CodexHistorySnapshot {
    /// Scan arbitrary JSONL filenames with the same guards and budget as the
    /// single-id collector. Invalid metadata is ignored by that existing contract.
    pub fn scan(root: &Path, budget: &mut CodexResumeScanBudget) -> Option<Self> {
        let mut matches: BTreeMap<String, BTreeSet<ProviderHistoryMatch>> = BTreeMap::new();
        visit_metadata(root, 0, budget, &mut |path, meta| {
            matches
                .entry(meta.session_id)
                .or_default()
                .insert(ProviderHistoryMatch {
                    path,
                    cwd: meta.cwd,
                });
        });
        (!budget.truncated).then_some(Self { matches })
    }

    /// A unique discovered path, or unknown for absent/ambiguous ids.
    /// This observation does not replace per-use source validation.
    pub fn unique_path(&self, session_id: &str) -> Option<&Path> {
        let matches = self.matches.get(session_id)?;
        (matches.len() == 1).then(|| matches.first().unwrap().path.as_path())
    }
}

pub(super) fn visit_metadata(
    dir: &Path,
    depth: usize,
    budget: &mut CodexResumeScanBudget,
    visit: &mut impl FnMut(PathBuf, CodexSessionMeta),
) -> bool {
    if depth > CODEX_RESUME_SCAN_MAX_DEPTH {
        return false;
    }
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) => return depth == 0 && error.kind() == io::ErrorKind::NotFound,
    };
    let mut complete = true;
    for entry in entries {
        if !budget.visit_entry() {
            return false;
        }
        let Ok(entry) = entry else {
            complete = false;
            continue;
        };
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            complete = false;
            continue;
        };
        if file_type.is_dir() {
            complete &= visit_metadata(&path, depth + 1, budget, visit);
            if budget.truncated {
                return false;
            }
            continue;
        }
        if !file_type.is_file()
            || path.extension().and_then(|value| value.to_str()) != Some("jsonl")
        {
            continue;
        }
        let Some(header) = fs::File::open(&path)
            .ok()
            .and_then(|mut file| read_codex_session_header(&mut file))
        else {
            complete = false;
            continue;
        };
        let Some(meta) = decode_codex_session_meta(&header) else {
            complete = false;
            continue;
        };
        if header
            .pointer("/payload/source")
            .and_then(Value::as_str)
            .is_some_and(|s| RESUMABLE_CODEX_SOURCES.contains(&s))
        {
            visit(path, meta);
        }
    }
    complete
}

#[cfg(test)]
mod tests;
