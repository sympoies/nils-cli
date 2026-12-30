use serde::{Deserialize, Serialize};

use super::{ForgeError, refusal};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Declaration {
    pub repository: String,
    pub commit: String,
    pub mappings: Vec<Mapping>,
    pub adaptations: Vec<String>,
    #[serde(default)]
    pub additions: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    pub destination: String,
    pub source: String,
}

struct Problem {
    cause: String,
    line: Option<String>,
}

fn problem(cause: &str, line: Option<&str>) -> Problem {
    Problem {
        cause: cause.to_owned(),
        line: line.map(super::super::quoted_line),
    }
}

/// A backslash is admitted only as a systemd-style `\xHH` escape, kept in
/// its literal form so it stays distinct from the decoded byte and from a
/// `/` separator. Escapes decoding to a separator, backslash, dot, control,
/// whitespace, quote or pipe are ambiguous and rejected.
fn valid_escape(bytes: &[u8], index: usize) -> bool {
    let decoded = match bytes.get(index + 1..index + 4) {
        Some([b'x', hi, lo]) if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit() => {
            u8::from_str_radix(std::str::from_utf8(&[*hi, *lo]).unwrap_or(""), 16)
                .unwrap_or(u8::MAX)
        }
        _ => return false,
    };
    !decoded.is_ascii_whitespace()
        && !decoded.is_ascii_control()
        && !matches!(decoded, b'"' | b'|' | b'\\' | b'/' | b'.')
}

pub(crate) fn valid_path(path: &str) -> bool {
    !path.is_empty()
        && path.is_ascii()
        && !path
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'"' | b'|'))
        && path.split('/').all(|p| !matches!(p, "" | "." | ".."))
        && path
            .bytes()
            .enumerate()
            .all(|(index, b)| b != b'\\' || valid_escape(path.as_bytes(), index))
}

fn prefix(path: &str) -> bool {
    path.strip_suffix('/').is_some_and(valid_path)
}

fn empty_destination_line(text: &str, index: usize) -> Option<&str> {
    let (mappings, _) = text
        .match_indices("\"mappings\"")
        .find(|(offset, marker)| {
            text[offset + marker.len()..]
                .trim_start()
                .strip_prefix(':')
                .is_some_and(|tail| tail.trim_start().starts_with('['))
        })?;
    let array = mappings + text[mappings..].find('[')? + 1;
    let mut offset = array;
    for current in 0..=index {
        offset += text[offset..].len() - text[offset..].trim_start().len();
        let mut stream = serde_json::Deserializer::from_str(&text[offset..]).into_iter::<Mapping>();
        stream.next()?.ok()?;
        let end = offset + stream.byte_offset();
        if current == index {
            let field = offset + text[offset..end].find("\"destination\"")?;
            let colon = field + text[field..end].find(':')? + 1;
            let value = colon + text[colon..end].len() - text[colon..end].trim_start().len();
            return text
                .lines()
                .nth(text[..value].bytes().filter(|b| *b == b'\n').count());
        }
        offset = end + text[end..].find(',')? + 1;
    }
    None
}

/// Headings in examples cannot activate the mode. The section itself may use
/// one JSON code fence; duplicate sections and trailing prose fail closed.
pub(crate) fn parse(body: &str) -> Result<Option<Declaration>, ForgeError> {
    let Some(section) = section(body)? else {
        return Ok(None);
    };
    parse_section(&section).map(Some).map_err(diagnostic)
}

fn diagnostic(problem: Problem) -> ForgeError {
    let location = problem
        .line
        .map(|line| format!("Offending line: {line}\n"))
        .unwrap_or_default();
    let recovery = format!(
        "{}\n{location}Use one ## Provenance import section with repository owner/name, a full commit SHA, non-overlapping directory mappings and exact adaptation/addition paths. See crates/forge-cli/docs/specs/test-change-admission-v1.md#provenance-imports. Example:\n```json\n{{\"repository\":\"owner/repo\",\"commit\":\"0123456789012345678901234567890123456789\",\"mappings\":[{{\"destination\":\"vendor/\",\"source\":\"\"}}],\"adaptations\":[]}}\n```",
        problem.cause
    );
    refusal(
        "provenance_import_invalid",
        &format!("invalid ## Provenance import declaration\n{recovery}"),
        &recovery,
    )
}

fn section(body: &str) -> Result<Option<Vec<&str>>, ForgeError> {
    let mut active = false;
    let mut found = false;
    let mut fence = None;
    let mut lines = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if fence.is_none() && line.starts_with("## ") {
            active = trimmed == "## Provenance import";
            if active {
                if found {
                    return Err(diagnostic(problem(
                        "Duplicate provenance section.",
                        Some(line),
                    )));
                }
                found = true;
            }
            continue;
        }
        if active {
            lines.push(line);
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            let marker = &trimmed[..3];
            if fence == Some(marker) {
                fence = None;
            } else if fence.is_none() {
                fence = Some(marker);
            }
        }
    }
    Ok(found.then_some(lines))
}

fn parse_section(lines: &[&str]) -> Result<Declaration, Problem> {
    let section = lines.join("\n");
    let mut text = section.trim();
    if let Some(rest) = text
        .strip_prefix("```json\n")
        .or_else(|| text.strip_prefix("```\n"))
    {
        text = rest
            .strip_suffix("```")
            .ok_or_else(|| {
                let line = rest
                    .split_once("```")
                    .and_then(|(_, tail)| tail.lines().find(|line| !line.trim().is_empty()));
                problem(
                    if line.is_some() {
                        "Text follows the closing JSON fence."
                    } else {
                        "The JSON fence is not closed."
                    },
                    line,
                )
            })?
            .trim();
    }
    let d: Declaration = serde_json::from_str(text).map_err(|error| {
        let line = text.lines().nth(error.line().saturating_sub(1));
        problem(
            &format!(
                "Invalid JSON declaration: {}",
                super::super::quoted_line(&error.to_string())
            ),
            line,
        )
    })?;
    let field = |name: &str, cause: &str| {
        let marker = format!("\"{name}\"");
        problem(
            cause,
            lines.iter().copied().find(|line| line.contains(&marker)),
        )
    };
    let repo: Vec<_> = d.repository.split('/').collect();
    let repo_part = |p: &&str| {
        !p.is_empty()
            && !matches!(*p, "." | "..")
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    };
    if repo.len() != 2 || !repo.iter().all(repo_part) {
        return Err(field("repository", "Repository must be owner/name."));
    }
    if !super::super::super::valid_sha(&d.commit) {
        return Err(field("commit", "Commit must be a full commit SHA."));
    }
    if d.mappings.is_empty() {
        return Err(field("mappings", "At least one mapping is required."));
    }
    if let Some((index, mapping)) = d
        .mappings
        .iter()
        .enumerate()
        .find(|(_, m)| !prefix(&m.destination) || (!m.source.is_empty() && !prefix(&m.source)))
    {
        let value = if !prefix(&mapping.destination) {
            &mapping.destination
        } else {
            &mapping.source
        };
        return Err(problem(
            "Mappings must contain valid directory prefixes.",
            if value.is_empty() {
                empty_destination_line(text, index)
            } else {
                lines
                    .iter()
                    .copied()
                    .find(|line| line.contains(&format!("\"{value}\"")))
            },
        ));
    }
    if let Some(path) = d.adaptations.iter().find(|p| !valid_path(p)) {
        return Err(problem(
            "Adaptations must be exact relative paths.",
            lines
                .iter()
                .copied()
                .find(|line| line.contains(&format!("\"{path}\""))),
        ));
    }
    if let Some(path) = d.additions.iter().find(|p| {
        !valid_path(p)
            || d.adaptations.contains(p)
            || !d.mappings.iter().any(|m| p.starts_with(&m.destination))
    }) {
        return Err(problem(
            "Additions must be mapped relative paths, disjoint from adaptations.",
            lines
                .iter()
                .copied()
                .find(|line| line.contains(&format!("\"{path}\""))),
        ));
    }
    for (i, mapping) in d.mappings.iter().enumerate() {
        if let Some(overlap) = d.mappings.iter().skip(i + 1).find(|m| {
            m.destination.starts_with(&mapping.destination)
                || mapping.destination.starts_with(&m.destination)
        }) {
            return Err(problem(
                "Mapping destinations must not overlap.",
                lines
                    .iter()
                    .copied()
                    .find(|line| line.contains(&format!("\"{}\"", overlap.destination))),
            ));
        }
    }
    let unique: std::collections::BTreeSet<_> = d.adaptations.iter().collect();
    let additions: std::collections::BTreeSet<_> = d.additions.iter().collect();
    if unique.len() != d.adaptations.len() {
        let mut seen = std::collections::BTreeSet::new();
        let duplicate = d
            .adaptations
            .iter()
            .find(|path| !seen.insert(*path))
            .unwrap();
        return Err(problem(
            "Adaptations must not contain duplicates.",
            lines
                .iter()
                .copied()
                .rev()
                .find(|line| line.contains(&format!("\"{duplicate}\""))),
        ));
    }
    if additions.len() != d.additions.len() {
        let mut seen = std::collections::BTreeSet::new();
        let duplicate = d.additions.iter().find(|path| !seen.insert(*path)).unwrap();
        return Err(problem(
            "Additions must not contain duplicates.",
            lines
                .iter()
                .copied()
                .rev()
                .find(|line| line.contains(&format!("\"{duplicate}\""))),
        ));
    }
    Ok(d)
}
