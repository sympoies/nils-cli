use std::collections::VecDeque;
use std::fs;
use std::io;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

use crate::error::HookError;

const LIMIT: u64 = 1024 * 1024;

fn trusted_file(metadata: &fs::Metadata, uid: u32) -> bool {
    metadata.is_file()
        && metadata.uid() == uid
        && metadata.permissions().mode() & 0o022 == 0
        && metadata.len() <= LIMIT
}

fn trusted_directory(metadata: &fs::Metadata, uid: u32) -> bool {
    metadata.is_dir()
        && metadata.permissions().mode() & 0o022 == 0
        && (metadata.uid() == 0 || metadata.uid() == uid)
}

fn untrusted() -> HookError {
    HookError::data(
        "provider-config-untrusted",
        "provider config type, owner, mode, or size is untrusted",
    )
}

fn components(path: &Path) -> VecDeque<std::ffi::OsString> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_os_string()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect()
}

// Symlink permissions are not meaningful on Unix; ownership and every
// directory controlling resolution are checked instead.
fn resolve_link(path: &Path) -> Result<PathBuf, HookError> {
    let root = fs::symlink_metadata("/").map_err(|_| untrusted())?;
    if !root.is_dir() || root.uid() != 0 || root.permissions().mode() & 0o022 != 0 {
        return Err(untrusted());
    }
    let mut pending = components(path);
    let mut resolved = PathBuf::from("/");
    let mut hops = 0;
    while let Some(part) = pending.pop_front() {
        if part == ".." {
            resolved.pop();
            continue;
        }
        resolved.push(&part);
        let metadata = fs::symlink_metadata(&resolved).map_err(|_| untrusted())?;
        if metadata.file_type().is_symlink() {
            hops += 1;
            if hops > 40 || metadata.uid() != unsafe { libc::geteuid() } || metadata.len() > LIMIT {
                return Err(untrusted());
            }
            let target = fs::read_link(&resolved).map_err(|_| untrusted())?;
            resolved.pop();
            if target.is_absolute() {
                resolved = PathBuf::from("/");
            }
            let mut target_parts = components(&target);
            target_parts.append(&mut pending);
            pending = target_parts;
        } else if !pending.is_empty() {
            if !trusted_directory(&metadata, unsafe { libc::geteuid() }) {
                return Err(untrusted());
            }
        } else if !trusted_file(&metadata, unsafe { libc::geteuid() }) {
            return Err(untrusted());
        }
    }
    let metadata = fs::symlink_metadata(&resolved).map_err(|_| untrusted())?;
    if !trusted_file(&metadata, unsafe { libc::geteuid() }) {
        return Err(untrusted());
    }
    Ok(resolved)
}

pub(super) fn preserve_empty_targets(mut plan: super::Plan) -> super::Plan {
    for file in &mut plan.files {
        if file.original.is_some()
            && file.candidate.is_none()
            && fs::symlink_metadata(&file.path)
                .is_ok_and(|metadata| metadata.file_type().is_symlink())
        {
            file.candidate = Some(if file.path.extension().is_some_and(|ext| ext == "json") {
                b"{}\n".to_vec()
            } else {
                Vec::new()
            });
        }
    }
    plan
}

pub(super) fn write_path(path: &Path) -> Result<PathBuf, HookError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => resolve_link(path),
        _ => Ok(path.to_path_buf()),
    }
}

pub(super) fn read_optional_config(path: &Path) -> Result<Option<Vec<u8>>, HookError> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(_) => {
            return Err(HookError::runtime(
                "provider-config-unavailable",
                "provider config metadata is unavailable",
            ));
        }
    };
    let path = if metadata.file_type().is_symlink() {
        resolve_link(path)?
    } else {
        if !trusted_file(&metadata, unsafe { libc::geteuid() }) {
            return Err(untrusted());
        }
        path.to_path_buf()
    };
    fs::read(path).map(Some).map_err(|_| {
        HookError::runtime("provider-config-read-failed", "provider config read failed")
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn foreign_owned_directory_is_untrusted() {
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let metadata = directory.path().metadata().unwrap();
        assert!(trusted_directory(&metadata, metadata.uid()));
        assert!(!trusted_directory(
            &metadata,
            metadata.uid().wrapping_add(1)
        ));
    }

    #[test]
    fn foreign_owned_target_is_untrusted() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let metadata = file.as_file().metadata().unwrap();
        assert!(trusted_file(&metadata, metadata.uid()));
        assert!(!trusted_file(&metadata, metadata.uid().wrapping_add(1)));
    }
}
