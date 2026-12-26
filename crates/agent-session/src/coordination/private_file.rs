//! Bounded reads of owner-only coordination files.
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

use crate::CliError;

pub(crate) fn read_private_file(path: &Path, max_bytes: u64) -> io::Result<Vec<u8>> {
    let (mut file, metadata) = open_private_file(path, max_bytes)?;
    read_opened_private_file(&mut file, metadata.len(), max_bytes)
}

pub(super) fn open_private_file(path: &Path, max_bytes: u64) -> io::Result<(File, fs::Metadata)> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)?;
    let metadata = file.metadata()?;
    if !metadata.is_file()
        || metadata.len() > max_bytes
        || metadata.mode() & 0o077 != 0
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.nlink() != 1
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "private coordination file is untrusted",
        ));
    }
    Ok((file, metadata))
}

pub(super) fn read_opened_private_file(
    file: &mut File,
    len: u64,
    max_bytes: u64,
) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "private coordination file is oversized",
        ));
    }
    Ok(bytes)
}

pub(crate) fn read_private_text(
    path: &Path,
    max_bytes: u64,
    code: &'static str,
) -> Result<String, CliError> {
    let bytes = read_private_file(path, max_bytes)
        .map_err(|_| CliError::data(code, "private coordination input is invalid", None))?;
    let value = String::from_utf8(bytes)
        .map_err(|_| CliError::data(code, "private coordination input is invalid", None))?;
    Ok(value.trim().to_string())
}
