//! Private runtime directory and per-incarnation socket namespace.
use super::*;

pub(crate) fn runtime_namespace(
    context: &CliContext,
    record: &SessionRecord,
) -> Result<String, CliError> {
    let launch_id = record
        .runtime
        .as_ref()
        .map(|runtime| runtime.launch_id.as_str())
        .filter(|launch_id| !launch_id.is_empty())
        .ok_or_else(|| {
            CliError::data(
                "runtime-id-missing",
                "session runtime is missing its launch metadata",
                Some(json!({ "id": record.id })),
            )
        })?;
    let mut digest = Sha256::new();
    digest.update(context.state_dir.as_os_str().as_bytes());
    digest.update([0]);
    digest.update(record.id.as_bytes());
    digest.update([0]);
    digest.update(launch_id.as_bytes());
    Ok(digest
        .finalize()
        .iter()
        .take(RUNTIME_NAMESPACE_BYTES)
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

pub(crate) fn validate_private_runtime_dir(path: &Path) -> Result<(), CliError> {
    let metadata = fs::symlink_metadata(path).map_err(|err| {
        CliError::runtime(
            "codex-app-server-runtime-dir-unavailable",
            format!("Codex app-server runtime directory is unavailable: {err}"),
            None,
        )
    })?;
    if metadata.file_type().is_symlink()
        || !metadata.is_dir()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o077 != 0
    {
        return Err(CliError::runtime(
            "codex-app-server-runtime-dir-unsafe",
            "Codex app-server requires an owned, non-symlinked 0700 runtime directory",
            None,
        ));
    }
    Ok(())
}

pub(crate) fn private_runtime_dir(state_dir: &Path) -> Result<PathBuf, CliError> {
    let runtime_root = crate::codex_runtime_dir::runtime_root(state_dir)?;
    validate_private_runtime_dir(&runtime_root)?;
    let dir = runtime_root.join("agent-session");
    match fs::create_dir(&dir) {
        Ok(()) => fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).map_err(|err| {
            CliError::runtime(
                "codex-app-server-runtime-dir-unavailable",
                format!("failed to secure the Codex app-server runtime directory: {err}"),
                None,
            )
        })?,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(err) => {
            return Err(CliError::runtime(
                "codex-app-server-runtime-dir-unavailable",
                format!("failed to create the Codex app-server runtime directory: {err}"),
                None,
            ));
        }
    }
    validate_private_runtime_dir(&dir)?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use nils_test_support::{EnvGuard, GlobalStateLock};
    use pretty_assertions::assert_eq;
    use std::sync::Barrier;

    #[test]
    fn first_uses_at_the_same_time_all_get_the_private_directory() {
        const USES: usize = 4;
        let lock = GlobalStateLock::new();
        let root = tempfile::tempdir().unwrap();
        fs::set_permissions(root.path(), fs::Permissions::from_mode(0o700)).unwrap();
        let _root = EnvGuard::set(&lock, "XDG_RUNTIME_DIR", root.path().to_str().unwrap());
        let dir = root.path().join("agent-session");
        // One round rarely has a use between two steps of another one.
        for round in 0..500 {
            let start = Barrier::new(USES);
            let first_use = || {
                start.wait();
                private_runtime_dir(root.path()).map_err(|error| error.code().to_owned())
            };
            let results: Vec<_> = thread::scope(|scope| {
                let uses: Vec<_> = (0..USES).map(|_| scope.spawn(first_use)).collect();
                uses.into_iter().map(|used| used.join().unwrap()).collect()
            });
            assert_eq!(results, vec![Ok(dir.clone()); USES], "round {round}");
            assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
            fs::remove_dir(&dir).unwrap();
        }
    }
}
