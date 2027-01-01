//! Keep a login recoverable before a command replaces it.
//!
//! The provider CLI parses the outgoing login and finds its saved profiles
//! under the credential locks. This module owns what must not differ between
//! providers: when a login needs an archive, and how the archive is written.

use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use thiserror::Error;

use crate::fs::{SECRET_FILE_MODE, sha256_bytes};

/// Subdirectory of the secret directory that holds archived logins.
pub const RECOVERY_DIR: &str = "recovery";
const RECOVERY_DIR_MODE: u32 = 0o700;

/// How a saved profile compares with the outgoing login. Count only a profile
/// of the same account that holds a refresh token and survives the replacement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SavedCopy {
    SameToken,
    /// It holds another token and is known to be newer.
    Newer,
    /// It holds another token and is older, or the order is unknown.
    OlderOrUnknown,
}

/// The login a command is about to replace, from one read under its lock.
#[derive(Clone, Copy)]
pub struct OutgoingLogin<'a> {
    pub contents: &'a [u8],
    /// It holds a refresh token, or its format does not rule one out.
    pub refreshable: bool,
    pub saved: &'a [SavedCopy],
}

impl OutgoingLogin<'_> {
    /// Whether the replacement would lose a refresh token that is still current.
    pub fn is_unsaved(&self) -> bool {
        self.refreshable
            && self
                .saved
                .iter()
                .all(|copy| *copy == SavedCopy::OlderOrUnknown)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Protection {
    NotNeeded,
    Archived(PathBuf),
    /// An earlier run archived the same bytes. Nothing was written.
    AlreadyArchived(PathBuf),
}

#[derive(Debug, Error)]
#[error("failed to archive the unsaved login in {dir}")]
pub struct ArchiveError {
    pub dir: PathBuf,
    #[source]
    pub source: io::Error,
}

/// Archive an unsaved login in `<secret_dir>/recovery/`. Call this under the
/// lock of the outgoing login, before the first destructive write. On an error
/// the login must stay in place.
pub fn protect(login: &OutgoingLogin<'_>, secret_dir: &Path) -> Result<Protection, ArchiveError> {
    if !login.is_unsaved() {
        return Ok(Protection::NotNeeded);
    }
    let dir = secret_dir.join(RECOVERY_DIR);
    archive(login.contents, &dir).map_err(|source| ArchiveError { dir, source })
}

fn archive(contents: &[u8], dir: &Path) -> io::Result<Protection> {
    create_private_dir(dir)?;
    let handle = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(dir)?;
    handle.set_permissions(Permissions::from_mode(RECOVERY_DIR_MODE))?;

    // The name comes from the contents, so concurrent commands agree on it.
    // The suffix is not `.json`, which every profile scan requires.
    let path = dir.join(format!("{}.login", sha256_bytes(contents)));
    let mut temp = tempfile::Builder::new()
        .permissions(Permissions::from_mode(SECRET_FILE_MODE))
        .tempfile_in(dir)?;
    temp.write_all(contents)?;
    temp.as_file().sync_all()?;
    let protection = match temp.persist_noclobber(&path) {
        Ok(_) => Protection::Archived(path),
        Err(err) if err.error.kind() == io::ErrorKind::AlreadyExists => {
            verify_existing(&path, contents)?;
            Protection::AlreadyArchived(path)
        }
        Err(err) => return Err(err.error),
    };
    handle.sync_all()?;
    Ok(protection)
}

/// Create the missing directories of `dir` and persist each new entry.
fn create_private_dir(dir: &Path) -> io::Result<()> {
    if fs::symlink_metadata(dir).is_ok() {
        return Ok(());
    }
    let parent = match dir.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    if parent != Path::new(".") {
        create_private_dir(parent)?;
    }
    match DirBuilder::new().mode(RECOVERY_DIR_MODE).create(dir) {
        Err(err) if err.kind() != io::ErrorKind::AlreadyExists => return Err(err),
        _ => {}
    }
    File::open(parent)?.sync_all()
}

/// Never trust a file by its name alone, and never replace it.
fn verify_existing(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(path)?;
    let mut existing = Vec::new();
    if file.metadata()?.is_file() {
        file.read_to_end(&mut existing)?;
    }
    if existing != contents {
        return Err(io::Error::other(format!(
            "{} exists with other contents; move it away first",
            path.display()
        )));
    }
    file.set_permissions(Permissions::from_mode(SECRET_FILE_MODE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::symlink;

    const LOGIN: &[u8] = b"synthetic-login";

    fn unsaved(contents: &[u8]) -> OutgoingLogin<'_> {
        OutgoingLogin {
            contents,
            refreshable: true,
            saved: &[],
        }
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o7777
    }

    fn files(dir: &Path) -> usize {
        fs::read_dir(dir).unwrap().count()
    }

    #[test]
    fn only_a_login_whose_token_would_be_lost_is_archived() {
        use SavedCopy::{Newer, OlderOrUnknown, SameToken};
        let root = tempfile::tempdir().unwrap();
        for (refreshable, saved, unsaved) in [
            (true, &[][..], true),
            (true, &[OlderOrUnknown, OlderOrUnknown], true),
            (true, &[OlderOrUnknown, SameToken], false),
            (true, &[Newer], false),
            (false, &[], false),
            (false, &[OlderOrUnknown], false),
        ] {
            let login = OutgoingLogin {
                contents: LOGIN,
                refreshable,
                saved,
            };
            assert_eq!(login.is_unsaved(), unsaved, "{refreshable} {saved:?}");
            if !unsaved {
                assert_eq!(protect(&login, root.path()).unwrap(), Protection::NotNeeded);
            }
        }
        assert_eq!(files(root.path()), 0);
    }

    #[test]
    fn archives_are_private_and_written_once() {
        let root = tempfile::tempdir().unwrap();
        let secrets = root.path().join("missing/secrets");
        let Protection::Archived(path) = protect(&unsaved(LOGIN), &secrets).unwrap() else {
            panic!("expected a new archive");
        };
        let dir = secrets.join(RECOVERY_DIR);
        assert_eq!(path.parent(), Some(dir.as_path()));
        assert_eq!(fs::read(&path).unwrap(), LOGIN);
        assert_eq!(
            (mode(&secrets), mode(&dir), mode(&path)),
            (0o700, 0o700, 0o600)
        );

        // A repeated run also repairs modes that were loosened by hand.
        fs::set_permissions(&dir, Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            protect(&unsaved(LOGIN), &secrets).unwrap(),
            Protection::AlreadyArchived(path.clone())
        );
        assert_eq!((mode(&dir), mode(&path)), (0o700, 0o600));
        assert_eq!(files(&dir), 1);

        let other = protect(&unsaved(b"other"), &secrets).unwrap();
        assert!(matches!(other, Protection::Archived(new) if new != path));
        assert_eq!(files(&dir), 2);
    }

    #[test]
    fn an_existing_file_or_link_is_never_replaced_or_followed() {
        let root = tempfile::tempdir().unwrap();
        let Protection::Archived(path) = protect(&unsaved(LOGIN), root.path()).unwrap() else {
            panic!("expected a new archive");
        };
        fs::write(&path, b"damaged").unwrap();
        protect(&unsaved(LOGIN), root.path()).unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        assert_eq!(files(&root.path().join(RECOVERY_DIR)), 1);

        let linked = tempfile::tempdir().unwrap();
        symlink(root.path(), linked.path().join(RECOVERY_DIR)).unwrap();
        let before = files(root.path());
        protect(&unsaved(LOGIN), linked.path()).unwrap_err();
        assert_eq!(files(root.path()), before);
    }
}
