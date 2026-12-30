use super::*;
use pretty_assertions::assert_eq;
use std::os::unix::fs::symlink;
use std::os::unix::net::UnixListener;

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
    assert_eq!(report.removed, 1);
    assert_eq!(report.retained.get("busy"), Some(&1));
    assert_eq!(report.retained.get("unreadable"), Some(&1));
    assert!(!report.retained.contains_key("untrusted"));
    assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "canary");
    assert!(!fixture.tmp_dir("symlinked").exists());
    for id in ["busy", "unreadable"] {
        assert!(fixture.tmp_dir(id).is_dir());
    }
}

#[test]
fn sweep_reclaims_an_expired_directory_with_a_socket() {
    let (socket_dir, socket) = nils_test_support::short_socket_path("s");
    let fixture = Fixture::with_dir(tempfile::tempdir_in(socket_dir.path()).unwrap());
    let dir = owned_dir(&fixture, "socket");
    let nested = dir.join("nested");
    fs::create_dir(&nested).unwrap();
    let _listener = UnixListener::bind(&socket).unwrap();
    fs::rename(socket, nested.join("socket")).unwrap();

    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 1);
    assert!(!dir.exists());
}

#[test]
fn sweep_reclaims_an_expired_directory_with_a_dangling_link() {
    let fixture = Fixture::new();
    let dir = owned_dir(&fixture, "dangling");
    symlink("missing", dir.join("link")).unwrap();

    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap();
    assert_eq!(report.removed, 1);
    assert!(!dir.exists());
}

#[test]
fn relaunch_reclaims_expired_links_and_sockets() {
    let (socket_dir, socket) = nils_test_support::short_socket_path("s");
    let fixture = Fixture::with_dir(tempfile::tempdir_in(socket_dir.path()).unwrap());
    let record = fixture.persist_stopped("relaunch");
    let dir = owned_dir(&fixture, &record.id);
    let mut owner = read_owner(&dir, &record.id).unwrap();
    owner.stopped_at_epoch = Some(1);
    write_owner(&dir, &owner).unwrap();
    let outside = fixture.dir.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("keep"), "canary").unwrap();
    symlink(&outside, dir.join("link")).unwrap();
    let _listener = UnixListener::bind(&socket).unwrap();
    fs::rename(socket, dir.join("socket")).unwrap();

    // Block the opportunistic sweep so only launch reclamation can succeed.
    let _held = acquire_session_record_lock(&fixture.context(), &record.id).unwrap();
    let result = prepare_launch(&fixture.state_dir(), &record);
    assert!(result.is_ok());
    let replacement = result.unwrap().unwrap();
    assert!(replacement.join(OWNER_FILE).is_file());
    assert!(replacement.join("link").symlink_metadata().is_err());
    assert!(replacement.join("socket").symlink_metadata().is_err());
    assert_eq!(fs::read_to_string(outside.join("keep")).unwrap(), "canary");
}

#[test]
fn sweep_and_launch_refuse_a_symlink_in_place_of_the_session_directory() {
    let fixture = Fixture::new();
    let dir = owned_dir(&fixture, "linked");
    let outside = fixture.dir.path().join("outside");
    fs::rename(&dir, &outside).unwrap();
    symlink(&outside, &dir).unwrap();

    let report = sweep(
        &fixture.context(),
        &fixture.tmux(false),
        Duration::ZERO,
        None,
    )
    .unwrap();
    assert_eq!(report.retained.get("untrusted"), Some(&1));
    let error =
        prepare_launch(&fixture.state_dir(), &fixture.record("linked", json!({}))).unwrap_err();
    assert_eq!(error.code(), "session-tmpdir-unsafe");
    assert_eq!(fs::read_link(dir).unwrap(), outside);
    assert!(outside.join(OWNER_FILE).is_file());
}

#[test]
fn sweep_keeps_the_whole_tree_for_a_fifo() {
    let fixture = Fixture::new();
    let dir = owned_dir(&fixture, "fifo");
    symlink("missing", dir.join("link")).unwrap();
    assert!(
        ProcessCommand::new("mkfifo")
            .arg(dir.join("pipe"))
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
    assert_eq!(report.retained.get("untrusted"), Some(&1));
    assert!(dir.join(OWNER_FILE).is_file());
    assert!(dir.join("link").is_symlink());
    assert!(dir.join("pipe").exists());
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
