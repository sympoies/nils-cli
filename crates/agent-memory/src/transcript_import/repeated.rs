//! Prompts and answers with the same text in conversations of different roles.
//! They can be a copy that no other rule recognizes, or a coincidence such as
//! "yes". They are held back until somebody has explained them.

use std::collections::{BTreeSet, HashMap};
use std::io::{self, Write};
use std::path::Path;
use std::{fs, os::unix::fs::DirBuilderExt};

use crate::key::sha256_hex;
use crate::{Cls, Row};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Repeated {
    SameTime,
    OtherTime,
}

/// The roles that have a text, by its fingerprint. `None` stands for several.
#[derive(Default)]
pub(super) struct Texts {
    roles: HashMap<String, Option<String>>,
    /// Fingerprints that an earlier run held back.
    known: BTreeSet<String>,
}

impl Texts {
    pub(super) fn load(path: &Path) -> Self {
        let known = fs::read(path).ok();
        let known = known.and_then(|bytes| serde_json::from_slice(&bytes).ok());
        Self {
            known: known.unwrap_or_default(),
            ..Self::default()
        }
    }

    /// `owner` is the role of the row and whether it is archived. A row that
    /// is not stored can only show that one with the same time is a copy.
    pub(super) fn add(&mut self, row: &Row, owner: Option<(&str, bool)>) {
        let Some([at_time, any_time]) = keys(row) else {
            return;
        };
        let (role, archived) = owner.unwrap_or_default();
        for key in [Some(at_time), archived.then_some(any_time)] {
            let Some(key) = key else { continue };
            let seen = self.roles.entry(key);
            let seen = seen.or_insert_with(|| Some(role.to_owned()));
            if seen.as_deref() != Some(role) {
                *seen = None;
            }
        }
    }

    pub(super) fn repeated(&self, row: &Row) -> Option<Repeated> {
        let [at_time, any_time] = keys(row)?;
        let held = |key: &String| {
            self.known.contains(key) || self.roles.get(key).is_some_and(Option::is_none)
        };
        if held(&at_time) {
            Some(Repeated::SameTime)
        } else {
            held(&any_time).then_some(Repeated::OtherTime)
        }
    }

    /// A later run can read only one of the two conversations.
    pub(super) fn save(mut self, path: &Path) -> io::Result<()> {
        let before = self.known.len();
        let several = self.roles.into_iter().filter(|(_, role)| role.is_none());
        self.known.extend(several.map(|(key, _)| key));
        if self.known.len() == before {
            return Ok(());
        }
        let dir = path.parent().unwrap_or(Path::new("."));
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        file.write_all(&serde_json::to_vec(&self.known)?)?;
        file.persist(path)?;
        Ok(())
    }
}

/// The fingerprints of the text with its time and of the text alone.
fn keys(row: &Row) -> Option<[String; 2]> {
    if !matches!(row.cls, Cls::Human | Cls::Final) || row.text.trim().is_empty() {
        return None;
    }
    let text = format!("{}|{}", row.cls.as_str(), row.text.trim());
    let at_time = format!("{}|{text}", row.ts);
    Some([at_time, text].map(|key| sha256_hex(key.as_bytes())))
}
