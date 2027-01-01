//! The App private key file: owner-only, regular, read just before signing.
use super::super::Result;
use super::key_path::{KeyPath, unusable};
use std::io::Read;
use std::os::unix::fs::MetadataExt;

const KEY_LIMIT: u64 = 64 * 1024;

fn owner_only(uid: libc::uid_t, mode: libc::mode_t) -> bool {
    mode & libc::S_IFMT == libc::S_IFREG && uid == unsafe { libc::geteuid() } && mode & 0o077 == 0
}

impl KeyPath {
    /// Selection checks metadata only, without following the final component.
    pub(super) fn check_file(&self) -> Result<()> {
        let stat = self.metadata()?;
        if !owner_only(stat.st_uid, stat.st_mode) || stat.st_mode & 0o400 == 0 {
            return Err(unusable());
        }
        Ok(())
    }

    /// Check and read the same open file even if its name is replaced.
    pub(super) fn read(&self) -> Result<Vec<u8>> {
        let file = self.open()?;
        let meta = file.metadata().map_err(|_| unusable())?;
        if !owner_only(meta.uid(), meta.mode() as libc::mode_t) {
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
}

#[cfg(test)]
mod tests {
    use super::super::key_path::PolicyDir;
    use super::*;
    use pretty_assertions::assert_eq;
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    fn read(path: &Path) -> Result<Vec<u8>> {
        KeyPath::resolve(path, None)?.read()
    }

    fn file(dir: &Path, name: &str, mode: u32, content: &[u8]) -> std::path::PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, content).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode)).unwrap();
        path
    }

    #[test]
    fn a_foreign_owner_is_refused_even_for_a_private_regular_file() {
        let other = unsafe { libc::geteuid() } ^ 1;
        assert!(!owner_only(other, libc::S_IFREG | 0o600));
    }

    #[test]
    fn a_directory_swap_after_check_cannot_redirect_the_open() {
        let home = tempfile::tempdir().unwrap();
        let base = home.path().join("policy");
        let keys = base.join("keys");
        fs::create_dir_all(&keys).unwrap();
        let pem = nils_test_support::rsa_key::rsa_test_key().pem.as_bytes();
        let path = file(&keys, "app.pem", 0o600, pem);
        file(home.path(), "app.pem", 0o600, pem);
        let pinned = KeyPath::resolve(&path, Some(&PolicyDir::new(&base))).unwrap();
        pinned.check_file().unwrap();
        fs::rename(&keys, base.join("original")).unwrap();
        symlink(home.path(), &keys).unwrap();
        let opened = pinned.open().unwrap().metadata().unwrap();
        let original = fs::metadata(base.join("original/app.pem")).unwrap();
        assert_eq!(
            (opened.dev(), opened.ino()),
            (original.dev(), original.ino())
        );
        // Removing the original must fail closed even though the outside key exists.
        fs::remove_file(base.join("original/app.pem")).unwrap();
        assert_eq!(pinned.read().unwrap_err().code, "identity_app_key_unusable");
    }

    #[test]
    fn a_signal_during_an_absolute_open_does_not_fail_it() {
        extern "C" fn ignore(_: libc::c_int) {}
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("fifo");
        let name = std::ffi::CString::new(path.to_str().unwrap()).unwrap();
        // Opening a FIFO blocks until a writer appears, which leaves time to interrupt it.
        assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
        // SAFETY: the handler does nothing. Without SA_RESTART the kernel reports EINTR.
        unsafe {
            let mut action: libc::sigaction = std::mem::zeroed();
            action.sa_sigaction = ignore as extern "C" fn(libc::c_int) as libc::sighandler_t;
            assert_eq!(
                libc::sigaction(libc::SIGUSR2, &action, std::ptr::null_mut()),
                0
            );
        }
        let (send, receive) = std::sync::mpsc::channel();
        let target = path.clone();
        let opener = std::thread::spawn(move || {
            send.send(unsafe { libc::pthread_self() }).unwrap();
            KeyPath::resolve(&target, None).unwrap().open().is_ok()
        });
        let thread = receive.recv().unwrap();
        for _ in 0..20 {
            if opener.is_finished() {
                break;
            }
            // SAFETY: the thread is not joined yet, so its identifier is still valid.
            unsafe { libc::pthread_kill(thread, libc::SIGUSR2) };
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        // Read and write access opens a FIFO without waiting for a peer.
        let _peer = fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&path)
            .unwrap();
        assert!(opener.join().unwrap());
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
