//! Synthetic text panes. The native wrapped-56 corpus frame is a model picker.
use super::{BOX, Duration, Fixture, enter_count, fixture, fs, json, submit_text};
use pretty_assertions::assert_eq;

fn layout(text: &str, physical: &str, joined: &str, latency: u64) -> Fixture {
    let fixture = fixture(&["measure-enter"], None);
    let pane = |rows: &str| format!("{BOX}\n❯ {rows}\n{BOX}\n  status");
    fs::write(fixture.root().join("tmux-latency-ms"), latency.to_string()).unwrap();
    fs::write(
        fixture.root().join("captured-layout"),
        json!({
            "input": text, "pane": pane(physical), "joined": pane(joined),
            "prefix_end": [2 + physical.lines().last().unwrap().len(), physical.lines().count()]
        })
        .to_string(),
    )
    .unwrap();
    fixture
}

// Physical rows include terminal soft wraps. Claude-drawn breaks survive -J.
const DRAWN: &str = "Inspect  these changes    \n    and report every issue\n  before merging.  ";
const PARAGRAPH: &str = "first paragraph\n  \n  second paragraph";
const WRAPPED: &str = "The first row ends in this\nword and the next ends in \n  spaces.";

const CASES: &[(&str, &str, &str)] = &[
    (
        "Inspect  these changes   and report every issue before merging.",
        DRAWN,
        DRAWN,
    ),
    (
        "The first row ends in thisword and the next ends in   spaces.",
        WRAPPED,
        "The first row ends in thisword and the next ends in   spaces.",
    ),
    ("first paragraph\n\nsecond paragraph", PARAGRAPH, PARAGRAPH),
    ("alpha\nbeta\n", "alpha\n  beta\n  ", "alpha\n  beta\n  "),
    ("alpha\n beta ", "alpha   \n   beta   ", "alpha\n   beta "),
];

#[test]
fn wrapped_text_submits_once_with_provider_proof() {
    let mut failures = Vec::new();
    for (index, &(text, physical, joined)) in CASES.iter().enumerate() {
        for require_idle in [false, true] {
            let latency = if index % 2 == 0 { 0 } else { 5 };
            let fixture = layout(text, physical, joined, latency);
            let (status, response) = submit_text(&fixture, require_idle, true, text);
            let pastes = fixture
                .calls()
                .iter()
                .filter(|call| call[0] == "paste-buffer")
                .count();
            let enters = enter_count(&fixture);
            let receipt = &response["data"]["receipt"];
            if status != 200
                || pastes != 1
                || enters != 1
                || receipt["outcome"] != "submitted"
                || receipt["delivery_proof"] != "hook_turn"
            {
                failures.push(format!("{text:?} idle={require_idle} paste={pastes} Enter={enters} HTTP {status} {response}"));
                continue;
            }
            let stamp = |name: &str| {
                fs::read_to_string(fixture.root().join(name))
                    .unwrap()
                    .parse::<u64>()
                    .unwrap()
            };
            let window = Duration::from_nanos(stamp("first-enter") - stamp("empty-admission"));
            eprintln!(
                "idle={require_idle} latency_ms={latency} admission_to_enter_us={}",
                window.as_micros()
            );
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn visible_edit_in_wrapped_text_blocks_enter() {
    for &(text, physical, joined) in CASES {
        for require_idle in [false, true] {
            let edited = format!("{text}owner");
            let fixture = layout(
                &edited,
                &format!("{physical}owner"),
                &format!("{joined}owner"),
                0,
            );
            fs::write(fixture.root().join("paste-replacement"), &edited).unwrap();
            let (status, response) = submit_text(&fixture, require_idle, false, text);
            assert!(
                fixture.root().join("paste-completed").exists(),
                "{response}"
            );
            assert_eq!(enter_count(&fixture), 0, "{response}");
            assert!(status >= 400, "{response}");
            assert_eq!(
                fs::read_to_string(fixture.root().join("composer")).unwrap(),
                edited
            );
        }
    }
}
