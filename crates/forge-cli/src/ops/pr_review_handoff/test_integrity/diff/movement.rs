//! Pair occurrences at their existing identity first, then require a unique
//! complete signature on each side. Never consume a surviving sibling twice.
use super::body::Source;
use super::evidence::{Image, Inspection};
use super::{Counts, Language, removed, signals, test_path};
use std::collections::{BTreeMap, BTreeSet};

struct Candidate<'a> {
    path: &'a str,
    key: &'a str,
    line: usize,
    lines: std::ops::Range<usize>,
    collected: bool,
    possible: bool,
    place: String,
}

fn unmatched<'a>(
    side: &'a BTreeMap<String, Image>,
    opposite: &BTreeMap<String, Image>,
) -> BTreeMap<(Language, String), Vec<Candidate<'a>>> {
    let mut groups: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for (path, image) in side {
        let mut retained = Counts::new();
        if let Some(other) = opposite.get(path) {
            for case in &other.cases {
                retained.insert(case.key.clone(), case.occurrence);
            }
        }
        // A duplicate scoped key cannot identify which occurrence survived.
        let duplicates = image
            .cases
            .iter()
            .filter(|case| case.occurrence > 1)
            .map(|case| case.key.as_str())
            .collect::<BTreeSet<_>>();
        let source = Source::new(image);
        let total = image.source.lines().count();
        for (index, case) in image.cases.iter().enumerate() {
            if duplicates.contains(case.key.as_str())
                || case.occurrence <= retained.get(&case.key).copied().unwrap_or(0)
            {
                continue;
            }
            let limit = image
                .cases
                .get(index + 1)
                .map_or(total, |next| next.line - 1);
            if let Some(body) = source.body(case, limit) {
                groups
                    .entry((image.language, body.signature))
                    .or_default()
                    .push(Candidate {
                        path,
                        key: &case.key,
                        line: case.line,
                        lines: body.start..body.end,
                        collected: body.collected && collected(path, image.language),
                        possible: body.possible,
                        place: body.place,
                    });
            }
        }
    }
    groups
}

/// Pytest collects only these file names unless a project configures others.
pub(super) fn collected(path: &str, language: Language) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    language != Language::Python || name.starts_with("test_") || name.ends_with("_test.py")
}

fn assertions(image: Option<&Image>, path: &str, excluded: &BTreeSet<usize>) -> Counts {
    image.map_or_else(Counts::new, |image| {
        let lines = image
            .source
            .lines()
            .enumerate()
            .filter_map(|(i, text)| (!excluded.contains(&i)).then_some(text));
        signals(lines, image.language, test_path(path)).1
    })
}

pub(super) fn reconcile(inspection: &mut Inspection) {
    let old = unmatched(&inspection.before, &inspection.after);
    let new = unmatched(&inspection.after, &inspection.before);
    let mut outgoing = BTreeMap::<&str, BTreeSet<usize>>::new();
    let mut incoming = BTreeMap::<&str, BTreeSet<usize>>::new();
    let mut counts = BTreeMap::new();
    for (signature, sources) in &old {
        let ([source], Some([target])) =
            (sources.as_slice(), new.get(signature).map(Vec::as_slice))
        else {
            continue;
        };
        if target
            .path
            .split('/')
            .any(|s| matches!(s, "disabled" | "skipped"))
            || (test_path(source.path) && !test_path(target.path) && signature.0 != Language::Rust)
            || (signature.0 == Language::Go && !target.path.ends_with("_test.go"))
            || (source.possible
                && !target.collected
                && (source.path != target.path || source.place != target.place))
        {
            continue;
        }
        inspection
            .moved
            .entry(target.path.into())
            .or_default()
            .insert(target.line);
        outgoing
            .entry(source.path)
            .or_default()
            .extend(source.lines.clone());
        incoming
            .entry(target.path)
            .or_default()
            .extend(target.lines.clone());
        *counts.entry((source.path, source.key)).or_insert(0usize) += 1;
    }
    let empty = BTreeSet::new();
    inspection.findings.retain(|finding| {
        let path = finding.path.as_str();
        let original = inspection.renames.get(path).map_or(path, String::as_str);
        let Some(lines) = outgoing.get(original) else {
            return true;
        };
        let before = &inspection.before[original];
        if let Some(key) = finding.kind.strip_prefix("deleted-test:") {
            let occurrences =
                |image: &Image| image.cases.iter().filter(|case| case.key == key).count();
            let lost = occurrences(before)
                .saturating_sub(inspection.after.get(path).map_or(0, occurrences));
            return counts.get(&(original, key)).copied().unwrap_or(0) < lost;
        }
        if finding.kind == "deleted-test" {
            return before
                .cases
                .iter()
                .any(|case| !lines.contains(&(case.line - 1)))
                || !assertions(Some(before), original, lines).is_empty();
        }
        if finding.kind == "assertion-change" {
            return removed(
                &assertions(Some(before), original, lines),
                &assertions(
                    inspection.after.get(path),
                    path,
                    incoming.get(path).unwrap_or(&empty),
                ),
            );
        }
        true
    });
}
