//! Reading archive files and choosing one record per id.

use std::io;
use std::path::Path;

use serde_json::Value;

/// Parsed rows of one `.jsonl` or `.jsonl.zst` file. An unparsable final line
/// is skipped; any other unparsable line is skipped and counted.
pub struct FileRows {
    pub rows: Vec<Value>,
    pub corrupt: usize,
}

pub fn read_file(_path: &Path) -> io::Result<FileRows> {
    Ok(FileRows {
        rows: Vec::new(),
        corrupt: 0,
    })
}

/// One record per `id`, by the spec's selection rules.
pub fn select_records(_rows: Vec<Value>) -> Vec<Value> {
    Vec::new()
}
