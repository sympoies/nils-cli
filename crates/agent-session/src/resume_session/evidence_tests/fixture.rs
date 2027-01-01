//! A stopped session and a tmux fake that runs on Linux and macOS.
//! Marker files in the fixture root select one exit of a resume.
use super::*;
use crate::coordination::broker::test_support;
use crate::coordination::resume_link::{self, Position};
use crate::resume_session::evidence::{Boundary, starting};
use pretty_assertions::assert_eq;

pub(super) const ID: &str = "resume-evidence";
pub(super) const OLD: &str = "stopped-incarnation";
const CREATED_AT: &str = "2026-01-01T00:00:00.123456789Z";
const CONVERSATION: &str = "provider-conversation";

/// tmux exits with this text before the launch can create a runtime.
pub(super) const FAIL_LAUNCH: &str = "fail-launch";
/// The launch reports no usable identity and leaves no pane behind.
pub(super) const GARBLED_LAUNCH: &str = "garbled-launch";
/// The prior broker's heartbeat is fresh again when provisioning looks.
pub(super) const PRIOR_HEARTBEAT: &str = "prior-heartbeat";
/// Releasing the broker gate fails, after the registry commit.
pub(super) const BLOCK_BROKER_GATE: &str = "block-broker-gate";
/// Releasing the runtime fails, after broker activation.
pub(super) const BLOCK_LAUNCH_GATE: &str = "block-launch-gate";
/// The pane survives every kill.
pub(super) const HOLD_KILL: &str = "hold-kill";

pub(super) struct Fixture {
    _tmp: tempfile::TempDir,
    pub(super) root: PathBuf,
    pub(super) context: CliContext,
    pub(super) tmux: PathBuf,
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.root.join(HOLD_KILL));
        for group in fs::read_to_string(self.root.join("panes"))
            .unwrap_or_default()
            .lines()
            .filter_map(|pid| pid.parse::<libc::pid_t>().ok())
            .filter(|group| *group > 1)
        {
            // SAFETY: every fake pane leads its own process group.
            unsafe {
                libc::kill(-group, libc::SIGKILL);
            }
        }
    }
}

impl Fixture {
    /// A session whose first runtime exited and revoked its own broker.
    pub(super) fn new() -> Self {
        let tmp = tempfile::TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        let fixture = Self {
            tmux: fake_tmux(&root),
            context: CliContext {
                state_dir: root.join("state"),
                host: None,
            },
            root,
            _tmp: tmp,
        };
        fixture.seed();
        fixture
    }

    fn seed(&self) {
        let cwd = self.root.join("repo");
        fs::create_dir_all(&cwd).unwrap();
        let agent_bin = executable(
            &self.root.join("claude"),
            "#!/bin/sh\n[ \"$1\" = --version ] && printf '9.9.9 (Fixture)\\n'\n",
        );
        let mut identity =
            test_support::process_group_identity(test_support::verified_absent_process_group());
        identity["launch_id"] = json!(OLD);
        if let Some(boot) = crate::capture_macos_boot_id() {
            identity["macos_boot_id"] = json!(boot);
        }
        let record: SessionRecord = serde_json::from_value(json!({
            "schema_version": crate::SESSION_DOCUMENT_VERSION,
            "id": ID,
            "agent": "claude",
            "agent_bin": agent_bin,
            "mode": "interactive",
            "title": "private title",
            "cwd": cwd,
            "tmux_session": format!("as-{ID}"),
            "prompt_file": null,
            "log_file": null,
            "created_at": CREATED_AT,
            "updated_at": CREATED_AT,
            "provider_resume": {
                "provider": "claude",
                "session_id": CONVERSATION,
                "captured_at": CREATED_AT,
                "capture_method": "fixture",
                "resume_args": ["--resume", CONVERSATION]
            },
            "runtime": {
                "kind": "tmux",
                "tmux_session": format!("as-{ID}"),
                "generation": 1,
                "started_at": CREATED_AT,
                "launch_id": OLD
            },
            "delete_tmux_identity": identity.clone(),
            "agent_args": []
        }))
        .unwrap();
        crate::write_session_record(&self.context, &record).unwrap();
        test_support::seed_live_broker(&self.context, ID, OLD, identity);
        crate::coordination::revoke(&self.context, &record).unwrap();
    }

    pub(super) fn mark(&self, marker: &str, text: &str) {
        fs::write(self.root.join(marker), text).unwrap();
    }

    /// Repair every injected fault, as an operator would before a retry.
    pub(super) fn repair(&self) {
        for marker in [
            FAIL_LAUNCH,
            GARBLED_LAUNCH,
            PRIOR_HEARTBEAT,
            BLOCK_BROKER_GATE,
            BLOCK_LAUNCH_GATE,
            HOLD_KILL,
        ] {
            let _ = fs::remove_file(self.root.join(marker));
        }
        let record = self.record();
        for gate in [
            crate::broker_gate_path(&self.context.state_dir, &record),
            crate::launch_gate_path(&self.context.state_dir, &record),
        ] {
            let _ = fs::remove_dir(gate);
        }
    }

    pub(super) fn resume(&self) -> Result<(), CliError> {
        let observed = self.record();
        let (lock, record) =
            crate::session_record::lock_for_relaunch(&self.context, &observed, None)?;
        let outcome = resume_session_locked(&self.context, record, &self.tmux)?;
        restart::release_bootstrap(outcome.bootstrap, lock);
        Ok(())
    }

    /// Fail the write that restores the prior record after native cleanup.
    /// The launch record, the launched identity and the termination steps are
    /// saved first, so count them in a rehearsal of the same exit.
    pub(super) fn fail_restoration(&self) {
        let rehearsal = Self::new();
        rehearsal.mark(PRIOR_HEARTBEAT, OLD);
        crate::reset_session_record_write_counts();
        rehearsal.resume().unwrap_err();
        assert_eq!(rehearsal.record_position(), (OLD.to_string(), 1));
        let writes = crate::session_record_write_counts().1;
        crate::fail_session_record_write_on_nth_call(writes);
    }

    /// Model a prior heartbeat that aged out.
    pub(super) fn expire_heartbeat(&self) {
        let _ = fs::remove_file(crate::coordination::heartbeat_path(
            &self.context.state_dir,
            ID,
        ));
    }

    /// Fail the restoration after a launch that created nothing. Settlement
    /// has not written yet, so the restoration is the second write.
    pub(super) fn fail_launch_restoration(&self) {
        crate::fail_session_record_write_on_nth_call(2);
    }

    /// Resume until the armed boundary unwinds it.
    pub(super) fn crash(&self, boundary: Boundary) {
        let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.resume()))
            .expect_err("the resume must reach the armed boundary");
        assert_eq!(unwound.downcast_ref::<Boundary>(), Some(&boundary));
    }

    /// Stop whatever an interrupted resume left running. Its launch wrapper
    /// revokes the broker on exit when that broker was committed.
    pub(super) fn end_runtime(&self) {
        if self.root.join("pane").exists() {
            self.exit();
        }
    }

    /// Clear the marker an interrupted termination left, as its recovery does.
    pub(super) fn finish_termination(&self) {
        let mut record = self.record();
        record.extra.remove(DELETE_TMUX_TERMINATION_STATE_KEY);
        write_session_record(&self.context, &record).unwrap();
    }

    fn edit_registry(&self, edit: impl FnOnce(&mut Value)) {
        let mut locked = crate::coordination::lock_registry(&self.context).unwrap();
        let mut registry = serde_json::to_value(&locked.registry).unwrap();
        edit(&mut registry);
        locked.registry = serde_json::from_value(registry).unwrap();
        locked.save().unwrap();
    }

    pub(super) fn edit_broker(&self, edit: impl FnOnce(&mut Value)) {
        self.edit_registry(|registry| edit(&mut registry["brokers"][ID]));
    }

    /// A broker from a release that saved no process identity.
    pub(super) fn forget_broker_identity(&self, launch: &str) {
        self.edit_broker(|broker| {
            assert_eq!(broker["incarnation"], launch);
            broker.as_object_mut().unwrap().remove("runtime_identity");
        });
        self.expire_heartbeat();
    }

    /// Revoke the committed broker, whichever launch the record names.
    #[cfg(target_os = "macos")]
    pub(super) fn revoke_broker(&self) {
        let mut record = self.record();
        let (launch, generation) = self.broker_position();
        let runtime = record.runtime.as_mut().unwrap();
        runtime.launch_id = launch;
        runtime.generation = generation;
        crate::coordination::revoke(&self.context, &record).unwrap();
    }

    /// What recovery by the running owner commits: the broker and its unread
    /// mail move to the record's launch in one registry save.
    pub(super) fn owner_recovery(&self) {
        let record = self.record();
        let current = crate::coordination::incarnation(&record).unwrap();
        let mut locked = crate::coordination::lock_registry(&self.context).unwrap();
        resume_link::move_for_test(&self.context, &mut locked.registry, &record, &current);
        locked.save().unwrap();
    }

    pub(super) fn unread(&self, id: &str, incarnation: &str) {
        let now = crate::coordination::now_epoch();
        self.edit_registry(|registry| {
            registry["messages"].as_array_mut().unwrap().push(json!({
                "schema_version": "agent-session.message.v1",
                "message_id": id,
                "sender_session_id": "sender",
                "sender_incarnation": "sender-incarnation",
                "recipient_session_id": ID,
                "recipient_incarnation": incarnation,
                "state": "unread",
                "revision": 1,
                "reply_to": null,
                "reply_depth": 0,
                "created_at": crate::coordination::timestamp(now),
                "created_at_epoch": now,
                "created_at_epoch_millis": now * 1000,
                "expires_at": crate::coordination::timestamp(now + 86_400),
                "expires_at_epoch": now + 86_400,
                "category": "handoff",
                "body_bytes": 12,
                "body": "private body"
            }));
        });
    }

    pub(super) fn message(&self, id: &str) -> Value {
        let registry = self.registry();
        let rows: Vec<_> = registry["messages"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["message_id"] == id)
            .collect();
        assert_eq!(rows.len(), 1, "{id}");
        rows[0].clone()
    }

    /// Mail is one unread copy that follows the broker, and the newest carry
    /// in the evidence names exactly that copy.
    pub(super) fn assert_one_readable_copy(&self, id: Option<&str>, case: &str) {
        let Some(id) = id else {
            return;
        };
        let message = self.message(id);
        assert_eq!(message["state"], "unread", "{case}");
        assert_eq!(
            message["recipient_incarnation"],
            self.broker_position().0.as_str(),
            "{case}"
        );
        let link = &self.registry()["brokers"][ID]["resume_evidence"];
        if link.is_object() {
            assert_eq!(
                link["carried"],
                json!([{"message_id": id, "revision": message["revision"]}]),
                "{case}"
            );
        }
    }

    /// Replay every settled step from the first attempt: each starts from the
    /// positions the one before it left.
    pub(super) fn assert_chain(&self, case: &str) {
        let at = |value: &Value| {
            (
                value["session_incarnation"].as_str().unwrap().to_string(),
                value["runtime_generation"].as_u64().unwrap(),
            )
        };
        let attempts = self.attempts();
        let mut record = at(&attempts[0]["from_record"]);
        let mut broker = at(&attempts[0]["from_broker"]);
        for attempt in &attempts {
            assert_eq!(at(&attempt["from_record"]), record, "{case}");
            assert_eq!(at(&attempt["from_broker"]), broker, "{case}");
            let to = at(&attempt["to"]);
            assert_eq!(to.1, record.1 + 1, "{case}");
            match attempt["settlement"]["outcome"].as_str().unwrap() {
                "no-step" => {}
                "failed-record-only" => record = to,
                "failed-restored" => broker = to,
                "failed-kept" | "resumed" => {
                    record = to.clone();
                    broker = to;
                }
                other => panic!("{case}: {other}"),
            }
        }
        assert_eq!(self.record_position(), record, "{case}");
        assert_eq!(self.broker_position(), broker, "{case}");
    }

    pub(super) fn check(&self) -> Result<starting::Endpoint, starting::NotProved> {
        let record = self.record();
        let machine = crate::board::machine_identity(None, &self.context);
        self.check_as(&machine, ID, &record.created_at, &self.record_position().0)
    }

    pub(super) fn check_as(
        &self,
        machine: &str,
        session_id: &str,
        session_created_at: &str,
        session_incarnation: &str,
    ) -> Result<starting::Endpoint, starting::NotProved> {
        let authority = crate::lock_exact_session_authority(&self.context, ID)
            .unwrap()
            .unwrap();
        let before = (self.evidence(), self.registry());
        let result = starting::check(
            &self.context,
            &authority,
            &starting::Expected {
                machine,
                session_id,
                session_created_at,
                session_incarnation,
            },
        );
        assert_eq!((self.evidence(), self.registry()), before, "read only");
        result
    }

    pub(super) fn assert_unproved(&self) {
        assert!(self.check().is_err());
    }

    /// End the running pane as its provider would: the process leaves, then
    /// the launch wrapper revokes its broker.
    pub(super) fn exit(&self) {
        let group: libc::pid_t = fs::read_to_string(self.root.join("pane"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: the fake pane leads its own process group.
        unsafe {
            libc::kill(-group, libc::SIGKILL);
        }
        while crate::process_group_status(group) != crate::ProcessGroupStatus::Stopped {
            thread::yield_now();
        }
        crate::coordination::revoke(&self.context, &self.record()).unwrap();
    }

    pub(super) fn record(&self) -> SessionRecord {
        load_session_record(&self.context, ID).unwrap()
    }

    /// (launch ID, generation) of the session record.
    pub(super) fn record_position(&self) -> (String, u64) {
        let runtime = self.record().runtime.unwrap();
        (runtime.launch_id, runtime.generation)
    }

    /// The committed registry, never the derived heartbeat index.
    pub(super) fn registry(&self) -> Value {
        serde_json::from_slice(
            &fs::read(self.context.state_dir.join("coordination/registry.json")).unwrap(),
        )
        .unwrap()
    }

    /// (launch ID, generation) of the committed broker.
    pub(super) fn broker_position(&self) -> (String, u64) {
        let broker = &self.registry()["brokers"][ID];
        (
            broker["incarnation"].as_str().unwrap().to_string(),
            broker["generation"].as_u64().unwrap(),
        )
    }

    pub(super) fn evidence_path(&self) -> PathBuf {
        session_dir(&self.context, ID).join("resume-evidence.json")
    }

    /// The saved evidence, or null when nothing was saved.
    pub(super) fn evidence(&self) -> Value {
        fs::read(self.evidence_path())
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or(Value::Null)
    }

    pub(super) fn edit_evidence(&self, edit: impl FnOnce(&mut Value)) {
        let mut evidence = self.evidence();
        edit(&mut evidence);
        crate::write_private_file(
            &self.evidence_path(),
            &serde_json::to_vec(&evidence).unwrap(),
        )
        .unwrap();
    }

    pub(super) fn attempts(&self) -> Vec<Value> {
        self.evidence()["attempts"]
            .as_array()
            .cloned()
            .unwrap_or_default()
    }

    /// The newest attempt in the saved evidence.
    pub(super) fn attempt(&self) -> Value {
        self.attempts().pop().unwrap_or(Value::Null)
    }
}

pub(super) fn position((launch, generation): &(String, u64)) -> Position {
    Position {
        session_incarnation: launch.clone(),
        runtime_generation: *generation,
    }
}

fn executable(path: &Path, body: &str) -> PathBuf {
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_path_buf()
}

fn fake_tmux(root: &Path) -> PathBuf {
    let script = r#"#!/bin/sh
root=@ROOT@
printf '%s\n' "$1" >> "$root/tmux.log"
alive() { [ -s "$root/pane" ] && kill -0 "$(cat "$root/pane")" 2>/dev/null; }
if [ "$1" != new-session ] && ! alive; then
  printf '%s\n' "can't find session: fixture" >&2
  exit 1
fi
case "$1" in
  new-session)
    if [ -f "$root/fail-launch" ]; then cat "$root/fail-launch" >&2; exit 1; fi
    if [ -f "$root/garbled-launch" ]; then printf 'garbled\n'; exit 0; fi
    heartbeat=''; slot=0
    for arg in "$@"; do
      case "$arg" in AGENT_SESSION_PRIVATE_PROVIDER_ENV=*) rm -f "${arg#*=}" ;; esac
      if [ "$slot" = 2 ]; then incarnation="$arg"; slot=3
      elif [ "$slot" = 1 ]; then slot=2
      elif [ "$slot" = 0 ]; then case "$arg" in */coordination/heartbeat) heartbeat="$arg"; slot=1 ;; esac
      fi
    done
    directory=$(dirname "$heartbeat")
    [ -f "$root/block-broker-gate" ] && mkdir "$directory/@BROKER_GATE@"
    [ -f "$root/block-launch-gate" ] && mkdir "$directory/@LAUNCH_GATE@"
    if [ -f "$root/prior-heartbeat" ]; then
      printf '%s:%s\n' "$(cat "$root/prior-heartbeat")" "$(date +%s)" > "$heartbeat"
      chmod 600 "$heartbeat"
    fi
    rm -f "$root/pane"
    python3 -c '
import os, sys, time
os.setsid()
root = sys.argv[1]
with open(root + "/panes", "a") as handle:
    handle.write(str(os.getpid()) + "\n")
with open(root + "/pane.tmp", "w") as handle:
    handle.write(str(os.getpid()) + "\n")
os.replace(root + "/pane.tmp", root + "/pane")
# Like the held launcher: the heartbeat starts at the broker gate and ends
# with the pane.
gate, heartbeat, incarnation = sys.argv[2:]
while os.path.isdir(root):
    if gate and os.path.isfile(gate):
        gate = ""
        descriptor = os.open(heartbeat, os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
        os.write(descriptor, ("%s:%d\n" % (incarnation, time.time())).encode())
        os.close(descriptor)
    time.sleep(0.01)
' "$root" "$directory/@BROKER_GATE@" "$heartbeat" "$incarnation" >/dev/null 2>&1 </dev/null &
    while [ ! -s "$root/pane" ]; do sleep 0.01; done
    printf '%s\t%s\t%s\n' '$77' '%77' "$(cat "$root/pane")"
    ;;
  display-message)
    dead=''; case "$5" in *pane_dead*) dead=' 0' ;; esac
    printf '%s\t%s\t%s%s\n' '$77' '%77' "$(cat "$root/pane")" "$dead" ;;
  show-environment) exit 1 ;;
  if-shell|kill-session)
    [ -f "$root/hold-kill" ] || kill -s KILL -- "-$(cat "$root/pane")" ;;
esac
exit 0
"#
    .replace("@ROOT@", &shell_words::quote(&root.to_string_lossy()))
    .replace("@BROKER_GATE@", crate::COORDINATION_BROKER_GATE)
    .replace("@LAUNCH_GATE@", crate::COORDINATION_LAUNCH_GATE);
    executable(&root.join("tmux"), &script)
}
