//! Keep both the preflight and deletion walk on the tmp root's mount.
use super::*;
use std::ffi::{CStr, CString};
use std::os::fd::{AsRawFd, FromRawFd, IntoRawFd};

#[cfg(target_os = "linux")]
type MountId = u64;
#[cfg(target_os = "macos")]
type MountId = Vec<libc::c_char>;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
type MountId = ();

pub(super) struct Boundary {
    root: fs::File,
    mount: MountId,
}

fn untrusted() -> io::Error {
    io::Error::other("session tmp tree is untrusted")
}

impl Boundary {
    pub(super) fn open(path: &Path) -> io::Result<Self> {
        let root = fs::OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        let mount = mount_id(&root).ok_or_else(untrusted)?;
        Ok(Self { root, mount })
    }

    pub(super) fn trusted_tree(&self, id: &str) -> bool {
        CString::new(id).is_ok_and(|name| visit(&self.root, &name, &self.mount, false).is_ok())
    }

    pub(super) fn remove_tree(&self, id: &str) -> io::Result<()> {
        let name = CString::new(id).map_err(|_| untrusted())?;
        visit(&self.root, &name, &self.mount, true)
    }
}

fn visit(parent: &fs::File, name: &CStr, mount: &MountId, remove: bool) -> io::Result<()> {
    // Pin the object before checking its mount. A concurrent overmount cannot
    // redirect this descriptor; unlinkat never recurses into a replacement.
    // SAFETY: parent is open and name is NUL-terminated, without a slash.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor, now exclusively owned by File.
    let file = unsafe { fs::File::from_raw_fd(fd) };
    let metadata = file.metadata()?;
    // SAFETY: geteuid has no preconditions.
    if metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o022 != 0
        || mount_id(&file).as_ref() != Some(mount)
    {
        return Err(untrusted());
    }
    let flags = if metadata.is_dir() {
        for child in names(&file)? {
            // Only children can be unlink-only leaves. The session path itself
            // must still pass the no-follow open above on both walks.
            match child_kind(&file, &child, mount)? {
                libc::S_IFLNK | libc::S_IFSOCK => {
                    if remove {
                        unlink(&file, &child, 0)?;
                    }
                }
                libc::S_IFDIR | libc::S_IFREG => visit(&file, &child, mount, remove)?,
                _ => return Err(untrusted()),
            }
        }
        libc::AT_REMOVEDIR
    } else if metadata.is_file() {
        0
    } else {
        return Err(untrusted());
    };
    if remove {
        unlink(parent, name, flags)?;
    }
    Ok(())
}

fn unlink(parent: &fs::File, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    // SAFETY: parent is open and name is one NUL-terminated component.
    // unlinkat never follows a replacement link or traverses a mount.
    if unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), flags) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn child_kind(parent: &fs::File, name: &CStr, mount: &MountId) -> io::Result<libc::mode_t> {
    #[cfg(target_os = "linux")]
    let (mode, uid) = {
        let fields = libc::STATX_TYPE | libc::STATX_MODE | libc::STATX_UID;
        let stat = statx(parent, name, fields).ok_or_else(untrusted)?;
        if stat.stx_mnt_id != *mount {
            return Err(untrusted());
        }
        (libc::mode_t::from(stat.stx_mode), stat.stx_uid)
    };
    #[cfg(not(target_os = "linux"))]
    let (mode, uid) = {
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        // SAFETY: parent is open, name is one component and stat is writable.
        if unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        } != 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: fstatat initialized stat on success.
        let stat = unsafe { stat.assume_init() };
        // The pinned parent has already passed the macOS mount check.
        if mount_id(parent).as_ref() != Some(mount)
            || stat.st_dev as u64 != parent.metadata()?.dev()
        {
            return Err(untrusted());
        }
        (stat.st_mode, stat.st_uid)
    };
    #[cfg(test)]
    let uid = tests::child_uid(name, uid);
    let kind = mode & libc::S_IFMT;
    // Linux symlinks report 0777 regardless of the target's permissions.
    // SAFETY: geteuid has no preconditions.
    if uid != unsafe { libc::geteuid() } || (kind != libc::S_IFLNK && mode & 0o022 != 0) {
        return Err(untrusted());
    }
    Ok(kind)
}

#[cfg(target_os = "linux")]
fn mount_id(file: &fs::File) -> Option<MountId> {
    statx(file, c"", 0).map(|stat| stat.stx_mnt_id)
}

#[cfg(target_os = "linux")]
fn statx(file: &fs::File, name: &CStr, fields: u32) -> Option<libc::statx> {
    let mask = fields | libc::STATX_MNT_ID;
    let mut stat = std::mem::MaybeUninit::<libc::statx>::uninit();
    // Linux 5.8+ supplies mount IDs, including distinct IDs for bind mounts.
    // Missing evidence on an older kernel is a retention decision, not a
    // reason to fall back to st_dev (which cannot recognize same-device binds).
    // SAFETY: the descriptor and C string are valid; stat is writable.
    let result = unsafe {
        libc::statx(
            file.as_raw_fd(),
            name.as_ptr(),
            libc::AT_EMPTY_PATH | libc::AT_SYMLINK_NOFOLLOW,
            mask,
            stat.as_mut_ptr(),
        )
    };
    if result != 0 {
        return None;
    }
    // SAFETY: statx succeeded and initialized stat.
    let stat = unsafe { stat.assume_init() };
    (stat.stx_mask & mask == mask).then_some(stat)
}

#[cfg(target_os = "macos")]
fn mount_id(file: &fs::File) -> Option<MountId> {
    let mut stat = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: the descriptor is live and stat points to writable storage.
    if unsafe { libc::fstatfs(file.as_raw_fd(), stat.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: fstatfs succeeded and initialized stat. Mounted-on names identify
    // nested mount points, even when their backing filesystem is shared.
    let stat = unsafe { stat.assume_init() };
    let end = stat.f_mntonname.iter().position(|byte| *byte == 0)?;
    (end > 0).then(|| stat.f_mntonname[..end].to_vec())
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn mount_id(_file: &fs::File) -> Option<MountId> {
    None
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn names(file: &fs::File) -> io::Result<Vec<CString>> {
    let fd = file.try_clone()?.into_raw_fd();
    // SAFETY: fd is a new owned descriptor for a directory.
    let stream = unsafe { libc::fdopendir(fd) };
    if stream.is_null() {
        let error = io::Error::last_os_error();
        // SAFETY: failed fdopendir did not take ownership of fd.
        unsafe { libc::close(fd) };
        return Err(error);
    }
    struct Directory(*mut libc::DIR);
    impl Drop for Directory {
        fn drop(&mut self) {
            // SAFETY: this wrapper uniquely owns a live directory stream.
            unsafe { libc::closedir(self.0) };
        }
    }
    let stream = Directory(stream);
    let mut names = Vec::new();
    loop {
        // SAFETY: errno is thread-local; stream is live and used by this thread
        // only. Copy each entry before the next readdir invalidates its buffer.
        unsafe {
            #[cfg(target_os = "linux")]
            let errno = libc::__errno_location();
            #[cfg(target_os = "macos")]
            let errno = libc::__error();
            *errno = 0;
            let entry = libc::readdir(stream.0);
            if entry.is_null() {
                return if *errno == 0 {
                    Ok(names)
                } else {
                    Err(io::Error::from_raw_os_error(*errno))
                };
            }
            let name = CStr::from_ptr((*entry).d_name.as_ptr());
            if name != c"." && name != c".." {
                names.push(name.to_owned());
            }
        }
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn names(_file: &fs::File) -> io::Result<Vec<CString>> {
    Err(untrusted())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;
    use std::os::unix::fs::{FileTypeExt, symlink};
    use std::os::unix::net::UnixListener;

    thread_local! {
        // Only change the UID returned for this test's leaf. No second user is required.
        static FOREIGN_LEAF: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    pub(super) fn child_uid(name: &CStr, uid: libc::uid_t) -> libc::uid_t {
        if name == c"leaf" && FOREIGN_LEAF.get() {
            uid ^ 1
        } else {
            uid
        }
    }

    fn assert_foreign_leaf_retained(root: &Path) {
        let dir = root.join("session");
        fs::write(dir.join("keep"), "canary").unwrap();
        let boundary = Boundary::open(root).unwrap();
        assert!(boundary.trusted_tree("session"));

        FOREIGN_LEAF.set(true);
        let result = super::super::reclaim_for_launch(root, "session");
        FOREIGN_LEAF.set(false);
        assert!(result.is_err());
        assert_eq!(fs::read(dir.join("keep")).unwrap(), b"canary");
    }

    #[test]
    fn foreign_owned_link_keeps_the_whole_tree() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("session");
        fs::create_dir(&dir).unwrap();
        let link = dir.join("leaf");
        symlink("missing", &link).unwrap();
        assert_foreign_leaf_retained(root.path());
        assert_eq!(fs::read_link(link).unwrap(), Path::new("missing"));
    }

    #[test]
    fn foreign_owned_socket_keeps_the_whole_tree() {
        let (root, socket) = nils_test_support::short_socket_path("s");
        let dir = root.path().join("session");
        fs::create_dir(&dir).unwrap();
        let _listener = UnixListener::bind(&socket).unwrap();
        let leaf = dir.join("leaf");
        fs::rename(socket, &leaf).unwrap();
        assert_foreign_leaf_retained(root.path());
        assert!(leaf.symlink_metadata().unwrap().file_type().is_socket());
    }

    #[test]
    fn removal_never_follows_a_directory_replaced_after_preflight() {
        let fixture = tempfile::tempdir().unwrap();
        let root = fixture.path().join("root");
        let child = root.join("session/child");
        let outside = fixture.path().join("outside");
        fs::create_dir_all(&child).unwrap();
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("keep"), "canary").unwrap();
        let boundary = Boundary::open(&root).unwrap();
        assert!(boundary.trusted_tree("session"));

        fs::remove_dir(&child).unwrap();
        symlink(&outside, &child).unwrap();
        boundary.remove_tree("session").unwrap();
        assert!(!root.join("session").exists());
        assert_eq!(fs::read(outside.join("keep")).unwrap(), b"canary");
    }
}
