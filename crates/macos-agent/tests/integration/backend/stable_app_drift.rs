use pretty_assertions::assert_eq;

use super::*;

/// Install `old`, then upgrade to `new`, so the backend root carries a current
/// receipt for `new` and a previous receipt for `old`.
fn installed_old_then_new(
    harness: &common::MacosAgentHarness,
    cwd: &Path,
    root: &Path,
) -> (Candidate, Candidate) {
    let old = candidate(cwd, "v4.8.0", '8');
    let new = candidate(cwd, "v4.9.6", '9');
    authorize_rollback(&new, &old);
    let old_install = run_backend(harness, cwd, root, &old, &["backend", "install"]);
    assert_eq!(old_install.code, 0, "{}", old_install.stderr_text());
    let new_install = run_backend(harness, cwd, root, &new, &["backend", "install"]);
    assert_eq!(new_install.code, 0, "{}", new_install.stderr_text());
    (old, new)
}

fn doctor_strict_error(
    harness: &common::MacosAgentHarness,
    cwd: &Path,
    root: &Path,
    candidate: &Candidate,
) -> String {
    let doctor = run_backend(
        harness,
        cwd,
        root,
        candidate,
        &["--error-format", "json", "doctor", "--strict"],
    );
    assert_eq!(doctor.code, 69, "{}", doctor.stderr_text());
    let error = &doctor.stderr_json()["error"];
    assert_eq!(error["class"], "backend");
    error["message"]
        .as_str()
        .expect("drift message")
        .to_string()
}

fn assert_doctor_strict_ready(
    harness: &common::MacosAgentHarness,
    cwd: &Path,
    root: &Path,
    candidate: &Candidate,
) {
    let doctor = run_backend(
        harness,
        cwd,
        root,
        candidate,
        &["--format", "json", "doctor", "--strict"],
    );
    assert_eq!(doctor.code, 0, "{}", doctor.stderr_text());
    assert_eq!(doctor.stdout_json()["result"]["ready"], true);
}

#[test]
fn doctor_names_the_previous_receipt_drift_case_and_its_repair() {
    let harness = common::MacosAgentHarness::new();
    let cwd = TempDir::new().expect("cwd");
    let root = cwd.path().join("backend");
    let (_old, new) = installed_old_then_new(&harness, cwd.path(), &root);

    // An upgrade interrupted after its receipt committed leaves the previous
    // release's app in the stable path.
    let stable_app = root.join("stable/Peekaboo.app");
    fs::remove_dir_all(&stable_app).expect("remove stable app");
    copy_fixture_app(&root.join("versions/v4.8.0/app/Peekaboo.app"), &stable_app);

    let message = doctor_strict_error(&harness, cwd.path(), &root, &new);
    assert!(message.contains("previous backend receipt"), "{message}");
    assert!(message.contains("backend rollback"), "{message}");
    assert!(message.contains("backend install"), "{message}");
    assert!(!message.contains("neither"), "{message}");

    let rollback = run_backend(&harness, cwd.path(), &root, &new, &["backend", "rollback"]);
    assert_eq!(rollback.code, 0, "{}", rollback.stderr_text());
    let reinstall = run_backend(&harness, cwd.path(), &root, &new, &["backend", "install"]);
    assert_eq!(reinstall.code, 0, "{}", reinstall.stderr_text());
    assert_doctor_strict_ready(&harness, cwd.path(), &root, &new);
}

#[test]
fn doctor_names_the_neither_receipt_drift_case_and_its_repair() {
    let harness = common::MacosAgentHarness::new();
    let cwd = TempDir::new().expect("cwd");
    let root = cwd.path().join("backend");
    let (_old, new) = installed_old_then_new(&harness, cwd.path(), &root);

    // Something outside the backend replaced the stable app executable.
    let drifted = root.join("stable/Peekaboo.app/Contents/MacOS/Peekaboo");
    fs::write(&drifted, "#!/bin/sh\n# foreign build\n").expect("drift executable");

    let message = doctor_strict_error(&harness, cwd.path(), &root, &new);
    assert!(message.contains("neither"), "{message}");
    assert!(message.contains("move the stable app aside"), "{message}");
    assert!(message.contains("backend install"), "{message}");
    assert!(!message.contains("backend rollback"), "{message}");

    // The named repair moves the drifted app aside without deleting it, then
    // reinstalls the locked release.
    fs::rename(
        root.join("stable/Peekaboo.app"),
        root.join("stable/Peekaboo.app.drifted"),
    )
    .expect("move drifted app aside");
    let reinstall = run_backend(&harness, cwd.path(), &root, &new, &["backend", "install"]);
    assert_eq!(reinstall.code, 0, "{}", reinstall.stderr_text());
    assert!(
        root.join("stable/Peekaboo.app.drifted/Contents/MacOS/Peekaboo")
            .is_file(),
        "the moved-aside app must be retained"
    );
    assert_doctor_strict_ready(&harness, cwd.path(), &root, &new);
}
