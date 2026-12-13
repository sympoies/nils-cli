//! Physical geometry only. A separate joined capture must prove the logical line.
use super::{claude_composer, cleanup::cursor_cells, footer_has_dialog, styled_text};

pub(crate) struct TerminalLayout {
    pub(crate) end: (usize, usize),
    full_row: bool,
}

impl TerminalLayout {
    /// A full row can leave tmux at the right margin with a wrap pending,
    /// or the renderer can advance to column zero of the following row.
    pub(crate) fn normalize_cursor(&self, cursor: (usize, usize)) -> (usize, usize) {
        if self.full_row && cursor == (0, self.end.1 + 1) {
            self.end
        } else {
            cursor
        }
    }
}

pub(crate) fn terminal_layout(pane: &str, text: &str) -> Option<TerminalLayout> {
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
    let column = cursor_cells(rest)?;
    // The first soft break measures the row width including the prompt.
    let full_row = column == 2 + cursor_cells(first)?
        && region[1..region.len() - 1]
            .iter()
            .all(|row| cursor_cells(row) == Some(column));
    Some(TerminalLayout {
        end: (column, start + region.len() - 1),
        full_row,
    })
}
