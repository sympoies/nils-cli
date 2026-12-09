//! A mounted native notice module is never reported as "not attached" (#4540).
//! The not-attached verdict belongs to the launch that did not mount a module;
//! every other readiness failure names its own reason.
use super::*;
use pretty_assertions::assert_eq;

/// Rewrites the mounted module as an older build of it: different module
/// bytes whose hash the incarnation's own bootstrap and readiness record.
fn mount_older_build_of_the_module(dir: &Path) {
    let older = b"// an earlier build of the notice module\n";
    let digest = hash(older);
    fs::write(dir.join("hooks/register.js"), older).unwrap();
    for name in ["bootstrap.json", "ready.json"] {
        let path = dir.join(name);
        let mut value: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        match name {
            "bootstrap.json" => value["module_sha256"] = json!(digest),
            _ => value["binding"]["module_sha256"] = json!(digest),
        }
        fs::write(path, value.to_string()).unwrap();
    }
}

#[test]
fn claude_notice_mounted_module_that_is_not_ready_is_not_reported_unattached() {
    let fixture = super::super::Fixture::new("claude");
    let (dir, _) = bind_modeled_peer(&fixture);
    mount_older_build_of_the_module(&dir);
    let value = fixture.refused(
        &send_notice(&fixture, "synthetic\n"),
        "notice-native-unavailable",
    );
    assert_eq!(
        value["error"]["details"],
        json!({"id":"guarded","guard":"transport","stage":"admission","atomic":false,
            "pasted":false,"submitted":false,"reason":"module-binding-mismatch",
            "native_module":{"attached":true,"reason":"module-binding-mismatch"}})
    );
    refusals::no_claim(&fixture);
}

#[test]
fn claude_notice_older_incarnation_attach_status_does_not_affect_the_current_one() {
    let fixture = super::super::Fixture::new("claude");
    let peer = Peer::start(&fixture, "accepted");
    let older = fixture
        .root()
        .join("state/sessions/guarded/claude-notice/runtime-older");
    fs::create_dir_all(&older).unwrap();
    fs::set_permissions(&older, fs::Permissions::from_mode(0o700)).unwrap();
    let path = older.join("attach.json");
    fs::write(
        &path,
        status("provider-version-unreadable", None).to_string(),
    )
    .unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o600)).unwrap();
    let output = send_notice(&fixture, "synthetic\n");
    assert_eq!(
        output.code,
        0,
        "{} {}",
        output.stdout_text(),
        output.stderr_text()
    );
    assert_eq!(
        output.stdout_json()["data"]["native"]["transport"],
        "claude_mod"
    );
    assert_eq!(peer.text.lock().unwrap().len(), 1);
}
