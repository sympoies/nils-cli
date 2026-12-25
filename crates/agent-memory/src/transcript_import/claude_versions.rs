//! What a Claude Code version writes when it forks a session, and the counts
//! that show how many prompts of each version were not stored, and why.

use serde_json::Value;

use crate::Row;

/// The versions that write a fork in the same way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum VersionRange {
    /// Nothing tells a copied row from an own one.
    Before2_1_250,
    /// The copied prompts have the `promptId` of the first own input.
    From2_1_250,
    /// The copied answers also have a mark.
    From2_1_330,
    /// The copied prompts have a mark too.
    From2_1_336,
    /// The row states no version.
    Unknown,
}
use VersionRange::*;

impl VersionRange {
    pub(super) fn of(row: &Value) -> Self {
        let mut parts = row["version"].as_str().unwrap_or_default().splitn(3, '.');
        let mut part = || {
            let part = parts.next()?;
            let digits = part.split(|c: char| !c.is_ascii_digit()).next()?;
            digits.parse::<u32>().ok()
        };
        let (Some(major), Some(minor), Some(patch)) = (part(), part(), part()) else {
            return Unknown;
        };
        match (major, minor, patch) {
            version if version < (2, 1, 250) => Before2_1_250,
            version if version < (2, 1, 330) => From2_1_250,
            version if version < (2, 1, 336) => From2_1_330,
            _ => From2_1_336,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Before2_1_250 => "before 2.1.250",
            From2_1_250 => "2.1.250 to 2.1.329",
            From2_1_330 => "2.1.330 to 2.1.335",
            From2_1_336 => "2.1.336 and later",
            Unknown => "unknown",
        }
    }
}

/// Prompts that were not stored, by the reason. Each prompt counts once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct SkippedPrompts {
    /// The row, or one after it, says that a fork copied it.
    pub marked_copy: usize,
    /// It is before the first own row, or no row proves that it is an own one.
    pub before_first_own_row: usize,
    /// The version writes nothing that shows a copy.
    pub old_version: usize,
    /// Another transcript has the same row.
    pub in_two_transcripts: usize,
    /// Another role has the same text at the same time.
    pub same_text_same_time: usize,
    /// Another role has the same text at another time.
    pub same_text_other_time: usize,
}

impl std::ops::AddAssign for SkippedPrompts {
    fn add_assign(&mut self, other: Self) {
        self.marked_copy += other.marked_copy;
        self.before_first_own_row += other.before_first_own_row;
        self.old_version += other.old_version;
        self.in_two_transcripts += other.in_two_transcripts;
        self.same_text_same_time += other.same_text_same_time;
        self.same_text_other_time += other.same_text_other_time;
    }
}

/// The transcripts whose oldest row has one version range.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct VersionCounts {
    pub transcripts: usize,
    /// Prompts that are written, or that the archive already has.
    pub prompts: usize,
    pub skipped: SkippedPrompts,
}

/// What the reader found in one transcript.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Versions {
    pub oldest: VersionRange,
    pub skipped: SkippedPrompts,
    /// The rows that `skipped.old_version` counts, and their answers. They are
    /// not stored, but show that the same row in another transcript is a copy.
    pub old_rows: Vec<Row>,
}
