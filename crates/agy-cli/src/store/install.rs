//! Stage the destination while agy still selects the previous file. A switch
//! commits for managed readers with the inner marker, after local selection.
use super::{InstallState, Login, LoginKind, LoginMode, StoreError, StoreResult, agy, fs, home};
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
    if !cfg!(target_os = "linux") && super::original_only(home) && login.kind == LoginKind::Unified
    {
        return Err(super::unsupported());
    }
    let active =
        LoginKind::selected(home, LoginMode::FileStorage).map_err(|_| super::unsupported())?;
    let parent = if cfg!(target_os = "linux") {
        Some(LoginKind::selected(home, LoginMode::Local).map_err(|_| super::unsupported())?)
    } else {
        None
    };
    let target = login.kind.file(home);
    fs::write_atomic(&target, &login.payload, fs::SECRET_FILE_MODE).map_err(|_| failed())?;
    // Stage local selection first. The inner marker commits managed and SSH
    // selection. Retry each marker independently after an interrupted write.
    if parent.is_some_and(|kind| kind != login.kind) {
        select(&agy::parent_marker(home), login.kind)?;
    }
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

    #[cfg(target_os = "linux")]
    #[test]
    fn retry_after_each_install_step_converges_both_markers() {
        for active in [LoginKind::Original, LoginKind::Unified] {
            for step in 1..=3 {
                let dir = tempfile::tempdir().unwrap();
                let home = dir.path();
                let prior = Login {
                    kind: active,
                    payload: std::process::id().to_le_bytes().to_vec(),
                };
                let next = Login {
                    kind: if active == LoginKind::Original {
                        LoginKind::Unified
                    } else {
                        LoginKind::Original
                    },
                    payload: std::process::id().to_be_bytes().to_vec(),
                };
                install(home, &prior).unwrap();
                fs::write_atomic(&next.kind.file(home), &next.payload, fs::SECRET_FILE_MODE)
                    .unwrap();
                if step >= 2 {
                    select(&agy::parent_marker(home), next.kind).unwrap();
                }
                if step == 3 {
                    select(&agy::marker(home), next.kind).unwrap();
                }
                let managed = if step == 3 { &next } else { &prior };
                assert!(super::super::read_in(home).unwrap().as_ref() == Some(managed));
                let local = if step >= 2 { next.kind } else { active };
                assert_eq!(LoginKind::selected(home, LoginMode::Local).unwrap(), local);
                install(home, &next).unwrap();
                for mode in [LoginMode::Local, LoginMode::FileStorage] {
                    assert_eq!(LoginKind::selected(home, mode).unwrap(), next.kind);
                }
                assert!(std::fs::read(active.file(home)).unwrap() == prior.payload);
            }
        }
    }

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
            assert_eq!(
                LoginKind::selected(home, LoginMode::FileStorage).ok(),
                Some(next)
            );
        }
    }
}
