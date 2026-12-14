//! Canonical specialist Review Report shape validation for `pr review`.

use super::{SPECIALIST_REPORT_MARKER, schema_err};
use crate::error::ForgeError;
use agent_workflow_primitives::review_specialists::PROVIDER_REVIEW_PLACEHOLDERS;

pub(crate) fn validate_specialist_review_report(body: &str) -> Result<(), ForgeError> {
    const TABLE_HEADER: &str = "| Finding | Severity | Confidence | Evidence | Recommendation |";
    const TABLE_SEPARATOR: &str = "| --- | --- | ---: | --- | --- |";
    let lines = body.lines().map(str::trim).collect::<Vec<_>>();
    let marker_count = body.matches(SPECIALIST_REPORT_MARKER).count();
    let heading_count = lines
        .iter()
        .filter(|line| **line == "## Review Report")
        .count();
    if marker_count != 1 || heading_count != 1 {
        return Err(invalid_specialist_review_report(
            "specialist report requires exactly one v1 marker and one Review Report heading",
        ));
    }

    for field in [
        "- Reviewable:",
        "- Lens:",
        "- Lens verdict:",
        "- Scope:",
        "- Evidence reviewed:",
    ] {
        let values = lines
            .iter()
            .filter_map(|line| line.strip_prefix(field).map(str::trim))
            .collect::<Vec<_>>();
        if values.len() != 1 || values[0].is_empty() {
            return Err(invalid_specialist_review_report(&format!(
                "specialist report requires exactly one non-empty {field} field"
            )));
        }
        // Non-empty is not enough. `review-specialists` used to substitute these
        // exact sentinels for an absent flag, so a report could satisfy the
        // emptiness check and still publish "Reviewable: not provided" under the
        // reviewer's name. The renderer now refuses to emit them for a
        // publication-bound profile; this is the second line for a body from an
        // older binary or built by hand.
        //
        // The list comes from the renderer that produces them, so renaming a
        // placeholder there cannot silently leave this guard matching nothing.
        // The renderer's evidence fallback is not in it: that one joins the
        // input file paths, which has no fixed spelling.
        if PROVIDER_REVIEW_PLACEHOLDERS.contains(&values[0]) {
            return Err(invalid_specialist_review_report(&format!(
                "specialist report {field} field is the renderer's placeholder \
                 ({}); bind the real value before publishing",
                values[0]
            )));
        }
    }

    let verdict = lines
        .iter()
        .find_map(|line| line.strip_prefix("- Lens verdict:").map(str::trim))
        .unwrap_or_default();
    if !matches!(verdict, "pass" | "findings" | "blocked" | "follow-up-pass") {
        return Err(invalid_specialist_review_report(
            "specialist report lens verdict must be pass, findings, blocked, or follow-up-pass",
        ));
    }

    let Some(header_index) = lines.iter().position(|line| *line == TABLE_HEADER) else {
        return Err(invalid_specialist_review_report(
            "specialist report requires the canonical findings table header",
        ));
    };
    let rows = lines
        .iter()
        .skip(header_index + 2)
        .take_while(|line| !line.is_empty())
        .copied()
        .collect::<Vec<_>>();
    if lines.get(header_index + 1).copied() != Some(TABLE_SEPARATOR)
        || rows.is_empty()
        || rows
            .iter()
            .any(|row| markdown_table_cell_count(row) != Some(5))
    {
        return Err(invalid_specialist_review_report(
            "specialist report requires the canonical table separator and finding rows with exactly five cells",
        ));
    }
    Ok(())
}

fn markdown_table_cell_count(row: &str) -> Option<usize> {
    if !row.starts_with('|') || !row.ends_with('|') {
        return None;
    }
    let bytes = row.as_bytes();
    let mut separators = 0usize;
    for (index, byte) in bytes.iter().enumerate() {
        if *byte != b'|' {
            continue;
        }
        let mut backslashes = 0usize;
        let mut cursor = index;
        while cursor > 0 && bytes[cursor - 1] == b'\\' {
            backslashes += 1;
            cursor -= 1;
        }
        if backslashes.is_multiple_of(2) {
            separators += 1;
        }
    }
    separators.checked_sub(1)
}

pub(super) fn invalid_specialist_review_report(message: &str) -> ForgeError {
    ForgeError::validation(
        schema_err(),
        "invalid_specialist_review_report",
        message,
        None,
    )
}
