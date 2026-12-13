//! Physical geometry only. A separate joined capture must prove the logical line.
use super::{
    claude_composer,
    cleanup::{WrappedLayout, cursor_cells},
    footer_has_dialog, styled_text,
};

pub(crate) fn terminal_layout(pane: &str, text: &str) -> Option<WrappedLayout> {
    if text.ends_with(char::is_whitespace) {
        return None;
    }
    cursor_cells(text)?;
    let (plain, dim) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let (region, footer) = claude_composer(&lines)?;
    if region.len() < 2 || footer_has_dialog(footer) {
        return None;
    }
    let start = lines
        .iter()
        .position(|line| std::ptr::eq(*line, region[0]))?;
    let offset = lines[..start]
        .iter()
        .map(|line| line.len() + 1)
        .sum::<usize>();
    let length = region.iter().map(|line| line.len() + 1).sum::<usize>() - 1;
    if dim[offset..offset + length].contains(&true) {
        return None;
    }
    // Only the first row has a prompt. Every space at a soft break is data.
    let first = region[0]
        .strip_prefix('❯')?
        .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])?;
    let mut rest = text.strip_prefix(first)?;
    for row in &region[1..region.len() - 1] {
        cursor_cells(row)?;
        rest = rest.strip_prefix(row)?;
    }
    if rest != region.last()?.trim_end_matches(' ') {
        return None;
    }
    Some(WrappedLayout {
        input: text.to_owned(),
        end: (cursor_cells(rest)?, start + region.len() - 1),
        checkpoints: Vec::new(),
    })
}
