use super::*;
use pretty_assertions::assert_eq;
use std::os::unix::fs::symlink;

fn owned_dir(fixture: &Fixture, id: &str) -> PathBuf {
    let dir = fixture.tmp_dir(id);
    fs::create_dir_all(&dir).unwrap();
    write_owner(
        &dir,
        &Owner {
            schema_version: OWNER_SCHEMA.to_string(),
            session_id: id.to_string(),
            state_dir: display_path(&fixture.state_dir()),
            stopped_at_epoch: None,
        },
    )
    .unwrap();
    dir
}

#[test]
fn sweep_preserves_locked_unreadable_and_symlinked_directories() {
    let fixture = Fixture::new();
    for id in ["busy", "unreadable", "symlinked"] {
        fixture.persist_stopped(id);
        owned_dir(&fixture, id);
    }
    let _held = acquire_session_record_lock(&fixture.context(), "busy").unwrap();
    fs::write(
        session_dir(&fixture.context(), "unreadable").join("session.json"),
        "invalid",
    )
    .unwrap();
    let outside = fixture.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "canary").unwrap();
    symlink(&outside, fixture.tmp_dir("symlinked").join("link")).unwrap();

    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 0);
    assert_eq!(report.retained.get("busy"), Some(&1));
    assert_eq!(report.retained.get("unreadable"), Some(&1));
    assert_eq!(report.retained.get("untrusted"), Some(&1));
    assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "canary");
    for id in ["busy", "unreadable", "symlinked"] {
        assert!(fixture.tmp_dir(id).is_dir());
    }
    mark_stopped(&fixture.state_dir(), "symlinked");
    let _grace = EnvGuard::set(&fixture._lock, GRACE_ENV, "0");
    assert!(
        prepare_launch(
            &fixture.state_dir(),
            &fixture.record("symlinked", json!({}))
        )
        .is_err()
    );
    assert!(fixture.tmp_dir("symlinked").is_dir());
}

#[test]
fn sweep_preserves_symlinked_root_and_writable_directory() {
    let fixture = Fixture::new();
    fixture.persist_stopped("foreign-owner");
    let dir = owned_dir(&fixture, "foreign-owner");
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o777)).unwrap();
    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 0);
    assert_eq!(report.retained.get("untrusted"), Some(&1));
    assert!(dir.is_dir());
    let root = dir.parent().unwrap();
    let moved = fixture.dir.path().join("moved-tmp");
    fs::rename(root, &moved).unwrap();
    symlink(&moved, root).unwrap();
    let error = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap_err();
    assert_eq!(error.code(), "session-tmpdir-root-untrusted");
    assert!(moved.join(dir_name("foreign-owner")).is_dir());
}

#[test]
fn sweep_keeps_future_stop_and_recent_orphan_until_retention() {
    let fixture = Fixture::new();
    fixture.persist_stopped("future");
    let dir = owned_dir(&fixture, "future");
    let mut owner = read_owner(&dir, "future").unwrap();
    owner.stopped_at_epoch = Some(now_epoch() + 3600);
    write_owner(&dir, &owner).unwrap();
    let orphan_dir = owned_dir(&fixture, "orphan");
    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::from_secs(60),
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 0);
    assert!(dir.is_dir());
    assert!(orphan_dir.is_dir());
    // Make only the synthetic directory old, rather than sleeping or changing
    // any host clock. An orphan must satisfy the same retention bound.
    fs::File::open(&orphan_dir)
        .unwrap()
        .set_times(fs::FileTimes::new().set_modified(UNIX_EPOCH + Duration::from_secs(1)))
        .unwrap();
    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::from_secs(60),
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 1);
    assert!(!orphan_dir.exists());
    assert!(dir.is_dir());
}

#[test]
fn sweep_identifies_a_directory_by_its_owner_file() {
    let fixture = Fixture::new();
    fixture.persist_stopped("stopped");
    let dir = owned_dir(&fixture, "stopped");
    let renamed = dir.with_file_name("another-name");
    fs::rename(&dir, &renamed).unwrap();
    let tmux = fixture.tmux(false);

    let report = sweep(&fixture.context(), &tmux, Duration::from_secs(60), None).unwrap();
    assert_eq!(report.retained.get("grace"), Some(&1));
    assert!(renamed.is_dir());

    let report = sweep(&fixture.context(), &tmux, Duration::ZERO, None).unwrap();
    assert_eq!(report.removed, 1);
    assert!(!renamed.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn mounted_directory_is_retained_until_unmounted() {
    const INNER: &str = "NILS_TEST_SHORT_MOUNT_INNER";
    if std::env::var_os(INNER).is_some() {
        let fixture = Fixture::new();
        let record = fixture.persist("mounted");
        let backing = prepare_launch(&fixture.state_dir(), &record)
            .unwrap()
            .unwrap();
        let source = fixture.dir.path().join("external");
        let mountpoint = backing.join("mount");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&mountpoint).unwrap();
        fs::write(source.join("keep"), "canary").unwrap();
        assert!(
            ProcessCommand::new("mount")
                .arg("--bind")
                .arg(&source)
                .arg(&mountpoint)
                .status()
                .unwrap()
                .success()
        );
        let report = sweep(
            &fixture.context(),
            &fixture.tmux(false),
            Duration::ZERO,
            None,
        )
        .unwrap();
        assert_eq!(report.removed, 0);
        assert_eq!(report.retained.get("untrusted"), Some(&1));
        assert!(backing.is_dir());
        assert!(source.join("keep").is_file());
        assert!(
            ProcessCommand::new("umount")
                .arg(&mountpoint)
                .status()
                .unwrap()
                .success()
        );
        let report = sweep(
            &fixture.context(),
            &fixture.tmux(false),
            Duration::ZERO,
            None,
        )
        .unwrap();
        assert_eq!(report.removed, 1);
        assert!(!backing.exists());
        return;
    }
    let available = ProcessCommand::new("sudo")
        .args([
            "-n",
            "unshare",
            "--mount",
            "--propagation",
            "private",
            "true",
        ])
        .status();
    if !available.is_ok_and(|status| status.success()) {
        eprintln!("skipped: private privileged mount namespace unavailable");
        return;
    }
    let script = "mount -t tmpfs -o mode=1777 tmpfs /tmp; exec env TMPDIR=/tmp NEXTEST_EXECUTION_MODE=\"$2\" NILS_TEST_SHORT_MOUNT_INNER=1 \"$1\" runtime_environment::session_tmp::tests::safety::mounted_directory_is_retained_until_unmounted --exact --nocapture";
    let output = ProcessCommand::new("sudo")
        .args([
            "-n",
            "unshare",
            "--mount",
            "--propagation",
            "private",
            "sh",
            "-eu",
            "-c",
            script,
            "fixture",
        ])
        .arg(std::env::current_exe().unwrap())
        .arg(std::env::var_os("NEXTEST_EXECUTION_MODE").expect("Nextest execution mode"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "isolated mount test failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn unknown_runtime_retains_the_directory() {
    let fixture = Fixture::new();
    let record = fixture.persist("unknown");
    let dir = prepare_launch(&fixture.state_dir(), &record)
        .unwrap()
        .unwrap();
    let tmux = fixture.dir.path().join("tmux-unknown");
    fs::write(&tmux, "#!/bin/sh\nexit 2\n").unwrap();
    fs::set_permissions(&tmux, fs::Permissions::from_mode(0o700)).unwrap();
    let report = sweep(&fixture.context(), &tmux, Duration::ZERO, None).unwrap();
    assert_eq!(report.removed, 0);
    assert_eq!(report.retained.get("unknown"), Some(&1));
    assert!(dir.is_dir());
}
