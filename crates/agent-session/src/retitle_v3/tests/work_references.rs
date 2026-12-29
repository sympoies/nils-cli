use super::*;
use pretty_assertions::assert_eq;

#[test]
fn gitlab_issue_urls_produce_bounded_human_references() {
    let url = "https://forge.example.test/team/sub/widget/-/issues/7";
    let mut memory = SemanticMemory::default();
    reduce_messages(
        &mut memory,
        &[
            message("first", "user", &format!("Fix {url}"), true),
            message(
                "second",
                "assistant",
                "See https://forge.example.test/team/sub/widget/-/issues/8",
                false,
            ),
        ],
    );
    assert_eq!(memory.work_references, vec!["widget #7"]);
    assert_eq!(
        display_work_references("/work/widget", &memory.work_references),
        vec!["#7"]
    );
    assert_eq!(
        extract_work_references(&format!("{url} {url} #8")),
        vec!["widget #7", "#8"]
    );
    assert_eq!(
        extract_work_references(&format!("{url} {url}1 {url}2")),
        vec!["widget #7", "widget #71"]
    );
}

#[test]
fn gitlab_merge_requests_and_malformed_issue_urls_yield_no_reference() {
    for url in [
        "https://forge.example.test/team/sub/widget/-/merge_requests/7",
        "https:///team/widget/-/issues/7",
        "https://forge.example.test/widget/-/issues/7",
        "https://forge.example.test/team//widget/-/issues/7",
        "https://forge.example.test/team/widget/-/issues/0",
        "https://forge.example.test/team/widget/-/issues/7bad",
        "https://forge.example.test/team/widget/-/issues/?number=7",
        "https://forge.example.test/team/glpat-fixture/-/issues/7",
    ] {
        assert!(extract_work_references(url).is_empty(), "{url}");
    }
}

#[test]
fn gitlab_issue_survives_title_commit() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "gitlab-title";
    let (context, catalog, _) = fixture(
        tmp.path(),
        id,
        None,
        &codex_row(
            "user",
            "Fix https://forge.example.test/team/widget/-/issues/7",
            "turn-one",
        ),
    );
    let accepted = refresh_once(&context, &catalog, id, &request(id, 0, 0)).unwrap();
    let inference = inference_context(&context, id, &accepted.operation_hash).unwrap();
    let result = commit_inference(
        &context,
        &catalog,
        id,
        &inference,
        SessionTitleState {
            topic: Some("Repair the widget".to_string()),
            topic_source: SessionTitleTopicSource::Auto,
            references: Vec::new(),
            activity: None,
            extra: BTreeMap::new(),
        },
        &[],
    )
    .unwrap();
    assert_eq!(result.title.as_deref(), Some("Repair the widget widget #7"));
}

#[test]
fn v3_commit_uses_human_references_instead_of_model_references() {
    let tmp = tempfile::tempdir().unwrap();
    let id = "deterministic-references";
    let (context, catalog, _) = fixture(
        tmp.path(),
        id,
        None,
        &codex_row("user", "Fix #12 and agent-console #3", "turn-one"),
    );
    let accepted = refresh_once(&context, &catalog, id, &request(id, 0, 0)).unwrap();
    let inference = inference_context(&context, id, &accepted.operation_hash).unwrap();
    let result = commit_inference(
        &context,
        &catalog,
        id,
        &inference,
        SessionTitleState {
            topic: Some("Improve retitle references".to_string()),
            topic_source: SessionTitleTopicSource::Auto,
            references: vec!["#999".to_string()],
            activity: None,
            extra: BTreeMap::new(),
        },
        &[],
    )
    .unwrap();
    assert_eq!(
        result.title.as_deref(),
        Some("Improve retitle references #12 agent-console #3")
    );
    assert_eq!(
        load_session_record(&context, id)
            .unwrap()
            .title_state
            .unwrap()
            .references,
        vec!["#12", "agent-console #3"]
    );
}
