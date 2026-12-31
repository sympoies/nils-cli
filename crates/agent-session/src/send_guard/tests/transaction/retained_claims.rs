use super::Fixture;
use crate::send_guard::key::{self, Composer, Evidence};
use crate::{CliContext, SessionRecord};
use pretty_assertions::assert_eq;

fn assert_consumed(context: &CliContext, record: &SessionRecord) {
    let key = Some("retained");
    assert_eq!(
        key::check(context, record, key).unwrap_err().code(),
        "send-idempotency-key-used"
    );
    assert_eq!(
        key::claim(context, record, key).err().unwrap().code(),
        "send-idempotency-key-used"
    );
}

#[test]
fn only_the_matching_structured_refusal_is_reusable() {
    let fixture = Fixture::new("agy");
    let context = CliContext {
        state_dir: fixture.root().join("state"),
        host: None,
    };
    let mut record = crate::load_session_record(&context, "guarded").unwrap();
    let _lock = crate::acquire_session_record_lock(&context, &record.id).unwrap();
    let key = Some("retained");
    let attempt = key::claim(&context, &record, key).unwrap();
    // A crash leaves the initial Unknown on disk.
    assert_consumed(&context, &record);
    drop(attempt);
    record.runtime.as_mut().unwrap().generation += 1;
    assert_consumed(&context, &record);
    record.runtime.as_mut().unwrap().generation -= 1;
    let retry = key::claim(&context, &record, key).expect("the same runtime can retry");
    let mut claim = key::load(&context, &record, "retained").unwrap().unwrap();
    assert!(matches!(claim.evidence, Evidence::Unknown));
    drop(retry);
    let path = std::fs::read_dir(crate::session_dir(&context, &record.id))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("send-key-")
        })
        .unwrap();
    for evidence in [
        Evidence::NativePending {
            identity_sha256: "native".into(),
            client_id: "pending".into(),
            input_sha256: key::input_digest("prompt"),
        },
        Evidence::NotSubmitted {
            composer: Composer::Unknown,
        },
        Evidence::Submitted,
    ] {
        claim.evidence = evidence;
        crate::write_private_file(&path, &serde_json::to_vec(&claim).unwrap()).unwrap();
        assert_consumed(&context, &record);
    }
}

#[test]
fn terminal_refusals_still_consume_the_key() {
    for agent in ["claude", "codex"] {
        let fixture = Fixture::new(agent);
        let context = CliContext {
            state_dir: fixture.root().join("state"),
            host: None,
        };
        let record = crate::load_session_record(&context, "guarded").unwrap();
        drop(key::claim(&context, &record, Some("retained")).unwrap());
        assert_consumed(&context, &record);
    }
}
