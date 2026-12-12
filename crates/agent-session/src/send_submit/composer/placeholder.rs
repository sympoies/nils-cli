//! Recognize Claude Code 2.1.317 opaque paste markers after empty admission.
use super::{DIALOG_HINTS, claude_composer, styled_text};

pub(crate) fn claude_paste_placeholder(pane: &str) -> Option<String> {
    let input = claude_single_row_input(pane)?;
    paste_marker_lines(&input)?;
    Some(input)
}

/// The logical composer input of a pane that holds an opaque paste marker,
/// which `exact_composer_input` never accepts. A narrow pane wraps the input
/// over indented continuation rows; the break replaces one space, so the rows
/// join with exactly one. The caller must judge the whole input.
pub(crate) fn claude_marked_composer(pane: &str) -> Option<String> {
    let input = claude_wrapped_input(pane)?;
    has_paste_marker(&input).then_some(input)
}

fn has_paste_marker(input: &str) -> bool {
    super::compact(input).contains("[Pastedtext#")
}

fn claude_single_row_input(pane: &str) -> Option<String> {
    claude_input_rows(pane, false)
}

fn claude_wrapped_input(pane: &str) -> Option<String> {
    claude_input_rows(pane, true)
}

/// The logical composer rows of a wrapped region as the composer indents
/// them: the first row after its prompt glyph and one separating space, and
/// each continuation row after its two-space prefix, with trailing spaces
/// trimmed. A word wrap replaces one space at the break, so these rows
/// joined by one space are the pasted text; a multiline paste keeps its
/// own rows, so joined by a newline they are the pasted text. A blank
/// continuation row or a dialog footer makes the region unreadable.
pub(crate) fn claude_wrapped_input_rows(pane: &str) -> Option<Vec<String>> {
    claude_input_row_list(pane, true)
}

/// The region's rows concatenated exactly as the pane holds them. A
/// terminal hard wrap splits the logical line across rows without a prefix
/// and without consuming a space, and the styled capture preserves the
/// occupied trailing spaces, so the verbatim rows are the pasted text
/// itself when they reproduce it. Trailing spaces are Claude's padding, not
/// input (the same tolerance `composer_holds` applies to the pasted text),
/// so they are trimmed. A blank continuation row makes the region
/// unreadable.
pub(crate) fn claude_wrapped_raw_input(pane: &str) -> Option<String> {
    let (plain, _) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let (region, footer) = claude_composer(&lines)?;
    if footer.iter().any(|line| {
        let lower = line.to_lowercase();
        DIALOG_HINTS.iter().any(|hint| lower.contains(hint))
    }) {
        return None;
    }
    let after = region[0].trim_start().strip_prefix('❯')?;
    let mut input = after
        .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])
        .unwrap_or(after)
        .to_owned();
    for row in &region[1..] {
        if row.trim().is_empty() {
            return None;
        }
        input.push_str(row);
    }
    Some(input.trim_end_matches(' ').to_owned())
}

fn claude_input_rows(pane: &str, allow_wrapped: bool) -> Option<String> {
    claude_input_row_list(pane, allow_wrapped).map(|rows| rows.join(" "))
}

fn claude_input_row_list(pane: &str, allow_wrapped: bool) -> Option<Vec<String>> {
    let (plain, _) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let (region, footer) = claude_composer(&lines)?;
    if (region.len() != 1 && !allow_wrapped)
        || footer.iter().any(|line| {
            let lower = line.to_lowercase();
            DIALOG_HINTS.iter().any(|hint| lower.contains(hint))
        })
    {
        return None;
    }
    let after = region[0].trim_start().strip_prefix('❯')?;
    let mut rows = vec![
        after
            .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])
            .unwrap_or(after)
            .trim_end_matches(' ')
            .to_owned(),
    ];
    for row in &region[1..] {
        let text = row.strip_prefix("  ")?.trim_end_matches(' ');
        if text.trim().is_empty() {
            return None;
        }
        rows.push(text.to_owned());
    }
    Some(rows)
}

/// The extra-line count of one complete `[Pasted text #M +K lines]` marker, or
/// `Some(None)` for the bare `[Pasted text #M]` form. Anything else is `None`.
pub(crate) fn paste_marker_lines(marker: &str) -> Option<Option<u32>> {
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
