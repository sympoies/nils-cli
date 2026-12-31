//! Retain the exact source behind a scoped identity. Masked text and compact
//! row keys lose literal values and cannot establish equivalent test bodies.
use super::{Counts, Finding, Language, cases, scan};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(crate) struct Inspection {
    pub findings: Vec<Finding>,
    pub before: BTreeMap<String, Image>,
    pub after: BTreeMap<String, Image>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Image {
    pub language: Language,
    pub source: String,
    pub cases: Vec<Case>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Case {
    pub key: String,
    pub name: String,
    pub occurrence: usize,
    pub line: usize,
    pub column: usize,
    pub form: Form,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Form {
    Function,
    Module,
    Call,
    Each,
}

impl Image {
    pub(super) fn read(source: String, language: Language, test: bool) -> (Self, Counts, Counts) {
        let mut cases = Vec::new();
        let (tests, _, skips) = scan(
            source.lines(),
            language,
            test,
            |key, name, occurrence, line, column| {
                let form = match language {
                    Language::JavaScript
                        if name.starts_with("it.each(") || name.starts_with("test.each(") =>
                    {
                        Form::Each
                    }
                    Language::JavaScript => Form::Call,
                    Language::Rust if name.ends_with(';') => Form::Module,
                    _ => Form::Function,
                };
                cases.push(Case {
                    key: key.into(),
                    name: name.into(),
                    occurrence,
                    line,
                    column,
                    form,
                });
            },
        );
        (
            Self {
                language,
                source,
                cases,
            },
            tests,
            skips,
        )
    }
}

/// A provider addition or deletion already carries all lines on its one
/// present side. The provider's line totals are checked before inspection.
pub(super) fn whole_side(lines: &[String]) -> String {
    lines
        .iter()
        .filter(|line| *line != cases::HUNK)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) enum Images {
    Both(String, String),
    Added,
    Removed,
    PatchOnly,
}
