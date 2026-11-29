//! The App private key file: owner-only, regular, read just before signing.
use super::super::{Error, Result};
use std::fs::{File, Metadata, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;

const KEY_LIMIT: u64 = 64 * 1024;

fn owner_only(meta: &Metadata) -> bool {
    meta.is_file() && meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0
}

/// Policy-time check from metadata alone; the key is not read. A symlink is not a regular file.
pub(super) fn check_file(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if owner_only(&meta) && meta.mode() & 0o400 != 0 => Ok(()),
        Ok(_) => Err(std::io::ErrorKind::PermissionDenied.into()),
        Err(error) => Err(error),
    }
}

/// Read the key, checking the opened file itself so the file cannot change between check and read.
pub(super) fn read(path: &Path) -> Result<Vec<u8>> {
    let unusable = || Error::new("identity_app_key_unusable");
    let file: File = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|_| unusable())?;
    if !file.metadata().is_ok_and(|meta| owner_only(&meta)) {
        return Err(unusable());
    }
    let mut pem = Vec::new();
    file.take(KEY_LIMIT + 1)
        .read_to_end(&mut pem)
        .map_err(|_| unusable())?;
    if pem.len() as u64 > KEY_LIMIT {
        return Err(unusable());
    }
    Ok(pem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    fn file(dir: &Path, name: &str, mode: u32, content: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn read_checks_the_opened_file_and_bounds_its_size() {
        let dir = tempfile::tempdir().unwrap();
        let good = file(dir.path(), "good", 0o600, b"pem");
        assert_eq!(read(&good).unwrap(), b"pem");
        for mode in [0o644, 0o640, 0o604, 0o200] {
            let loose = file(dir.path(), &format!("m{mode:o}"), mode, b"pem");
            assert_eq!(
                read(&loose).unwrap_err().code,
                "identity_app_key_unusable",
                "{mode:o}"
            );
        }
        let link = dir.path().join("link");
        symlink(&good, &link).unwrap();
        assert_eq!(read(&link).unwrap_err().code, "identity_app_key_unusable");
        let big = file(
            dir.path(),
            "big",
            0o600,
            &vec![b'a'; KEY_LIMIT as usize + 1],
        );
        assert_eq!(read(&big).unwrap_err().code, "identity_app_key_unusable");
        assert_eq!(
            read(&dir.path().join("missing")).unwrap_err().code,
            "identity_app_key_unusable"
        );
    }
}
