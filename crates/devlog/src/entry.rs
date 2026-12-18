//! Entry rendering and newest-first insertion.
//!
//! The section labels are rendered as real `###` headings rather than bold
//! text. `MD036` ("emphasis used instead of a heading") is enabled in this
//! workspace's Markdown lint baseline, so a bold label fails the docs lane;
//! encoding that here is the difference between a CLI that produces
//! lint-clean entries and one that hands the author a broken file.

use std::fmt::Write as _;

use crate::model::{Devlog, DevlogError, EntryDate, Month};

/// The section labels an entry carries, in render order.
pub const SECTIONS: [&str; 5] = ["Result", "Why / context", "Evidence", "Links", "Follow-ups"];

/// The section labels an entry must carry.
///
/// `Links` is deliberately absent. It was required in the first cut of this
/// crate, inferred from a backfill whose entries were written in one pass and
/// all carried links. Measured against the logs that already existed across the
/// organization, that inference was wrong: of 483 hand-written entries, 60 have
/// no `Links` section, because the author had nothing worth linking. A required
/// section that real authors routinely and correctly omit is a wrong
/// requirement, not a widespread defect.
///
/// `Follow-ups` has always been optional for the same reason.
pub const REQUIRED_SECTIONS: [&str; 3] = ["Result", "Why / context", "Evidence"];

/// Whether `label` must appear in every entry.
pub fn is_required_section(label: &str) -> bool {
    REQUIRED_SECTIONS.contains(&label)
}

/// Whether an entry's `Evidence` section carries no evidence item under the
/// strict Evidence contract.
///
/// [`Entry::render`] emits a `TODO` bullet for an empty required section as a
/// visible gap marker. Two of those placeholders reached the v1.46.4 release
/// fold because nothing refused them (#4322); `fragments::load` refuses such a
/// fragment wherever fragments are read, before it can merge or fold. Month
/// history is immutable and is not re-checked: corrections for it are new
/// entries.
///
/// The contract is deliberately strict so one rule decides every shape and no
/// enumeration of scanner corner cases is needed. An Evidence item is:
///
/// - a top-level line: `- ` (dash and space) at column 0. Nested-list detail,
///   blockquoted bullets, ordered markers, star and plus markers, and
///   indented bullets are not evidence items;
/// - its remaining text, after complete same-line HTML comments (`<!-- ...`
///   `-->`, opener and closer both on the line) are removed, is non-empty and
///   is not exactly a placeholder token — `TODO`, `TBD`, `n/a`, `-`, or `>`,
///   case-insensitive;
/// - text after an unterminated `<!--` on the same line is the start of a
///   multi-line comment and does not count, so a bullet whose visible text is
///   only a dangling comment opener reads as empty; a stray `-->` without an
///   opener is literal text and stays.
///
/// Only structural (non-fenced) `### ` headings move the section scan, and
/// fenced lines inside the section never carry evidence items. Everything
/// else under `### Evidence` — nested lists, quotes, fenced blocks,
/// multi-line comments, inline-code tricks — is ignored. A multi-line comment
/// block, an `<!--` opener whose `-->` closer appears on a later structural
/// line, hides the lines it spans: an interior line carries no item and moves
/// no heading. An opener whose closer never appears is the dangling shape
/// above and hides nothing beyond its own line. The section carries no
/// evidence item when no line qualifies, and the fragment is refused with the
/// format named in the error. Every shape is a row of the table-driven
/// integration tests (`evidence_shape_*`), each exercised in both `check`
/// and `fold`.
pub(crate) fn evidence_is_placeholder(text: &str) -> bool {
    // Section headings inside a fenced block are prose, so the scan honors
    // the same structural mask `check_contents` uses. Fenced lines never
    // carry evidence items under the strict contract.
    let mask = crate::model::structural_line_mask(text.lines());
    // A complete multi-line comment block hides the lines it spans
    // (generation-6 F1): blank them before the section scan so an interior
    // "- " line cannot count as an item or move a heading.
    let visible = blank_cross_line_comment_lines(text, &mask);
    let mut in_evidence = false;
    let mut items = 0;
    for (index, line) in visible.iter().enumerate() {
        if !mask[index] {
            continue;
        }
        if let Some(label) = line.strip_prefix("### ") {
            in_evidence = label.trim() == "Evidence";
            continue;
        }
        if !in_evidence {
            continue;
        }
        if let Some(rest) = line.strip_prefix("- ") {
            let stripped = strip_inline_comments(rest);
            let rest = stripped.trim();
            if !rest.is_empty() && !is_placeholder_token(rest) {
                items += 1;
            }
        }
    }
    items == 0
}

/// The placeholder tokens a strict-contract Evidence item must not be exactly.
const PLACEHOLDER_TOKENS: [&str; 5] = ["TODO", "TBD", "N/A", "-", ">"];

/// Whether `text` is exactly one of [`PLACEHOLDER_TOKENS`], case-insensitively.
fn is_placeholder_token(text: &str) -> bool {
    PLACEHOLDER_TOKENS
        .iter()
        .any(|token| text.eq_ignore_ascii_case(token))
}

/// Remove every complete same-line HTML comment from `text`.
///
/// A comment opens at `<!--` and closes at the first `-->`. Text after an
/// unterminated `<!--` is the start of a multi-line comment and does not
/// render on this line, so it is dropped too: a bullet whose visible text is
/// only a dangling comment opener reads as empty. A stray `-->` without an
/// opener is literal text and stays.
fn strip_inline_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("<!--") {
        out.push_str(&rest[..start]);
        match rest[start + "<!--".len()..].find("-->") {
            Some(end) => {
                rest = &rest[start + "<!--".len() + end + "-->".len()..];
            }
            // Unterminated: the rest of the line is comment start.
            None => return out,
        }
    }
    out.push_str(rest);
    out
}

/// Blank the lines hidden by complete multi-line HTML comment blocks.
///
/// The Evidence scan must not count a `- ` line that lives inside comment
/// markup (generation-6 F1): an `<!--` opener and a `-->` closer on different
/// structural lines open and close one block, and the lines the block spans
/// are comment content. Delimiters pair on structural lines only — the same
/// mask `check_contents` uses — so a fence quoting delimiters as an example
/// opens and closes nothing. An opener with no closer on any later
/// structural line is the accepted dangling shape: [`strip_inline_comments`]
/// swallows only the rest of its own line and it hides nothing beyond that
/// line.
///
/// Same-line complete comments are left in place for
/// [`strip_inline_comments`] so the documented line-local behavior is
/// untouched; the opener line keeps its visible prefix and the closer line
/// keeps its text after `-->`. That remainder is rescanned in place from the
/// not-in-comment state (generation 8), so a second complete block opening
/// on the closer line hides the lines it spans too.
fn blank_cross_line_comment_lines(text: &str, mask: &[bool]) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut visible: Vec<String> = lines.iter().map(|line| (*line).to_string()).collect();
    let mut at = 0usize;
    // The first unprocessed column of the current line: zero on a fresh
    // line, the end of the consumed "-->" while a closer line's remainder
    // is rescanned in place.
    let mut col = 0usize;
    while at < lines.len() {
        if !mask[at] {
            at += 1;
            col = 0;
            continue;
        }
        // Walk the line's unprocessed openers, skipping complete same-line
        // comments; the first opener without a same-line closer is the
        // block opener.
        let line = lines[at];
        let mut cursor = col;
        let mut opener: Option<usize> = None;
        while let Some(rel) = line[cursor..].find("<!--") {
            let open = cursor + rel;
            let after = open + "<!--".len();
            match line[after..].find("-->") {
                Some(rel) => cursor = after + rel + "-->".len(),
                None => {
                    opener = Some(open);
                    break;
                }
            }
        }
        let Some(open) = opener else {
            at += 1;
            col = 0;
            continue;
        };
        // Pair the opener with the first closer on a later structural line.
        let mut close: Option<(usize, usize)> = None;
        let mut scan = at + 1;
        while scan < lines.len() {
            if mask[scan]
                && let Some(pos) = lines[scan].find("-->")
            {
                close = Some((scan, pos));
                break;
            }
            scan += 1;
        }
        let Some((close_line, close_pos)) = close else {
            // Dangling opener: the line-local rule already covers it.
            at += 1;
            col = 0;
            continue;
        };
        visible[at] = line[..open].to_string();
        for mid in at + 1..close_line {
            if mask[mid] {
                visible[mid].clear();
            }
        }
        // The closer line keeps its text after "-->", and scanning resumes
        // at that text on the same line (generation 8): a second complete
        // block may open in the remainder and hide its own interior lines.
        visible[close_line] = lines[close_line][close_pos + "-->".len()..].to_string();
        at = close_line;
        col = close_pos + "-->".len();
    }
    visible
}

/// A single devlog entry before it is rendered.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Entry {
    pub date: Option<EntryDate>,
    pub title: String,
    pub result: Vec<String>,
    pub why: Vec<String>,
    pub evidence: Vec<String>,
    pub links: Vec<String>,
    pub follow_ups: Vec<String>,
}

impl Entry {
    /// Render the entry body, starting at its `## YYYY-MM-DD - title` heading
    /// and ending with a single trailing newline.
    ///
    /// `Links` and `Follow-ups` are optional and are omitted when they have no
    /// bullets. The three sections in `REQUIRED_SECTIONS` always render, with a
    /// `TODO` bullet when empty, because an entry missing one of them is the
    /// shape `check` reports.
    pub fn render(&self, date: EntryDate) -> String {
        let mut out = String::new();
        // Writing into a String is infallible; the `_ =` keeps the lint quiet
        // without introducing an unwrap that could read as a real failure path.
        _ = writeln!(out, "## {date} - {}", self.title.trim());

        let sections: [(&str, &Vec<String>); 5] = [
            ("Result", &self.result),
            ("Why / context", &self.why),
            ("Evidence", &self.evidence),
            ("Links", &self.links),
            ("Follow-ups", &self.follow_ups),
        ];

        for (label, bullets) in sections {
            // An optional section with nothing in it is omitted rather than
            // rendered as a TODO: a placeholder the author chose not to fill is
            // noise in a log that exists to be read later. Required sections
            // still render their TODO, because a missing one is a real gap and
            // `check` reports it.
            if bullets.is_empty() && !is_required_section(label) {
                continue;
            }
            _ = writeln!(out);
            _ = writeln!(out, "### {label}");
            _ = writeln!(out);
            if bullets.is_empty() {
                _ = writeln!(out, "{}", render_bullet("TODO"));
            } else {
                for bullet in bullets {
                    _ = writeln!(out, "{}", render_bullet(bullet));
                }
            }
        }

        out
    }
}

/// The outcome of inserting an entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Insertion {
    pub month: Month,
    pub date: EntryDate,
    /// True when the month file did not exist and was created.
    pub created_month_file: bool,
}

/// Insert `entry` at the top of its month file, creating the file with its
/// heading when absent.
///
/// Newest-first is positional, not sorted: the entry goes immediately below
/// the `# Development log - YYYY-MM` heading. An author back-dating an entry
/// is inserting where they asked to, and `check` reports the ordering rather
/// than this function silently re-sorting someone's file.
pub fn insert(devlog: &Devlog, entry: &Entry, date: EntryDate) -> Result<Insertion, DevlogError> {
    let month = date.month();
    let path = devlog.month_path(month);
    let heading = month.heading();
    let rendered = entry.render(date);

    let (existing, created) = match std::fs::read_to_string(&path) {
        Ok(contents) => (contents, false),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => (format!("{heading}\n"), true),
        Err(source) => {
            return Err(DevlogError::Io {
                path: path.clone(),
                source,
            });
        }
    };

    // Refuse before touching a file git could not merge. Inserting here would
    // stack a new entry on top of an unresolved conflict and make the result
    // look like ordinary content, which is harder to notice than the conflict
    // it buried.
    if let Some(line) = crate::model::first_conflict_marker(&existing) {
        return Err(DevlogError::ConflictMarkers {
            path: path.clone(),
            line,
        });
    }

    let mut lines = existing.lines();
    let first = lines.next().unwrap_or_default();
    if first.trim() != heading {
        return Err(DevlogError::MissingHeading {
            path: path.clone(),
            expected: heading,
        });
    }

    let rest = existing
        .split_once('\n')
        .map(|(_, rest)| rest)
        .unwrap_or("")
        .trim_start_matches('\n');

    let mut updated = String::with_capacity(existing.len() + rendered.len() + 2);
    updated.push_str(first);
    updated.push('\n');
    updated.push('\n');
    updated.push_str(&rendered);
    if !rest.is_empty() {
        updated.push('\n');
        updated.push_str(rest);
    }

    std::fs::write(&path, updated).map_err(|source| DevlogError::Io {
        path: path.clone(),
        source,
    })?;

    Ok(Insertion {
        month,
        date,
        created_month_file: created,
    })
}

/// Column at which bullet text wraps.
///
/// The workspace Markdown lint caps lines at 140 characters (`MD013`), and the
/// existing entries wrap well inside that. Emitting unwrapped bullets would
/// make every generated entry fail the docs lane, which defeats the purpose of
/// generating them.
const WRAP_COLUMN: usize = 79;

/// Render one bullet as `- text` with two-space continuation lines, wrapped at
/// [`WRAP_COLUMN`].
///
/// Wrapping is whitespace-only: a single token longer than the budget (a long
/// URL, say) is emitted intact and allowed to overrun rather than being broken
/// into something that no longer resolves.
///
/// [`autolink`] runs first, so the angle brackets it may add are counted
/// against the budget rather than pushing the line past it afterwards.
fn render_bullet(text: &str) -> String {
    let text = autolink(text);
    let mut lines: Vec<String> = Vec::new();
    // The first line carries the list marker; every wrapped line that follows
    // is indented to align under it, which is the only continuation form.
    let mut current = String::from("- ");
    let mut has_word = false;

    for word in text.split_whitespace() {
        if has_word && current.chars().count() + 1 + word.chars().count() > WRAP_COLUMN {
            lines.push(current);
            current = format!("  {word}");
            has_word = true;
            continue;
        }
        if has_word {
            current.push(' ');
        }
        current.push_str(word);
        has_word = true;
    }
    lines.push(current);
    lines.join("\n")
}

/// Wrap every bare URL in `text` in angle brackets.
///
/// `MD034` ("bare URL used") is enabled in this workspace's Markdown lint
/// baseline alongside the `MD036` rule that decided the section headings, so a
/// bare URL in a generated entry blocks the commit of the file the CLI just
/// wrote. This is the same class of defect and belongs in the same place: the
/// renderer, not the caller.
///
/// The scan is over the whole bullet rather than over whitespace-delimited
/// words, because the two contexts that must be preserved do not respect word
/// boundaries. Across the 1385 entries in the organization's logs a URL scheme
/// is preceded by `](` 1220 times (an inline link target), by `<` 454 times
/// (already an autolink), by a backtick 39 times (a code span) and by
/// whitespace 74 times — and only that last form is what `MD034` rejects. A
/// URL inside a code span is exempt from `MD034` already, and wrapping it
/// would change the command the entry is quoting, so a span is copied through
/// whole.
///
/// `MD034` also covers bare email addresses. One appears in those 1385
/// entries, and deciding whether a word is an address is guesswork in a way
/// that matching a scheme is not, so an address is left as written.
fn autolink(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    // Everything before `copied` is already in `out`; the scan emits slices
    // rather than bytes so multi-byte characters pass through intact.
    let mut copied = 0usize;
    let mut at = 0usize;

    while at < bytes.len() {
        match bytes[at] {
            b'`' => {
                let run = backtick_run(bytes, at);
                match code_span_end(bytes, at + run, run) {
                    // A code span, copied through untouched.
                    Some(end) => at = end,
                    // An unmatched run is literal text and opens nothing, so
                    // the scan continues. Treating it as an opener would
                    // silently stop autolinking for the rest of the bullet.
                    None => at += run,
                }
            }
            b'h' => match bare_url_end(text, at) {
                Some(end) => {
                    out.push_str(&text[copied..at]);
                    out.push('<');
                    out.push_str(&text[at..end]);
                    out.push('>');
                    copied = end;
                    at = end;
                }
                None => at += 1,
            },
            // Advancing a byte at a time is safe because every byte matched
            // above is ASCII, and an ASCII byte never occurs inside a
            // multi-byte character.
            _ => at += 1,
        }
    }

    out.push_str(&text[copied..]);
    out
}

/// The length of the run of backticks starting at `at`.
fn backtick_run(bytes: &[u8], at: usize) -> usize {
    bytes[at..].iter().take_while(|byte| **byte == b'`').count()
}

/// Where the code span opened by a run of `run` backticks ends, past its
/// closing run.
///
/// A span closes on a run of exactly the same length, per CommonMark — a
/// longer or shorter run is content. `model.rs` draws the same distinction for
/// fences, for the same reason: counting backticks rather than runs gets
/// ```` ``code`` ```` wrong in both directions.
fn code_span_end(bytes: &[u8], from: usize, run: usize) -> Option<usize> {
    let mut at = from;
    while at < bytes.len() {
        if bytes[at] != b'`' {
            at += 1;
            continue;
        }
        let closing = backtick_run(bytes, at);
        if closing == run {
            return Some(at + closing);
        }
        at += closing;
    }
    None
}

/// Trailing characters that end a sentence rather than a URL.
///
/// `rumdl fmt` ends a URL before each of these and leaves it outside the
/// brackets, and so does this. That is a statement about this set, not a claim
/// of parity with the formatter: `rumdl` also ends a URL at a quote character,
/// which this does not, so the two disagree on a quoted URL.
const SENTENCE_PUNCTUATION: [char; 7] = ['.', ',', ';', ':', '!', '?', ']'];

/// Where the bare URL starting at `at` ends, or `None` when there is not one
/// there to wrap.
///
/// A URL that is already part of a link is left alone, whichever half of the
/// link it is. Those forms carry 1674 of the 1787 URLs in the existing logs,
/// and rewriting one is worse than leaving a bare URL bare: a bare URL fails a
/// lint that says so, while a mangled link passes every lint and is simply
/// gone.
///
/// Only `http://` and `https://` are recognized. `MD034` also reports
/// `www.`-style hosts, other schemes and bare email addresses, so this does not
/// make a generated entry unconditionally lint-clean — it covers the forms that
/// actually appear in these logs.
fn bare_url_end(text: &str, at: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let scheme = ["https://", "http://"]
        .into_iter()
        .find(|scheme| text[at..].starts_with(scheme))?;

    if at > 0 {
        let before = bytes[at - 1];
        // `<url>` is already an autolink.
        if before == b'<' {
            return None;
        }
        // `[url](dest)` and `[url][1]` use the URL as the link text. The scan
        // below has no bracket terminator, so wrapping here would run through
        // `](` and swallow the destination, turning a link that every lint
        // accepts into text that is not a link at all.
        if before == b'[' {
            return None;
        }
        // `](url)` is already an inline link target. A bare `(` is not: a
        // parenthesized URL in prose is still bare, and `rumdl` reports it.
        if before == b'(' && at >= 2 && bytes[at - 2] == b']' {
            return None;
        }
    }

    let mut end = at + scheme.len();
    while end < bytes.len()
        && !bytes[end].is_ascii_whitespace()
        && !matches!(bytes[end], b'<' | b'>' | b'`')
    {
        end += 1;
    }

    let mut url = &text[at..end];
    loop {
        url = url.trim_end_matches(SENTENCE_PUNCTUATION);
        // A closing parenthesis ends the URL only when the URL has no opener
        // for it. `rumdl fmt` draws the line in the same place, and it is the
        // line that keeps a Wikipedia-style title whole without swallowing the
        // parenthesis a sentence put around the link.
        if !(url.ends_with(')') && url.matches(')').count() > url.matches('(').count()) {
            break;
        }
        url = &url[..url.len() - 1];
    }

    // A scheme with nothing after it is not a URL worth linking.
    (url.len() > scheme.len()).then(|| at + url.len())
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use crate::model::structural_line_mask;

    use super::blank_cross_line_comment_lines;

    fn visible_lines(text: &str) -> Vec<String> {
        let mask = structural_line_mask(text.lines());
        blank_cross_line_comment_lines(text, &mask)
    }

    // Generation-8 class guard: one-line closer/opener combinations. A stray
    // closer with no opener before it is plain text, a same-line complete
    // comment is skipped by the opener walk, and a dangling opener is the
    // accepted line-local shape, so no combination hides any line: the
    // visible output is the input unchanged.
    #[test]
    fn one_line_closer_opener_combinations_hide_nothing() {
        for input in [
            "-->",
            "--> <!--",
            "--> x <!-- y -->",
            "<!-- a --> <!--",
            "--> <!-- b --> <!--",
        ] {
            assert_eq!(
                visible_lines(input),
                vec![input.to_string()],
                "input {input:?}"
            );
        }
    }

    // Generation 8: the remainder of a closer line is rescanned from the
    // not-in-comment state in place, so a second complete block opening on
    // the closer line hides its interior lines too.
    #[test]
    fn closer_line_remainder_reopens_a_second_block() {
        let text = "<!--\n--> <!--\n- Ran the gate.\n-->";
        assert_eq!(
            visible_lines(text),
            vec![
                String::new(),
                "--> ".to_string(),
                String::new(),
                String::new(),
            ]
        );
    }
}
