//! Stage the destination while agy still selects the previous file. A switch
//! commits with one marker change. An interrupted switch leaves the inactive
//! file alone until a later install targets that layout.
use super::{InstallState, Login, LoginKind, StoreError, StoreResult, agy, fs, home};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

pub fn write_live(login: &Login) -> StoreResult<()> {
    install(&home()?, login)
}

pub fn install(home: &Path, login: &Login) -> StoreResult<()> {
    commit(home, login, None)
}

pub fn install_if_unchanged(login: &Login, before: InstallState) -> StoreResult<()> {
    commit(&home()?, login, Some(&before))
}

fn commit(home: &Path, login: &Login, expected: Option<&InstallState>) -> StoreResult<()> {
    let failed = || StoreError::new("login-write-failed", "the live login could not be written");
    let dir = agy::directory(home);
    std::fs::DirBuilder::new()
        .mode(0o700)
        .recursive(true)
        .create(&dir)
        .map_err(|_| failed())?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(|_| failed())?;
    let _writer = super::writer_lock(&dir)?;
    if let Some(before) = expected
        && &super::read_selection(home, super::ReadPurpose::Install)? != before
    {
        return Err(StoreError::new(
            "login-changed-during-pull",
            "agy-remote-pull: the live login changed during the pull; run it again",
        ));
    }
    if super::original_only(home) && login.kind == LoginKind::Unified {
        return Err(super::unsupported());
    }
    let active = LoginKind::selected(home).map_err(|_| super::unsupported())?;
    let target = login.kind.file(home);
    fs::write_atomic(&target, &login.payload, fs::SECRET_FILE_MODE).map_err(|_| failed())?;
    if active != login.kind {
        select(&agy::marker(home), login.kind)?;
    }
    Ok(())
}

fn select(marker: &Path, kind: LoginKind) -> StoreResult<()> {
    let failed = || {
        StoreError::new(
            "login-write-failed",
            "the login layout could not be selected",
        )
    };
    match kind {
        LoginKind::Unified => {
            fs::write_atomic(marker, &[], fs::SECRET_FILE_MODE).map_err(|_| failed())
        }
        LoginKind::Original => std::fs::remove_file(marker).map_err(|_| failed()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interrupted_or_failed_marker_changes_leave_the_selected_file_usable() {
        for active in [LoginKind::Original, LoginKind::Unified] {
            let dir = tempfile::tempdir().unwrap();
            let home = dir.path();
            let next = if active == LoginKind::Original {
                LoginKind::Unified
            } else {
                LoginKind::Original
            };
            let prior = Login {
                kind: active,
                payload: std::process::id().to_le_bytes().to_vec(),
            };
            assert!(install(home, &prior).is_ok());
            let token = next.file(home);
            fs::write_atomic(
                &token,
                &std::process::id().to_be_bytes(),
                fs::SECRET_FILE_MODE,
            )
            .unwrap();
            let intact =
                || super::super::read_in(home).is_ok_and(|now| now.as_ref() == Some(&prior));
            assert!(intact());
            // Direct the marker operation at a directory to force both rename
            // and unlink to fail even with elevated file permissions.
            assert!(select(&agy::directory(home), next).is_err());
            assert!(intact());
            assert!(select(&agy::marker(home), next).is_ok());
            assert_eq!(LoginKind::selected(home).ok(), Some(next));
        }
    }
}
