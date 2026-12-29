//! Wrapped-row matching for cleanup and cursor-verified submit admission.
use super::{claude_composer, codex_composer, composer_holds, exact_composer_input, styled_text};
use unicode_width::UnicodeWidthChar;

/// Terminal cells of `text` when every character is one cursor step and one or
/// two cells wide (ASCII and CJK alike). Anything else, such as combining or
/// control characters, has no countable cursor path.
pub(crate) fn cursor_cells(text: &str) -> Option<usize> {
    if text.is_empty() {
        return None;
    }
    text.chars().try_fold(0, |cells, ch| match ch.width() {
        Some(width @ (1 | 2)) => Some(cells + width),
        _ => None,
    })
}

/// The known single-line paste can disambiguate written padding at a wrap.
/// Matching alone is not submit admission or proof of unknown draft rows.
pub(crate) fn input(agent: &str, pane: &str, pasted: Option<&str>) -> Option<String> {
    if let Some(input) = exact_composer_input(agent, pane) {
        return Some(input);
    }
    if agent == "claude"
        && let Some(pasted) = pasted
    {
        // Joining arbitrary wrapped rows loses separator spaces. Without a
        // unique match, their content and counts are unobservable.
        return matched_layout(agent, pane, pasted).map(|(input, _)| input);
    }
    observed_input(agent, pane)
}

fn observed_input(agent: &str, pane: &str) -> Option<String> {
    if let Some(input) = exact_composer_input(agent, pane) {
        return Some(input);
    }
    let (plain, dim) = styled_text(pane)?;
    let lines: Vec<&str> = plain.lines().collect();
    let (region, _) = match agent {
        "claude" => claude_composer(&lines),
        "codex" => codex_composer(&lines),
        _ => None,
    }?;
    if region.len() < 2 {
        return None;
    }
    // At a wrap boundary, written Claude padding and a pasted space are
    // indistinguishable. Trimming there would invent a different input.
    if agent == "claude"
        && region[..region.len() - 1]
            .iter()
            .any(|row| row.ends_with(' '))
    {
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
    // A wrapped suggestion or partially styled draft is not proof of a paste.
    if dim[offset..offset + length].iter().any(|dim| *dim) {
        return None;
    }
    let first = if agent == "claude" {
        region[0].trim_end_matches(' ')
    } else {
        region[0]
    };
    let mut joined = first.to_string();
    for row in &region[1..] {
        let row = row.strip_prefix("  ")?;
        let row = if agent == "claude" {
            row.trim_end_matches(' ')
        } else {
            row
        };
        // Blank rows can be a user-added line break, not a wrapped payload.
        if row.is_empty() {
            return None;
        }
        joined.push_str(row);
    }
    let mut flattened = lines[..start].join("\n");
    flattened.push('\n');
    flattened.push_str(&joined);
    flattened.push('\n');
    flattened.push_str(&lines[start + region.len()..].join("\n"));
    // Retain the normal dialog, queue and paste-placeholder refusals. Joining
    // rows is cleanup-only: the caller still requires equality with its paste.
    exact_composer_input(agent, &flattened)
}

// Codex CLI 0.180.0 draws matching rules around its composer.
fn matching_rules(lines: &[&str], start: usize, rows: usize) -> bool {
    start > 0
        && lines[start - 1].starts_with("──────────")
        && lines[start - 1].chars().all(|ch| ch == '─')
        && lines.get(start + rows) == Some(&lines[start - 1])
}

/// A shorter draft in the ruled composer can retain cells from a longer
/// hint. The caret gives a candidate end within the blank suffix. Counted
/// navigation after saving must still prove it is the logical end.
pub(crate) fn codex_draft_text<'a>(
    input: &'a str,
    pane: &str,
    (x, y): (usize, usize),
) -> Option<&'a str> {
    if exact_composer_input("codex", pane)? != input {
        return None;
    }
    let (plain, _) = styled_text(pane)?;
    let lines: Vec<_> = plain.lines().collect();
    let (region, _) = codex_composer(&lines)?;
    if !lines
        .get(y)
        .is_some_and(|row| std::ptr::eq(*row, region[0]))
    {
        return None;
    }
    if !matching_rules(&lines, y, 1) {
        return Some(input);
    }
    let visible = input.trim_end_matches(' ');
    let spaces = x.checked_sub(2 + cursor_cells(visible)?)?;
    input.get(..visible.len().checked_add(spaces)?)
}

/// C-a must land at the beginning of the first composer row. This guards
/// against hidden hard newlines and unsupported/customized navigation keys.
pub(crate) fn cursor_at_start(agent: &str, pane: &str, x: usize, y: usize) -> bool {
    let Some((plain, _)) = styled_text(pane) else {
        return false;
    };
    let lines: Vec<&str> = plain.lines().collect();
    let Some((region, _)) = (match agent {
        "claude" => claude_composer(&lines),
        "codex" => codex_composer(&lines),
        _ => None,
    }) else {
        return false;
    };
    x == 2
        && lines
            .get(y)
            .is_some_and(|line| std::ptr::eq(*line, region[0]))
}

/// Expected visual endpoint of the known prefix. Moving exactly this many
/// characters and checking the cursor disambiguates invisible separators
/// before deleting: an extra/missing space must not consume a draft character.
pub(crate) fn prefix_end(pane: &str, pasted: &str) -> Option<(usize, usize)> {
    let cells = cursor_cells(pasted)?;
    if exact_composer_input("claude", pane).is_some_and(|input| input.starts_with(pasted)) {
        let (plain, _) = styled_text(pane)?;
        let lines: Vec<&str> = plain.lines().collect();
        let (region, _) = claude_composer(&lines)?;
        let row = lines
            .iter()
            .position(|line| std::ptr::eq(*line, region[0]))?;
        return Some((2 + cells, row));
    }
    matched_layout("claude", pane, pasted).map(|(_, end)| end)
}

/// Match each visible row against the known paste, considering only ASCII
/// spaces at row ends as padding or omitted word separators. Retain every offset; more
/// than one reconstruction is uncertainty, not permission to delete.
pub(crate) fn matched_layout(
    agent: &str,
    pane: &str,
    pasted: &str,
) -> Option<(String, (usize, usize))> {
    let layout = wrapped_layout(agent, pane, pasted, false)?;
    Some((layout.input, layout.end))
}

pub(crate) fn wrapped_paste_is_prefix(agent: &str, pane: &str, pasted: &str) -> bool {
    matches!(
        match_layout(agent, pane, pasted, false),
        Some(Match::Prefix)
    )
}

pub(crate) struct WrappedLayout {
    pub(crate) input: String,
    pub(crate) ruled: bool,
    pub(crate) end: (usize, usize),
    /// Byte offsets just after the first visible character of continuation rows.
    pub(crate) checkpoints: Vec<(usize, (usize, usize))>,
}

pub(crate) fn wrapped_layout(
    agent: &str,
    pane: &str,
    pasted: &str,
    check_wrap_spaces: bool,
) -> Option<WrappedLayout> {
    match match_layout(agent, pane, pasted, check_wrap_spaces)? {
        Match::Complete(layout) => Some(layout),
        Match::Prefix => None,
    }
}

enum Match {
    Complete(WrappedLayout),
    Prefix,
}

fn match_layout(agent: &str, pane: &str, pasted: &str, check_wrap_spaces: bool) -> Option<Match> {
    cursor_cells(pasted)?;
    let glyph = match agent {
        "claude" => '❯',
        "codex" => '›',
        _ => return None,
    };
    let (plain, dim) = styled_text(pane)?;
    let lines: Vec<&str> = plain.lines().collect();
    let (region, _) = match agent {
        "claude" => claude_composer(&lines),
        "codex" => codex_composer(&lines),
        _ => None,
    }?;
    if region.len() < 2 {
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
    if dim[offset..offset + length].iter().any(|dim| *dim) {
        return None;
    }
    let first = region[0]
        .strip_prefix(glyph)?
        .strip_prefix([' ', '\u{a0}', '\u{2007}', '\u{202f}'])?;
    let mut offsets = vec![0];
    let mut result = None;
    let mut prefix = None;
    let mut checkpoints = Vec::new();
    for (index, row) in region.iter().enumerate() {
        let row = if index == 0 {
            first
        } else {
            row.strip_prefix("  ")?
        };
        let visible = row.trim_end_matches(' ');
        if visible.is_empty() {
            return None;
        }
        let mut next = Vec::new();
        let mut row_offset = None;
        for position in offsets {
            let rest = &pasted[position..];
            if index + 1 == region.len() {
                // Unknown draft content must fit entirely in this last row.
                if let Some(suffix) = visible.strip_prefix(rest).or_else(|| {
                    // Captures can omit the final logical ASCII space as well
                    // as wrap separators (Claude Code 2.1.296 too). Its cursor
                    // cell still counts; the caller must prove the cursor path
                    // and the logical end before Enter.
                    (visible == rest.trim_end_matches(' ')).then_some("")
                }) {
                    let candidate = (
                        format!("{pasted}{suffix}"),
                        (2 + cursor_cells(rest)?, start + index),
                    );
                    if result
                        .as_ref()
                        .is_some_and(|previous| previous != &candidate)
                    {
                        return None;
                    }
                    result = Some(candidate);
                    row_offset = Some(position);
                } else if rest.starts_with(visible) {
                    prefix = Some(&pasted[..position + visible.len()]);
                }
            } else if let Some(after) = rest.strip_prefix(visible) {
                row_offset = Some(position);
                let base = position + visible.len();
                let spaces = after.bytes().take_while(|b| *b == b' ').count();
                // Word wrapping can omit the separator space entirely.
                for count in 0..=spaces {
                    // Never infer unknown draft rows after the paste ends.
                    if base + count < pasted.len() {
                        next.push(base + count);
                    }
                }
            }
        }
        if check_wrap_spaces
            && index > 0
            && let Some(offset) = row_offset
        {
            let (column, character) = visible.char_indices().find(|(_, ch)| *ch != ' ')?;
            let through = column + character.len_utf8();
            // Only construct a checkpoint inside the originally pasted text.
            if offset + through <= pasted.len() {
                checkpoints.push((
                    offset + through,
                    (2 + cursor_cells(&visible[..through])?, start + index),
                ));
            }
        }
        next.sort_unstable();
        next.dedup();
        offsets = next;
    }
    let input = result
        .as_ref()
        .map(|(input, _)| input.as_str())
        .or(prefix)?;
    let flattened = format!(
        "{}\n{glyph} {}\n{}",
        lines[..start].join("\n"),
        input,
        lines[start + region.len()..].join("\n")
    );
    // Preserve the ordinary dialog and placeholder checks after matching.
    exact_composer_input(agent, &flattened)
        .filter(|observed| composer_holds(agent, observed, input))
        .map(|input| match result {
            Some((_, end)) => Match::Complete(WrappedLayout {
                input,
                ruled: matching_rules(&lines, start, region.len()),
                end,
                checkpoints,
            }),
            None => Match::Prefix,
        })
}

#[cfg(test)]
mod tests {
    use super::{cursor_cells, observed_input as input};
    use pretty_assertions::assert_eq;

    #[test]
    fn cleanup_rejects_blank_rows_styled_suggestions_and_dialogs() {
        for body in [
            "❯ pasted\n  ",
            "❯ \x1b[2mpasted\n  hint\x1b[22m",
            "❯ pasted\n  text\n  ",
        ] {
            let pane = format!("────────────────────\n{body}\n────────────────────\n  status");
            assert_eq!(input("claude", &pane), None);
        }
        let dialog = "› pasted\n  text\n\n  enter to confirm";
        assert_eq!(input("codex", dialog), None);
    }

    #[test]
    fn cursor_cells_count_wide_characters_and_refuse_uncountable_ones() {
        assert_eq!(cursor_cells("ab 寬"), Some(5));
        for uncountable in ["", "e\u{301}", "a\tb", "a\u{200d}b"] {
            assert_eq!(cursor_cells(uncountable), None, "{uncountable:?}");
        }
    }

    #[test]
    fn cleanup_keeps_codex_spaces_at_wrap_boundaries() {
        let pane = "› pasted \n  text\n\n  status";
        assert_eq!(input("codex", pane).as_deref(), Some("pasted text"));
    }
}
