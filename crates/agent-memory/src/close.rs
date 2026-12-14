//! Monthly close: compress finished months with zstd.

use std::io;
use std::path::PathBuf;

use crate::config::ArchiveConfig;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct CloseReport {
    pub closed: Vec<PathBuf>,
}

/// Compress each of `host`'s months that ended at least 7 days before
/// `now_unix_seconds`.
pub fn close_months(
    _config: &ArchiveConfig,
    _host: &str,
    _now_unix_seconds: i64,
) -> io::Result<CloseReport> {
    Ok(CloseReport::default())
}
