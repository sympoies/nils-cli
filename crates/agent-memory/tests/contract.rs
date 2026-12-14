//! Spec and fixture contract (acceptance 1).

mod common;

use std::fs;

use agent_memory::key::dedup_id;
use agent_memory::read::{read_file, select_records};
use agent_memory::row::{Cls, validate};
use pretty_assertions::assert_eq;
use serde_json::Value;

use common::fixtures;

fn lines(path: &std::path::Path) -> Vec<Value> {
    fs::read_to_string(path)
        .expect("fixture")
        .lines()
        .map(|line| serde_json::from_str(line).expect("json"))
        .collect()
}

#[test]
fn every_valid_fixture_row_satisfies_the_spec() {
    let rows = lines(&fixtures().join("rows-valid.jsonl"));
    assert!(rows.len() >= 8, "fixture has a row for every class");
    for row in &rows {
        assert_eq!(validate(row), Ok(()), "row {row}");
    }
    let classes: std::collections::BTreeSet<_> =
        rows.iter().map(|r| r["cls"].as_str().unwrap()).collect();
    assert_eq!(classes.len(), 4);
}

#[test]
fn each_invalid_fixture_is_rejected() {
    let dir = fixtures().join("invalid");
    let mut checked = 0;
    for entry in fs::read_dir(dir).expect("invalid dir") {
        let path = entry.expect("entry").path();
        for row in lines(&path) {
            assert!(
                validate(&row).is_err(),
                "{} must be invalid",
                path.display()
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 8);
}

#[test]
fn a_ts_without_milliseconds_is_named_in_the_error() {
    let rows = lines(&fixtures().join("invalid/ts-without-millis.jsonl"));
    let errors = validate(&rows[0]).unwrap_err();
    assert!(errors.iter().any(|e| e.contains("ts")), "{errors:?}");
}

#[test]
fn expected_keys_match_the_documented_formula() {
    let expected: Value =
        serde_json::from_str(&fs::read_to_string(fixtures().join("expected-keys.json")).unwrap())
            .unwrap();
    let cases = expected["cases"].as_array().unwrap();
    assert!(cases.len() >= 7);
    for case in cases {
        let inputs = case["inputs"].as_array().unwrap();
        let cls = match inputs[3].as_str().unwrap() {
            "human" => Cls::Human,
            "final" => Cls::Final,
            other => panic!("class {other}"),
        };
        let id = dedup_id(
            inputs[0].as_str().unwrap(),
            inputs[1].as_str().unwrap(),
            inputs[2].as_str().unwrap(),
            cls,
        );
        assert_eq!(id, case["id"].as_str().unwrap(), "{}", case["name"]);
    }
}

#[test]
fn a_cut_off_last_line_is_skipped_and_earlier_rows_read() {
    let file = read_file(&fixtures().join("truncated-last-line.jsonl")).unwrap();
    assert_eq!(file.rows.len(), 1);
    assert_eq!(file.corrupt, 0);
}

#[test]
fn rows_with_one_id_collapse_to_the_first_for_human_rows() {
    let rows = lines(&fixtures().join("dedup-collision.jsonl"));
    let picked = select_records(rows.clone());
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0]["capture"], rows[0]["capture"]);
}

#[test]
fn a_later_final_with_text_supersedes_an_empty_one() {
    let rows = lines(&fixtures().join("final-supersede.jsonl"));
    let picked = select_records(rows);
    assert_eq!(picked.len(), 1);
    assert_eq!(picked[0]["text"], "Done after the interrupt.");
}
