//! Codex 0.177.3 and 0.180.0 store cold JSONL rollouts as Zstandard streams.

use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use super::{Parsed, RowBuilder, codex};

const MAX_BYTES: u64 = 256 << 20;

#[derive(Debug, Default, serde::Serialize)]
pub struct CompressedRolloutErrors {
    pub truncated: usize,
    pub corrupt: usize,
    pub oversized: usize,
}

impl CompressedRolloutErrors {
    pub fn total(&self) -> usize {
        self.truncated + self.corrupt + self.oversized
    }

    pub(super) fn record(&mut self, error: &io::Error) {
        match error.kind() {
            io::ErrorKind::UnexpectedEof => self.truncated += 1,
            _ => self.corrupt += 1,
        }
    }
}

pub(super) fn is_compressed(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == "zst")
}

pub(super) fn decoder(file: File) -> io::Result<impl Read> {
    let mut decoder = zstd::stream::read::Decoder::new(file)?;
    // Bound the decoder's history independently of the output limit.
    decoder.window_log_max(23)?;
    Ok(decoder)
}

pub(super) fn read(
    file: File,
    build: &mut RowBuilder,
    last: bool,
    errors: &mut CompressedRolloutErrors,
) -> Option<Parsed> {
    // Probe one byte beyond the limit. A reader cut off at the limit could
    // otherwise look like a clean EOF between two records.
    let decoder = decoder(file)
        .inspect_err(|error| errors.record(error))
        .ok()?;
    let mut stream = decoder.take(MAX_BYTES + 1);
    let parsed = codex::parse_file(BufReader::new(&mut stream), build, last, true);
    if stream.limit() == 0 {
        errors.oversized += 1;
        return None;
    }
    parsed.inspect_err(|error| errors.record(error)).ok()
}
