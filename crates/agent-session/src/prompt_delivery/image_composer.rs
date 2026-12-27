//! Claude's composer for a prompt of image paths followed by long text.
//!
//! Claude replaces each image path with an `[Image #N]` label and collapses a
//! multi-line remainder into one `[Pasted text #M +K lines]` placeholder. `K`
//! never exceeds the number of line breaks in that remainder, but Claude may
//! count fewer, so the exact value is not part of the proof.
use crate::send_guard::key::input_digest;
use crate::send_submit;

/// A caption binds rewritten image labels to the original request without
/// storing paths or prompt text. An image alone still needs its observed label.
#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(crate) struct ImageCaption {
    count: usize,
    digest: String,
}

impl ImageCaption {
    pub(super) fn new((count, rest): &(usize, String)) -> Option<Self> {
        (!rest.is_empty()).then(|| Self {
            count: *count,
            digest: input_digest(rest),
        })
    }

    pub(crate) fn capture(text: &str, cwd: &str) -> Option<Self> {
        super::image_prompt(text, cwd).as_ref().and_then(Self::new)
    }

    pub(crate) fn matches(&self, queued: &str, unwrap: impl FnOnce(&str) -> Option<&str>) -> bool {
        queued.starts_with("[Image #")
            && after_image_labels(queued, self.count)
                .and_then(|rest| unwrap(rest.trim_start()))
                .is_some_and(|rest| input_digest(rest) == self.digest)
    }
}

/// The text after `count` contiguous image labels, with labels numbered one
/// after another. Whitespace between labels is the renderer's choice.
pub(super) fn after_image_labels(input: &str, count: usize) -> Option<&str> {
    let mut shown = input;
    let mut previous: Option<u32> = None;
    for _ in 0..count {
        let (number, after) = shown
            .trim_start()
            .strip_prefix("[Image #")?
            .split_once(']')?;
        let number = (number.len() <= 10 && number.bytes().all(|b| b.is_ascii_digit()))
            .then(|| number.parse::<u32>().ok())
            .flatten()
            .filter(|n| *n > 0)?;
        if previous.is_some_and(|last| last.checked_add(1) != Some(number)) {
            return None;
        }
        previous = Some(number);
        shown = after;
    }
    Some(shown)
}

/// Whether `shown` is exactly one placeholder that stands for the multi-line
/// `rest`: a count `K` with `1 <= K <=` the line breaks of `rest`. A
/// single-line rest is never collapsed into a counted placeholder.
pub(super) fn is_collapsed_rest(shown: &str, rest: &str) -> bool {
    let line_breaks = rest.lines().count().saturating_sub(1);
    matches!(
        send_submit::paste_marker_lines(shown.trim()),
        Some(Some(extra)) if usize::try_from(extra).is_ok_and(|extra| extra <= line_breaks)
    )
}

/// Whether `input` is contiguous image labels followed by exactly one counted
/// placeholder and nothing else. The caller has already tied the placeholder
/// to the prompt's own remainder.
pub(crate) fn is_images_then_placeholder(input: &str) -> bool {
    (1..=input.matches("[Image #").count()).any(|count| {
        after_image_labels(input, count).is_some_and(|after| {
            matches!(send_submit::paste_marker_lines(after.trim()), Some(Some(_)))
        })
    })
}
