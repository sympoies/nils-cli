//! Fixture composer frames for the settle-then-verify step before Enter.
use super::*;
use pretty_assertions::assert_eq;

const REST: &str = "one\n\ntwo\n\nthree";
const LABELS: &str = "[Image #1] [Image #2] [Image #3]";

fn pane(input: &str) -> String {
    format!("────────────────────\n❯ {input}\n────────────────────\n")
}

/// Feed `frames` one read at a time; the last frame repeats once exhausted.
fn settle(frames: &[&str], max_reads: usize) -> (Option<String>, usize) {
    let mut reads = 0;
    let rendered = crate::prompt_delivery::settle::settled_rendering(
        || {
            let frame = frames[reads.min(frames.len() - 1)];
            reads += 1;
            Some(pane(frame))
        },
        |pane| composer_image_label(pane, 3, REST),
        Duration::ZERO,
        max_reads,
    );
    (rendered, reads)
}

#[test]
fn a_rendering_is_accepted_only_once_two_reads_agree() {
    let still_pasting = format!("{LABELS} one");
    let final_marker = format!("{LABELS}[Pasted text #4 +2 lines]");
    let (rendered, reads) = settle(&[&still_pasting, &final_marker], 10);
    assert_eq!(rendered, Some(final_marker));
    assert_eq!(reads, 3);
}

#[test]
fn a_rendering_that_keeps_changing_is_never_accepted() {
    let first = format!("{LABELS}[Pasted text #4 +2 lines]");
    let second = format!("{LABELS}[Pasted text #4 +3 lines]");
    let frames: Vec<&str> = (0..6)
        .map(|n| if n % 2 == 0 { &first[..] } else { &second[..] })
        .collect();
    let (rendered, reads) = settle(&frames, 6);
    assert_eq!(rendered, None);
    assert_eq!(reads, 6);
}

#[test]
fn a_composer_that_never_proves_ours_is_not_accepted() {
    let other = format!("{LABELS} [Pasted text #4 +9 lines]");
    let (rendered, reads) = settle(&[&other], 4);
    assert_eq!(rendered, None);
    assert_eq!(reads, 4);
}

#[test]
fn a_smaller_count_seen_mid_render_is_never_the_accepted_rendering() {
    let early = format!("{LABELS}[Pasted text #4 +1 lines]");
    let settled = format!("{LABELS}[Pasted text #4 +2 lines]");
    let (rendered, reads) = settle(&[&early, &settled, &settled], 10);
    assert_eq!(rendered, Some(settled));
    assert_eq!(reads, 3);
}
