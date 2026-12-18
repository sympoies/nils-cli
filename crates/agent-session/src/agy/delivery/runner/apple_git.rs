use std::os::unix::fs::MetadataExt;
use std::path::Path;

// Apple Git reads its bundled configuration below the admin-writable
// applications directory. Only the active installation can use this exception.
#[cfg(target_os = "macos")]
pub(super) fn system_config(file: &Path, exec: &Path) -> bool {
    let applications = Path::new("/Applications");
    applications.symlink_metadata().is_ok_and(|meta| {
        meta.is_dir()
            && meta.uid() == 0
            && meta.gid() == 80 // macOS admin
            && accepts(applications, meta.mode(), file, exec)
    })
}

fn accepts(applications: &Path, mode: u32, file: &Path, exec: &Path) -> bool {
    let Some(bundle) = file
        .strip_prefix(applications)
        .ok()
        .and_then(|p| p.iter().next())
    else {
        return false;
    };
    let usr = applications.join(bundle).join("Contents/Developer/usr");
    if mode & 0o7777 != 0o775
        || Path::new(bundle).extension().is_none_or(|ext| ext != "app")
        || exec != usr.join("libexec/git-core")
        || file != usr.join("share/git-core/gitconfig")
    {
        return false;
    }
    let uid = unsafe { libc::geteuid() };
    file.ancestors()
        .take_while(|part| *part != applications)
        .all(|part| {
            part.symlink_metadata().is_ok_and(|meta| {
                (if part == file {
                    meta.is_file()
                } else {
                    meta.is_dir()
                }) && (meta.uid() == 0 || meta.uid() == uid)
                    && meta.mode() & 0o022 == 0
            })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn only_regular_config_under_exact_applications_mode_qualifies() {
        let tmp = tempfile::tempdir().unwrap();
        let applications = tmp.path().canonicalize().unwrap();
        let usr = applications.join("Xcode.app/Contents/Developer/usr");
        let exec = usr.join("libexec/git-core");
        let file = usr.join("share/git-core/gitconfig");
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, b"").unwrap();

        let regular = accepts(&applications, 0o775, &file, &exec);
        let setgid = accepts(&applications, 0o2775, &file, &exec);
        // The generic sticky-ancestor rule is separate from this exception.
        assert!(!accepts(&applications, 0o1775, &file, &exec));
        assert!(!accepts(&applications, 0o4775, &file, &exec));
        fs::remove_file(&file).unwrap();
        fs::create_dir(&file).unwrap();
        let directory = accepts(&applications, 0o775, &file, &exec);
        pretty_assertions::assert_eq!((regular, setgid, directory), (true, false, false));
    }
}
