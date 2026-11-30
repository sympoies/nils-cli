use super::super::*;
use pretty_assertions::assert_eq;

#[test]
fn a_retired_v2_registry_is_refused_by_name_and_left_untouched() {
    let temp = tempfile::tempdir().unwrap();
    let context = CliContext {
        state_dir: temp.path().join("state"),
        host: None,
    };
    let path = coordination_root(&context).unwrap().join(REGISTRY_FILE);
    write_atomic(
        &path,
        br#"{"schema_version":"agent-session.coordination-registry.v2"}"#,
        SECRET_FILE_MODE,
    )
    .unwrap();
    let before = fs::read(&path).unwrap();
    let error = lock_registry(&context).err();
    assert_eq!(
        error.as_ref().map(CliError::code),
        Some("coordination-registry-retired-shape")
    );
    assert_eq!(
        error.unwrap().details().unwrap()["shape"],
        "agent-session.coordination-registry.v2"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        before,
        "no data may be rewritten or lost"
    );
}
