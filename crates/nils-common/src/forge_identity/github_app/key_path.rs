//! Relative `private_key_file` values name a file next to the policy file, so one policy
//! deploys to hosts whose home directories differ. No `~` or environment expansion.
use super::super::policy::Credential;
use super::super::{Error, Policy, Result};
use std::ffi::{CStr, CString, OsStr};
use std::fs::File;
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};
use std::sync::OnceLock;

#[derive(Debug, Clone)]
pub(super) struct PolicyDir {
    path: PathBuf,
    canonical: OnceLock<PathBuf>,
}

impl PolicyDir {
    pub(super) fn new(path: &Path) -> Self {
        Self {
            path: path.to_owned(),
            canonical: OnceLock::new(),
        }
    }
}

/// Remember the base without requiring any key directories to exist at load time.
pub(in super::super) fn anchor_relative_keys(policy: &mut Policy, policy_dir: &Path) {
    for credential in policy.credentials.values_mut() {
        if let Credential::GithubApp(app) = credential
            && app.private_key_file.is_relative()
        {
            app.private_key_file = policy_dir.join(&app.private_key_file);
            app.policy_dir = Some(PolicyDir::new(policy_dir));
        }
    }
}

pub(super) fn unusable() -> Error {
    Error::new("identity_app_key_unusable")
}

fn c_name(name: &OsStr) -> Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| unusable())
}

// Search permission suffices for the directories leading to the key.
#[cfg(target_os = "linux")]
const DIRECTORY: i32 = libc::O_DIRECTORY | libc::O_PATH;
#[cfg(target_os = "macos")]
const DIRECTORY: i32 = libc::O_SEARCH;
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
const DIRECTORY: i32 = libc::O_DIRECTORY | libc::O_RDONLY;

fn open_at(parent: RawFd, name: &CStr, flags: i32) -> Result<File> {
    let fd = loop {
        // SAFETY: name is NUL-terminated and no caller requests file creation.
        let fd = unsafe {
            libc::openat(
                parent,
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd >= 0 {
            break fd;
        }
        // A signal is not a verdict on the key. Retry as std::fs::File::open does.
        if std::io::Error::last_os_error().kind() != std::io::ErrorKind::Interrupted {
            return Err(unusable());
        }
    };
    // SAFETY: openat returned a new descriptor owned by this File.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// A single leaf under a pinned parent, or an unrestricted absolute path.
pub(super) struct KeyPath {
    directory: Option<File>,
    name: CString,
}

impl KeyPath {
    pub(super) fn resolve(path: &Path, policy_dir: Option<&PolicyDir>) -> Result<Self> {
        let Some(base) = policy_dir else {
            // A bare Policy::parse has no directory against which to resolve a relative key.
            if !path.is_absolute() {
                return Err(unusable());
            }
            return Ok(Self {
                directory: None,
                name: c_name(path.as_os_str())?,
            });
        };
        let leaf = path.file_name().ok_or_else(unusable)?;
        // Path::file_name normalizes trailing slashes and "/." away.
        let bytes = path.as_os_str().as_bytes();
        if bytes.ends_with(b"/") || bytes.ends_with(b"/.") {
            return Err(unusable());
        }
        let root = base.path.canonicalize().map_err(|_| unusable())?;
        let parent = path
            .parent()
            .ok_or_else(unusable)?
            .canonicalize()
            .map_err(|_| unusable())?;
        // Replacing the policy directory itself must not rebase a selected key.
        if !parent.starts_with(&root) || base.canonical.get_or_init(|| root.clone()) != &root {
            return Err(Error::new("identity_policy_invalid"));
        }

        // Never reopen the canonical string in one call. Pin every component from
        // the filesystem root so a substituted symlink cannot redirect the walk.
        let mut directory = open_at(libc::AT_FDCWD, c"/", DIRECTORY)?;
        for component in parent.components() {
            if let Component::Normal(name) = component {
                directory = open_at(directory.as_raw_fd(), &c_name(name)?, DIRECTORY)?;
            }
        }
        Ok(Self {
            directory: Some(directory),
            name: c_name(leaf)?,
        })
    }

    fn dir_fd(&self) -> RawFd {
        self.directory
            .as_ref()
            .map_or(libc::AT_FDCWD, AsRawFd::as_raw_fd)
    }

    pub(super) fn metadata(&self) -> Result<libc::stat> {
        let mut stat = std::mem::MaybeUninit::uninit();
        // SAFETY: the parent and name live through the call. Success initializes stat.
        unsafe {
            if libc::fstatat(
                self.dir_fd(),
                self.name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            ) != 0
            {
                return Err(unusable());
            }
            Ok(stat.assume_init())
        }
    }

    pub(super) fn open(&self) -> Result<File> {
        // A substituted FIFO must not block before we can verify the opened file.
        let flags = if self.directory.is_some() {
            libc::O_NONBLOCK
        } else {
            0
        };
        open_at(self.dir_fd(), &self.name, libc::O_RDONLY | flags)
    }
}
