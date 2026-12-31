//! Retain the exact source behind a scoped identity. Masked text and compact
//! row keys lose literal values and cannot establish equivalent test bodies.
use super::{Counts, Finding, Language, scan};
use std::collections::BTreeMap;

#[derive(Debug, Default)]
pub(crate) struct Inspection {
    pub findings: Vec<Finding>,
    pub renames: BTreeMap<String, String>,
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
    Local,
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
            |key, name, occurrence, line, column, local| {
                let form = match language {
                    Language::JavaScript
                        if name.starts_with("it.each(") || name.starts_with("test.each(") =>
                    {
                        Form::Each
                    }
                    Language::JavaScript => Form::Call,
                    Language::Rust if local => Form::Local,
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

pub(crate) enum Images {
    Both(String, String),
    Added(String),
    Removed(String),
    PatchOnly,
}
