//! Recognize Claude Code 2.1.317 opaque paste markers after empty admission.
use super::{DIALOG_HINTS, claude_composer, styled_text};

pub(crate) fn claude_paste_placeholder(pane: &str) -> Option<String> {
    let input = claude_single_row_input(pane)?;
    paste_marker_lines(&input)?;
    Some(input)
}

/// The logical composer input as the terminal itself joins it: the pane must
/// be captured with `capture-pane -J`, which rejoins wrapped rows and keeps
/// the written trailing spaces (`-J` implies `-T`). In a joined capture a
/// row break is the input's own newline - a soft wrap is already rejoined -
/// and the spaces a wrap left at a row edge are real input, so no break
/// evidence has to be inferred from row structure. The region's rows are the
/// composer's logical rows: the first after its prompt glyph and one
/// separating space, each continuation after its two-space layout prefix when
/// Claude draws one. A space before an internal row break is the input's own
/// and is never trimmed, so a paste that drops it is refused; only trailing
/// spaces at the very end of the input are Claude's padding and are dropped
/// (the convention `observe_input` and `composer_holds` already apply). A
/// blank continuation row preserves its newline. A dialog footer makes the
/// region unreadable.
pub(crate) fn claude_joined_input(pane: &str) -> Option<String> {
    joined_rows(pane, true).map(|input| input.trim_end_matches(' ').to_owned())
}

/// Settlement requires the complete observed text, including trailing cells.
/// A hint, an opaque marker or a footer dialog cannot establish ownership.
pub(crate) fn claude_receipt_composer(pane: &str) -> Option<String> {
    match super::exact_composer_observation("claude", pane) {
        Ok(input) if input.is_empty() => return Some(input),
        Err(super::Unobserved::QueuedHintNotAdmitted) => return None,
        _ => {}
    }
    let input = joined_rows(pane, false)?;
    (!has_claude_paste_placeholder(pane)).then_some(input)
}

fn joined_rows(pane: &str, allow_dim: bool) -> Option<String> {
    let (plain, dim) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let (region, footer) = claude_composer(&lines)?;
    let offset = region[0].as_ptr() as usize - plain.as_ptr() as usize;
    let length: usize = region.iter().map(|row| row.len() + 1).sum::<usize>() - 1;
    if !allow_dim && dim.get(offset..offset + length)?.iter().any(|value| *value) {
        return None;
    }
    if footer.iter().any(|line| {
        let lower = line.to_lowercase();
        DIALOG_HINTS.iter().any(|hint| lower.contains(hint))
    }) {
        return None;
    }
    let mut input = String::new();
    for (index, row) in region.iter().enumerate() {
        let content = if index == 0 {
            let after = row.trim_start().strip_prefix('❯')?;
            after
                .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])
                .unwrap_or(after)
        } else {
            row.strip_prefix("  ").unwrap_or(row)
        };
        if index > 0 {
            input.push('\n');
        }
        input.push_str(content);
    }
    // Trailing spaces at the very end of the input are Claude's padding, not
    // input: written padding and typed trailing spaces cannot be told apart,
    // so - the same convention `observe_input` applies to a single-row composer
    // and `composer_holds` applies to the paste side - the joined read drops
    // them. Spaces before an internal row break are the input's own and are
    // never trimmed, so a paste that drops one is refused.
    Some(input)
}

fn claude_single_row_input(pane: &str) -> Option<String> {
    let (plain, _) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let ([row], footer) = claude_composer(&lines)? else {
        return None;
    };
    if super::footer_has_dialog(footer) {
        return None;
    }
    let after = row.trim_start().strip_prefix('❯')?;
    Some(
        after
            .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])
            .unwrap_or(after)
            .trim_end_matches(' ')
            .to_owned(),
    )
}

/// The extra-line count of one complete `[Pasted text #M +K lines]` marker, or
/// `Some(None)` for the bare `[Pasted text #M]` form. Anything else is `None`.
fn paste_marker_lines(marker: &str) -> Option<Option<u32>> {
    let body = marker.strip_prefix("[Pasted text #")?.strip_suffix(']')?;
    let (number, lines) = body
        .split_once(" +")
        .map_or((body, None), |(number, count)| (number, Some(count)));
    let positive = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u32>().ok())
            .flatten()
            .filter(|n| *n > 0)
    };
    positive(number)?;
    lines
        .map(|s| s.strip_suffix(" lines").and_then(positive))
        .map_or(Some(None), |lines| lines.map(Some))
}

/// A mixed or wrapped marker is grounds for refusal, never paste ownership.
pub(crate) fn has_claude_paste_placeholder(pane: &str) -> bool {
    let Some((plain, _)) = styled_text(pane) else {
        return false;
    };
    let lines: Vec<_> = plain.lines().collect();
    let Some((region, _)) = claude_composer(&lines) else {
        return false;
    };
    // A narrow pane may split the marker over rows, so judge the joined region.
    super::compact(&region.join("\n")).contains("[Pastedtext#")
}
