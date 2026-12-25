//! The `zstd` binary, which the archive uses for monthly files.

use std::io;
use std::path::Path;
use std::process::{Command, Output};

fn run(args: &[&std::ffi::OsStr]) -> io::Result<Output> {
    let output = Command::new("zstd").args(args).output().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("the zstd binary is required: {error}"),
        )
    })?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(io::Error::other(format!(
            "zstd failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )))
    }
}

/// Compress `src` into `dst` at level 19.
pub(crate) fn compress_file(src: &Path, dst: &Path) -> io::Result<()> {
    run(&[
        "-q".as_ref(),
        "-19".as_ref(),
        "-f".as_ref(),
        "-o".as_ref(),
        dst.as_os_str(),
        "--".as_ref(),
        src.as_os_str(),
    ])
    .map(drop)
}

/// The compressed bytes of `src` (one frame) at level 19.
pub(crate) fn compress_to_bytes(src: &Path) -> io::Result<Vec<u8>> {
    run(&[
        "-q".as_ref(),
        "-19".as_ref(),
        "-c".as_ref(),
        "--".as_ref(),
        src.as_os_str(),
    ])
    .map(|o| o.stdout)
}

/// `zstd -t`.
pub(crate) fn test(path: &Path) -> io::Result<()> {
    run(&[
        "-q".as_ref(),
        "-t".as_ref(),
        "--".as_ref(),
        path.as_os_str(),
    ])
    .map(drop)
}

/// The decompressed content of every frame of `path`.
pub(crate) fn decompress(path: &Path) -> io::Result<Vec<u8>> {
    run(&[
        "-q".as_ref(),
        "-d".as_ref(),
        "-c".as_ref(),
        "--".as_ref(),
        path.as_os_str(),
    ])
    .map(|o| o.stdout)
}
