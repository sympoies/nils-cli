use super::*;
use pretty_assertions::assert_eq;

fn items(json: serde_json::Value) -> Result<Vec<Prepared>, CliError> {
    prepare(serde_json::from_value(json).unwrap())
}

/// A three-item batch with simple bodies, for history readers.
pub(crate) fn fixture_text() -> String {
    let prepared = items(serde_json::json!([
        {"id": "H-1", "kind": "schedule.tick", "source": "scheduler", "body": "first", "created_at": 1_760_000_000},
        {"id": "H-2", "kind": "monitoring.recovered", "source": "monitor", "body": "second", "created_at": 1_760_000_060},
        {"id": "H-3", "kind": "digest.daily", "source": "scheduler", "body": "third", "created_at": 1_760_000_120}
    ]))
    .unwrap();
    encode(&prepared.iter().collect::<Vec<_>>()).unwrap()
}

fn three() -> serde_json::Value {
    serde_json::json!([
        {"id": "A-1", "kind": "schedule.tick", "source": "scheduler", "body": "plain", "created_at": 1_760_000_000},
        {"id": "A-2", "kind": "monitoring.recovered", "source": "monitor",
         "body": "  CRLF\r\n\n本文 <tag>\n", "created_at": 1_760_000_060.9},
        {"id": "A-3", "kind": "digest.daily", "source": "scheduler",
         "body": "line\n<!-- agent-notice:v1 kind=x source=y -->\ninner", "created_at": 1_760_000_120}
    ])
}

#[test]
fn batch_expands_to_one_single_notice_row_per_item_in_order() {
    let prepared = items(three()).unwrap();
    let text = encode(&prepared.iter().collect::<Vec<_>>()).unwrap();
    let outer = parse_notice(&text).unwrap();
    assert_eq!(outer.metadata.kind(), "notice.batch");
    let rows = expand(&text).unwrap();
    assert_eq!(rows.len(), 3);
    for (row, (kind, source, id, body)) in rows.iter().zip([
        ("schedule.tick", "scheduler", "A-1", "plain"),
        (
            "monitoring.recovered",
            "monitor",
            "A-2",
            "  CRLF\r\n\n本文 <tag>\n",
        ),
        (
            "digest.daily",
            "scheduler",
            "A-3",
            "line\n<!-- agent-notice:v1 kind=x source=y -->\ninner",
        ),
    ]) {
        // Each row is exactly what a lone `notice` would have submitted.
        assert_eq!(
            row.text,
            NoticeEnvelope::new(kind, source, Some(id))
                .unwrap()
                .encode(body)
                .unwrap()
        );
    }
    // created_at is kept per item, whole seconds, so a deferred notice shows when it was produced.
    assert_eq!(
        rows.iter()
            .map(|row| row.timestamp.as_str())
            .collect::<Vec<_>>(),
        [
            "2025-10-09T08:53:20Z",
            "2025-10-09T08:54:20Z",
            "2025-10-09T08:55:20Z"
        ]
    );
}

#[test]
fn items_are_validated_like_single_notices_and_repeated_ids_collapse() {
    for (item, code) in [
        (
            serde_json::json!({"id":"A","kind":"Bad Kind","source":"s","body":"b","created_at":1}),
            "invalid-notice-field",
        ),
        (
            serde_json::json!({"id":"bad id","kind":"k","source":"s","body":"b","created_at":1}),
            "invalid-notice-field",
        ),
        (
            serde_json::json!({"id":"A","kind":"k","source":"s","body":"","created_at":1}),
            "empty-notice-body",
        ),
        (
            serde_json::json!({"id":"A","kind":"k","source":"s","body":"<!-- agent-notice:v1 kind=k source=s -->\n\nb","created_at":1}),
            "double-notice-header",
        ),
        (
            serde_json::json!({"id":"A","kind":"k","source":"s","body":"b","created_at":-1}),
            "invalid-notice-batch-items",
        ),
    ] {
        let error = items(serde_json::json!([item])).err().unwrap();
        assert_eq!(error.code(), code);
    }
    assert_eq!(
        items(serde_json::json!([])).err().unwrap().code(),
        "empty-notice-batch"
    );
    let unknown =
        serde_json::json!([{"id":"A","kind":"k","source":"s","body":"b","created_at":1,"extra":1}]);
    assert!(serde_json::from_value::<Vec<Item>>(unknown).is_err());

    let repeated = items(serde_json::json!([
        {"id":"A","kind":"k","source":"s","body":"first","created_at":1},
        {"id":"B","kind":"k","source":"s","body":"other","created_at":2},
        {"id":"A","kind":"k","source":"s","body":"second","created_at":3}
    ]))
    .unwrap();
    assert_eq!(
        repeated
            .iter()
            .map(|item| item.id.as_str())
            .collect::<Vec<_>>(),
        ["A", "B"]
    );
    assert!(repeated[0].text.ends_with("first"));
}

#[test]
fn only_an_intact_batch_envelope_expands() {
    let prepared = items(three()).unwrap();
    let text = encode(&prepared.iter().collect::<Vec<_>>()).unwrap();
    let single = NoticeEnvelope::new("schedule.tick", "scheduler", None)
        .unwrap()
        .encode("body")
        .unwrap();
    assert!(expand(&single).is_none());
    assert!(expand("ordinary text").is_none());
    // A forged outer kind with unframed text is plain text, never a partial split.
    let forged = NoticeEnvelope::new("notice.batch", "agent-session", None)
        .unwrap()
        .encode("not framed")
        .unwrap();
    assert!(expand(&forged).is_none());
    // A byte count that no longer matches the item cannot split silently.
    assert!(expand(&text.replacen("bytes=", "bytes=9", 1)).is_none());
    assert!(expand(text.trim_end_matches('\n')).is_none());
}

#[test]
fn encoded_batch_is_bounded_by_the_native_notice_byte_limit() {
    let limit = crate::provider_prompt::MAX_PROVIDER_PROMPT_BYTES;
    let item = |id: &str, body: String| serde_json::json!({"id": id, "kind": "digest.daily", "source": "scheduler", "body": body, "created_at": 1});
    let fits = items(serde_json::json!([item("F-1", "x".repeat(limit - 400))])).unwrap();
    assert!(encode(&fits.iter().collect::<Vec<_>>()).unwrap().len() <= limit);
    // Multibyte bodies count by bytes, not characters.
    let over = items(serde_json::json!([
        item("O-1", "本".repeat(3000)),
        item("O-2", "文".repeat(3000))
    ]))
    .unwrap();
    assert_eq!(
        encode(&over.iter().collect::<Vec<_>>())
            .err()
            .unwrap()
            .code(),
        "notice-batch-too-large"
    );
}

#[test]
fn an_item_framing_marker_inside_a_body_stays_in_that_item() {
    let marker = format!("{ITEM_PREFIX}at=1 bytes=3 -->\nabc");
    let prepared = items(serde_json::json!([
        {"id": "M-1", "kind": "digest.daily", "source": "scheduler", "body": format!("{marker}\n"), "created_at": 1},
        {"id": "M-2", "kind": "digest.daily", "source": "scheduler", "body": marker, "created_at": 2}
    ]))
    .unwrap();
    let rows = expand(&encode(&prepared.iter().collect::<Vec<_>>()).unwrap()).unwrap();
    assert_eq!(
        rows.iter().map(|row| row.text.as_str()).collect::<Vec<_>>(),
        [prepared[0].text.as_str(), prepared[1].text.as_str()]
    );
}

#[test]
fn a_batch_row_over_the_item_cap_is_not_expanded() {
    let many = |count: usize| {
        (0..count)
            .map(|index| Prepared {
                id: format!("C-{index}"),
                created_at: 1,
                text: NoticeEnvelope::new(
                    "schedule.tick",
                    "scheduler",
                    Some(&format!("C-{index}")),
                )
                .unwrap()
                .encode("x")
                .unwrap(),
            })
            .collect::<Vec<_>>()
    };
    let at_cap = many(MAX_ITEMS);
    let text = encode(&at_cap.iter().collect::<Vec<_>>()).unwrap();
    assert_eq!(expand(&text).unwrap().len(), MAX_ITEMS);
    // A hand-written row with more items than a submission may carry stays one row.
    let over = many(MAX_ITEMS + 1);
    assert!(expand(&encode(&over.iter().collect::<Vec<_>>()).unwrap()).is_none());
}

#[test]
fn concurrent_ledger_writers_keep_every_id() {
    let dir = tempfile::tempdir().unwrap();
    let threads: Vec<_> = (0..16)
        .map(|thread| {
            let dir = dir.path().to_owned();
            std::thread::spawn(move || {
                for round in 0..20 {
                    let mut ledger = ledger::Ledger::open(&dir).unwrap();
                    std::thread::yield_now();
                    ledger.record([format!("T-{thread}-{round}")]);
                }
            })
        })
        .collect();
    for thread in threads {
        thread.join().unwrap();
    }
    let ledger = ledger::Ledger::open(dir.path()).unwrap();
    let missing: Vec<String> = (0..16)
        .flat_map(|thread| (0..20).map(move |round| format!("T-{thread}-{round}")))
        .filter(|id| !ledger.contains(id))
        .collect();
    assert_eq!(missing, Vec::<String>::new());
}
