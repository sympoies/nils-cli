//! Local script checks for one title or body. Preserve original line numbers.
use crate::config::Language;
use nils_common::markdown::fence_marker;
use unicode_script::{Script, UnicodeScript};

/// Report the first conflicting line, including for a field-wide Han minority.
pub fn offending_line(language: Language, text: &str) -> Option<usize> {
    if language == Language::Any {
        return None;
    }
    let mut fence = None;
    let mut han = 0usize;
    let mut other = 0usize;
    let mut first_other = None;
    for (index, line) in text.lines().enumerate() {
        if let Some((marker, width)) = fence_marker(line) {
            match fence {
                None => fence = Some((marker, width)),
                Some((open, length)) if marker == open && width >= length => fence = None,
                _ => {}
            }
            continue;
        }
        if fence.is_some() || line.trim_start().starts_with('>') {
            continue;
        }
        for ch in line.chars() {
            let script = ch.script();
            if language == Language::English {
                if matches!(
                    script,
                    Script::Han | Script::Hiragana | Script::Katakana | Script::Hangul
                ) {
                    return Some(index + 1);
                }
            } else if ch.is_alphabetic() {
                if script == Script::Han {
                    han += 1;
                } else {
                    other += 1;
                    first_other.get_or_insert(index + 1);
                }
            }
        }
    }
    if han > other { None } else { first_other }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn english_checks_inline_and_final_lines_but_skips_fences_and_logs() {
        for sample in ["漢", "あ", "カ", "한", "𠀀", "`例`"] {
            assert_eq!(offending_line(Language::English, sample), Some(1));
        }
        let excluded = "  > 日誌\n````text\n漢\n```\n漢\n````\n~~~\n한\n~~~";
        assert_eq!(offending_line(Language::English, excluded), None);
        assert_eq!(
            offending_line(Language::English, &format!("{excluded}\r\n末")),
            Some(10)
        );
    }

    #[test]
    fn han_requires_a_strict_majority_across_eligible_letters() {
        for sample in [
            "中文a",
            "!!!123",
            "> ignored\n~~~\nonly code\n~~~",
            "文\n字a",
        ] {
            assert_eq!(offending_line(Language::Han, sample), None);
        }
        for sample in ["文\na", "文\nabc", "文\nかな"] {
            assert_eq!(offending_line(Language::Han, sample), Some(2));
        }
    }
}
