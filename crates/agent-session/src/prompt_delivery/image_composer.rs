//! Claude image labels after a paste of known image paths.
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
