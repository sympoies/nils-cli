//! Apple Git 2.54.0 (Apple Git-157) reports its bundled gitconfig as unknown.
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use super::{Command, OsStr, probe, protect};

pub(super) fn active_config(root: &Path) -> impl Fn(&[u8]) -> bool {
    let exec = std::cell::LazyCell::new(|| {
        let mut git = Command::new("git");
        protect(&mut git);
        git.env_remove("GIT_EXEC_PATH").arg("--exec-path");
        let output = probe::run(&mut git).ok()?;
        let path = output.stdout.strip_suffix(b"\n")?;
        output
            .status
            .success()
            .then(|| PathBuf::from(OsStr::from_bytes(path)))
    });
    move |file| {
        exec.as_ref()
            .is_some_and(|exec| verified(root, Path::new(OsStr::from_bytes(file)), exec))
    }
}

fn verified(root: &Path, file: &Path, exec: &Path) -> bool {
    let applications = root.join("Applications");
    let usr = if let Ok(relative) = file.strip_prefix(&applications) {
        let Some(bundle) = relative.iter().next() else {
            return false;
        };
        if Path::new(bundle).extension().is_none_or(|ext| ext != "app") {
            return false;
        }
        applications.join(bundle).join("Contents/Developer/usr")
    } else {
        root.join("Library/Developer/CommandLineTools/usr")
    };
    if file != usr.join("share/git-core/gitconfig") || exec != usr.join("libexec/git-core") {
        return false;
    }

    // Apply the same bundle checks as #4905. Only /Applications may be
    // group-writable, and only with the standard macOS root:admin permissions.
    let uid = unsafe { libc::geteuid() };
    file.ancestors()
        .take_while(|part| *part != root)
        .all(|part| {
            part.symlink_metadata().is_ok_and(|meta| {
                if part == applications && meta.mode() & 0o7777 == 0o775 {
                    return meta.is_dir() && meta.uid() == 0 && meta.gid() == 80;
                }
                (if part == file {
                    meta.is_file()
                } else {
                    meta.is_dir()
                }) && (meta.uid() == 0 || meta.uid() == uid)
                    && meta.mode() & 0o022 == 0
            })
        })
}
