//! The ordinary session proof alone cannot establish current designation.
use super::{broker::test_support, capability_path, digest_bytes, lock_registry};
use crate::{CliContext, SessionRecord};
use nils_common::fs::{SECRET_FILE_MODE, write_atomic};
use pretty_assertions::assert_eq;
use serde_json::{Value, json};
use std::fs;
use std::os::unix::{fs::PermissionsExt, process::CommandExt};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

const ID: &str = "caller";
const CREATED: &str = "2030-01-01T00:00:00.123456789Z";
const TOKEN: &str = "synthetic-current-session-capability";
const NEW_TOKEN: &str = "synthetic-replacement-session-capability";

struct Fixture {
    _dir: tempfile::TempDir,
    context: CliContext,
    process: Child,
    path: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        drop(self.process.stdin.take());
        self.process.wait().unwrap();
    }
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let context = CliContext {
            state_dir: dir.path().to_owned(),
            host: Some("local".into()),
        };
        let path = dir.path().join("system/current-coordinator.json");
        fs::create_dir(path.parent().unwrap()).unwrap();
        let process = Command::new("cat")
            .stdin(Stdio::piped())
            .process_group(0)
            .spawn()
            .unwrap();
        let fixture = Self {
            _dir: dir,
            context,
            process,
            path,
        };
        fixture.launch("first", 1, TOKEN);
        fixture
    }

    fn launch(&self, launch: &str, generation: u64, token: &str) {
        let mut identity = test_support::process_group_identity(self.process.id() as _);
        identity["launch_id"] = json!(launch);
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version":crate::SESSION_DOCUMENT_VERSION,
            "id":ID, "agent":"codex", "mode":"interactive",
            "cwd":self.context.state_dir,"tmux_session":"fixture",
            "created_at":CREATED,"updated_at":CREATED,
            "runtime":{"kind":"tmux","tmux_session":"fixture","generation":generation,
                "started_at":CREATED,"launch_id":launch},
            "delete_tmux_identity":identity,
        }))
        .unwrap();
        crate::write_session_record(&self.context, &record).unwrap();
        let live = crate::coordination_runtime_evidence(&self.context, &record).unwrap();
        assert_eq!(live.status, crate::CoordinationRuntimeStatus::Running);
        test_support::seed_live_broker(&self.context, ID, launch, live.identity);
        let path = capability_path(&self.context, ID, launch);
        write_atomic(&path, token.as_bytes(), SECRET_FILE_MODE).unwrap();
        let mut locked = lock_registry(&self.context).unwrap();
        let broker = locked.registry.brokers.get_mut(ID).unwrap();
        broker.generation = generation;
        broker.runtime_identity_digest = live.identity_digest;
        broker.capability_digest = digest_bytes(token.as_bytes());
        locked.save().unwrap();
    }

    fn document(&self) -> Value {
        json!({
            "schema_version":"agent-session.current-coordinator.v1",
            "coordinator":{"machine":"local","session_id":ID,
                "session_created_at":CREATED,"session_incarnation":"first"}
        })
    }

    fn replace(&self, bytes: &[u8]) {
        write_atomic(&self.path, bytes, 0o644).unwrap();
    }

    fn check(&self, token: &str) -> Result<(), String> {
        super::handover::standalone(&self.context, "local", ID, token)
            .map(|_| ())
            .map_err(|error| error.code().to_owned())
    }
}

#[test]
fn handover_needs_current_designation_on_every_check() {
    let f = Fixture::new();
    let missing = Err("coordinator-record-missing".into());
    assert_eq!(f.check(TOKEN), missing);
    let doc = f.document();
    f.replace(doc.to_string().as_bytes());
    assert_eq!(f.check(TOKEN), Ok(()));
    for (field, changed) in [
        ("machine", "remote"),
        ("session_id", "former"),
        ("session_created_at", "2030-01-01T00:00:00.123456788Z"),
        ("session_incarnation", "other"),
    ] {
        let mut other = doc.clone();
        other["coordinator"][field] = json!(changed);
        f.replace(other.to_string().as_bytes());
        assert_eq!(f.check(TOKEN), Err("coordinator-not-current".into()));
    }
    f.replace(doc.to_string().as_bytes());
    assert_eq!(f.check(TOKEN), Ok(()));
    fs::remove_file(&f.path).unwrap();
    assert_eq!(f.check(TOKEN), missing);
}

#[test]
fn handover_rechecks_capability_and_incarnation_after_resume() {
    let f = Fixture::new();
    let mut doc = f.document();
    f.replace(doc.to_string().as_bytes());
    assert_eq!(f.check(TOKEN), Ok(()));
    f.launch("second", 2, NEW_TOKEN);
    assert_eq!(f.check(TOKEN), Err("coordination-unauthorized".into()));
    assert_eq!(f.check(NEW_TOKEN), Err("coordinator-not-current".into()));
    doc["coordinator"]["session_incarnation"] = json!("second");
    f.replace(doc.to_string().as_bytes());
    assert_eq!(f.check(NEW_TOKEN), Ok(()));
}

#[test]
fn handover_bounds_and_validates_the_designation() {
    let f = Fixture::new();
    let doc = f.document();
    let mut bytes = doc.to_string().into_bytes();
    bytes.resize(4096, b' ');
    f.replace(&bytes);
    assert_eq!(f.check(TOKEN), Ok(()));
    bytes.push(b' ');
    f.replace(&bytes);
    let invalid = Err("coordinator-record-invalid".into());
    assert_eq!(f.check(TOKEN), invalid);
    for path in [
        "/schema_version",
        "/coordinator/session_created_at",
        "/coordinator/session_id",
        "/coordinator/machine",
        "/coordinator/session_incarnation",
    ] {
        let mut malformed = doc.clone();
        *malformed.pointer_mut(path).unwrap() = json!("");
        f.replace(malformed.to_string().as_bytes());
        assert_eq!(f.check(TOKEN), invalid);
    }
    for bad in [
        doc.to_string().replacen('{', "{\"extra\":null,", 1),
        doc.to_string()
            .replace("\"machine\":", "\"machine\":\"local\",\"machine\":"),
        doc.to_string()
            .replace("\"machine\":", "\"role\":\"coordinator\",\"machine\":"),
        doc.to_string().replace(CREATED, "yesterday"),
        doc.to_string()
            .replace(CREATED, "2030-01-01T00:00:00Z[UTC]"),
        doc.to_string().replace(CREATED, "20300101T000000Z"),
        format!("{doc}{{}}"),
    ] {
        f.replace(bad.as_bytes());
        assert_eq!(f.check(TOKEN), invalid);
    }
}

#[test]
fn handover_rejects_unsafe_files_and_ancestors() {
    let f = Fixture::new();
    f.replace(f.document().to_string().as_bytes());
    let dir = f.path.parent().unwrap();
    let invalid = Err("coordinator-record-invalid".into());
    for path in [f.path.as_path(), dir] {
        let permissions = fs::metadata(path).unwrap().permissions();
        for mode in [0o777, 0o775, 0o757, 0] {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
            assert_eq!(f.check(TOKEN), invalid);
        }
        fs::set_permissions(path, permissions).unwrap();
        let moved = path.with_extension("moved");
        fs::rename(path, &moved).unwrap();
        std::os::unix::fs::symlink(&moved, path).unwrap();
        assert_eq!(f.check(TOKEN), invalid);
        fs::remove_file(path).unwrap();
        fs::rename(moved, path).unwrap();
    }
    fs::remove_file(&f.path).unwrap();
    fs::create_dir(&f.path).unwrap();
    assert_eq!(f.check(TOKEN), invalid);
}

#[test]
fn handover_requires_matching_live_broker_evidence() {
    let mut f = Fixture::new();
    f.replace(f.document().to_string().as_bytes());
    let denied = Err("coordination-unauthorized".into());
    assert_eq!(f.check("synthetic-unrelated-machine-bearer"), denied);
    for change in [
        "generation",
        "session",
        "launch",
        "identity",
        "digest",
        "state",
    ] {
        f.launch("first", 1, TOKEN);
        let mut locked = lock_registry(&f.context).unwrap();
        let broker = locked.registry.brokers.get_mut(ID).unwrap();
        match change {
            "generation" => broker.generation += 1,
            "session" => broker.session_id = "another".into(),
            "launch" => broker.incarnation = "former".into(),
            "identity" => broker.runtime_identity = None,
            "digest" => broker.runtime_identity_digest.clear(),
            "state" => broker.state = "recovering".into(),
            _ => unreachable!(),
        }
        locked.save().unwrap();
        drop(locked);
        assert_eq!(f.check(TOKEN), denied, "{change}");
    }
    f.launch("first", 1, TOKEN);
    let heartbeat = super::heartbeat_path(&f.context.state_dir, ID);
    write_atomic(&heartbeat, b"first:1\n", SECRET_FILE_MODE).unwrap();
    assert_eq!(f.check(TOKEN), denied);
    f.launch("first", 1, TOKEN);
    drop(f.process.stdin.take());
    f.process.wait().unwrap();
    assert_eq!(f.check(TOKEN), denied);
}

#[test]
fn handover_role_and_attestation_cannot_replace_proof() {
    let f = Fixture::new();
    for attested in [false, true] {
        let mut record = crate::load_session_record(&f.context, ID).unwrap();
        record.role = (!attested).then(|| "coordinator".into());
        if attested {
            record.extra.insert(
                "forge_context".into(),
                json!({
                    "initiator":"console-relay","role":"coordinator","attested_role":"coordinator"
                }),
            );
        }
        crate::write_session_record(&f.context, &record).unwrap();
        assert_eq!(f.check(TOKEN), Err("coordinator-record-missing".into()));
        f.replace(f.document().to_string().as_bytes());
        assert_eq!(f.check(""), Err("coordination-unauthorized".into()));
        fs::remove_file(&f.path).unwrap();
    }
}

#[test]
fn handover_rejects_worker_delegations_even_with_designation() {
    let f = Fixture::new();
    f.replace(f.document().to_string().as_bytes());
    let root = &f.context.state_dir;
    let capability = capability_path(&f.context, ID, "first");
    assert_eq!(
        crate::run_with_args([
            "agent-session",
            "--state-dir",
            root.to_str().unwrap(),
            "delegation",
            "mint",
            "--session",
            ID,
            "--capability-file",
            capability.to_str().unwrap(),
            "--operation",
            "start-via-console",
        ]),
        0
    );
    let credential = fs::read_dir(root.join("coordination"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "credential"))
        .unwrap();
    let worker = fs::read_to_string(credential).unwrap();
    assert!(super::delegation::is_delegation(&worker));
    assert_eq!(f.check(&worker), Err("coordination-unauthorized".into()));
    // Even conflicting evidence cannot turn a worker token into an ordinary one.
    f.launch("first", 1, &worker);
    assert_eq!(f.check(&worker), Err("coordination-unauthorized".into()));
}

#[test]
fn handover_valid_designation_grants_no_native_effect() {
    use nils_test_support::{EnvGuard, GlobalStateLock};
    let lock = GlobalStateLock::new();
    let f = Fixture::new();
    let root = &f.context.state_dir;
    let capability = capability_path(&f.context, ID, "first");
    let _caller = EnvGuard::set(&lock, "AGENT_SESSION_ID", ID);
    let _token = EnvGuard::set(
        &lock,
        "AGENT_SESSION_CAPABILITY_FILE",
        capability.to_str().unwrap(),
    );
    let mut child = crate::load_session_record(&f.context, ID).unwrap();
    child.id = "child".into();
    crate::write_session_record(&f.context, &child).unwrap();
    f.replace(f.document().to_string().as_bytes());
    let registry = root.join("coordination/registry.json");
    let record = root.join("sessions/child/session.json");
    let before = (fs::read(&registry).unwrap(), fs::read(&record).unwrap());
    for args in [
        vec![
            "message",
            "transfer",
            "--from",
            "child",
            "--from-incarnation",
            "first",
            "--to",
            ID,
            "--to-incarnation",
            "first",
            "--apply",
        ],
        vec![
            "lineage",
            "set-parent",
            "child",
            "--parent",
            ID,
            "--if-revision",
            "0",
        ],
    ] {
        assert_eq!(f.check(TOKEN), Ok(()));
        let mut argv = vec!["agent-session", "--state-dir", root.to_str().unwrap()];
        argv.extend(args);
        assert_eq!(crate::run_with_args(argv), 65);
        assert_eq!(
            (fs::read(&registry).unwrap(), fs::read(&record).unwrap()),
            before
        );
    }
}

#[test]
fn handover_origin_cannot_disclose_the_local_designation() {
    let f = Fixture::new();
    f.replace(b"unreadable designation");
    let denied = super::handover::standalone(&f.context, "local", ID, NEW_TOKEN).unwrap_err();
    assert_eq!(denied.code(), "coordination-unauthorized");
    assert!(denied.details().is_none());
    let authority = crate::lock_exact_session_authority(&f.context, ID)
        .unwrap()
        .unwrap();
    let locked = super::lock_registry_observational(&f.context).unwrap();
    assert!(super::handover::origin(&f.context, "local", &authority, &locked, TOKEN).is_ok());
    drop(locked);
    drop(authority);
    assert_eq!(f.check(TOKEN), Err("coordinator-record-invalid".into()));
}

#[test]
fn handover_registry_contention_is_temporary() {
    let f = Fixture::new();
    f.replace(f.document().to_string().as_bytes());
    let _held = lock_registry(&f.context).unwrap();
    assert_eq!(f.check(TOKEN), Err("coordination-lock-timeout".into()));
}
