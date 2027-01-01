//! Advisory matches only. The comparison has already decided all findings.
use super::evidence::{Form, Inspection};
use super::{Language, body::Source};
use serde::Serialize;

#[derive(Clone, Copy, Serialize)]
pub(crate) struct Location<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub line: usize,
    #[serde(skip)]
    language: Language,
}

#[derive(Serialize)]
pub(crate) struct Addition<'a> {
    #[serde(flatten)]
    pub test: Location<'a>,
    pub nearest: Option<Location<'a>>,
}

fn scope(name: &str) -> &str {
    name.rsplit_once("::").map_or("", |(scope, _)| scope)
}

pub(crate) fn new_tests(inspection: &Inspection) -> Vec<Addition<'_>> {
    let mut existing = Vec::new();
    let mut additions = Vec::new();
    for (path, image) in &inspection.after {
        let original = inspection.before.get(path);
        let source = Source::new(image);
        for (i, case) in image.cases.iter().enumerate() {
            if case.form == Form::Module
                || inspection
                    .moved
                    .get(path)
                    .is_some_and(|lines| lines.contains(&case.line))
            {
                continue;
            }
            if image.language == Language::Rust {
                let until = image
                    .cases
                    .get(i + 1)
                    .map_or_else(|| image.source.lines().count(), |next| next.line - 1);
                if source.body(case, until).is_none() {
                    continue;
                }
            }
            let location = Location {
                path,
                name: &case.key,
                line: case.line,
                language: image.language,
            };
            if original.is_some_and(|old| {
                old.cases
                    .iter()
                    .any(|c| c.key == case.key && c.occurrence == case.occurrence)
            }) {
                existing.push(location);
            } else {
                additions.push(location);
            }
        }
    }
    additions
        .into_iter()
        .map(|test| {
            let nearest = existing
                .iter()
                .copied()
                .filter(|other| other.language == test.language)
                .min_by_key(|other| {
                    let same = other.path == test.path;
                    let rank = if same && scope(other.name) == scope(test.name) {
                        0
                    } else if same {
                        1
                    } else {
                        2
                    };
                    let distance = if same {
                        other.line.abs_diff(test.line)
                    } else {
                        let common = other
                            .path
                            .split('/')
                            .zip(test.path.split('/'))
                            .take_while(|(a, b)| a == b)
                            .count();
                        other.path.split('/').count() + test.path.split('/').count() - 2 * common
                    };
                    (rank, distance, other.path, other.line, other.name)
                });
            Addition { test, nearest }
        })
        .collect()
}
