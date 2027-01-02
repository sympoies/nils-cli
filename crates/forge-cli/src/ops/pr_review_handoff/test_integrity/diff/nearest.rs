//! Advisory matches only. The comparison has already decided all findings.
use super::evidence::{Form, Inspection};
use super::{Language, context::Registration};
use serde::Serialize;
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub(crate) struct Location<'a> {
    pub path: &'a str,
    pub name: &'a str,
    pub line: usize,
}

#[derive(Serialize)]
pub(crate) struct Addition<'a> {
    #[serde(flatten)]
    pub test: Location<'a>,
    pub nearest: Option<Location<'a>>,
}

/// Surviving tests by line, so a lookup does not visit every test.
#[derive(Default)]
struct Lines<'a>(BTreeMap<usize, Location<'a>>);

impl<'a> Lines<'a> {
    fn add(&mut self, test: Location<'a>) {
        let kept = self.0.entry(test.line).or_insert(test);
        if test.name < kept.name {
            *kept = test;
        }
    }

    fn closest(&self, line: usize) -> Option<Location<'a>> {
        let before = self.0.range(..=line).next_back();
        let after = self.0.range(line..).next();
        before
            .into_iter()
            .chain(after)
            .min_by_key(|(at, _)| (at.abs_diff(line), **at))
            .map(|(_, test)| *test)
    }
}

#[derive(Default)]
struct Survivors<'a> {
    all: Lines<'a>,
    scopes: BTreeMap<&'a str, Lines<'a>>,
}

fn scope(name: &str) -> &str {
    name.rsplit_once("::").map_or("", |(scope, _)| scope)
}

fn directory_distance(a: &str, b: &str) -> usize {
    let common = a
        .split('/')
        .zip(b.split('/'))
        .take_while(|(a, b)| a == b)
        .count();
    a.split('/').count() + b.split('/').count() - 2 * common
}

pub(crate) fn new_tests(inspection: &Inspection) -> Vec<Addition<'_>> {
    let mut existing = BTreeMap::<&str, (Language, Survivors)>::new();
    let mut additions = Vec::new();
    for (path, image) in &inspection.after {
        let path = path.as_str();
        let original = inspection.before.get(path);
        let old = original
            .iter()
            .flat_map(|image| &image.cases)
            .map(|case| (case.key.as_str(), case.occurrence))
            .collect::<std::collections::BTreeSet<_>>();
        let moved = inspection.moved.get(path);
        let mut added = Vec::new();
        for case in &image.cases {
            if case.form == Form::Module || moved.is_some_and(|lines| lines.contains(&case.line)) {
                continue;
            }
            // A Rust test file also yields its helper functions.
            if image.language == Language::Rust
                && !matches!(
                    case.registration,
                    Registration::Registered | Registration::Conditional
                )
            {
                continue;
            }
            let test = Location {
                path,
                name: &case.key,
                line: case.line,
            };
            if old.contains(&(case.key.as_str(), case.occurrence)) {
                let (_, survivors) = existing
                    .entry(path)
                    .or_insert_with(|| (image.language, Survivors::default()));
                survivors.all.add(test);
                survivors
                    .scopes
                    .entry(scope(test.name))
                    .or_default()
                    .add(test);
            } else {
                added.push(test);
            }
        }
        if !added.is_empty() {
            additions.push((path, image.language, added));
        }
    }
    let mut found = Vec::new();
    for (path, language, added) in additions {
        let same = existing.get(path).map(|(_, survivors)| survivors);
        // Every test in a file without survivors shares one answer.
        let other = if same.is_none() {
            existing
                .iter()
                .filter(|(_, (other, _))| *other == language)
                .min_by_key(|(other, _)| (directory_distance(other, path), **other))
                .and_then(|(_, (_, survivors))| survivors.all.closest(0))
        } else {
            None
        };
        found.extend(added.into_iter().map(|test| {
            let nearest = same.map_or(other, |survivors| {
                survivors
                    .scopes
                    .get(scope(test.name))
                    .unwrap_or(&survivors.all)
                    .closest(test.line)
            });
            Addition { test, nearest }
        }));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::super::{Images, detect_with_images};
    use super::new_tests;
    use pretty_assertions::assert_eq;

    #[test]
    fn candidates_follow_scope_line_directory_and_language() {
        // Each file gains one line between its head and its tail.
        let old = [
            (
                "tests/api/test_api.py",
                "class TestA:\n    def test_a(self): pass\nclass TestB:\n",
                "    def test_c(self): pass\n",
                "    x = 1\n    y = 2\n    def test_b(self): pass\n",
            ),
            ("tests/test_far.py", "def test_far(): pass\n", "x = 1\n", ""),
            (
                "tests/web/near.test.ts",
                "test('ts', () => {});\n",
                "let x;\n",
                "",
            ),
        ];
        for (path, text, expected) in [
            (
                "tests/web/test_new.py",
                "def test_new(): pass\n",
                Some("tests/test_far.py test_far"),
            ),
            (
                "tests/api/test_new.py",
                "def test_new(): pass\n",
                Some("tests/api/test_api.py TestA::test_a"),
            ),
            ("tests/web/test_new.sh", "test_new() { :; }\n", None),
        ] {
            let mut patch = format!(
                "diff --git a/{path} b/{path}\nnew file mode 100644\n--- /dev/null\n+++ b/{path}\n@@ -0,0 +1 @@\n+{text}"
            );
            for (path, head, added, _) in old {
                let n = head.lines().count();
                patch += &format!(
                    "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -{n},0 +{} @@\n+{added}",
                    n + 1
                );
            }
            let inspection = detect_with_images(&patch, |asked| {
                Ok(match old.iter().find(|(path, ..)| *path == asked) {
                    Some((_, head, added, tail)) => {
                        Images::Both(format!("{head}{tail}"), format!("{head}{added}{tail}"))
                    }
                    None => Images::Added(text.to_owned()),
                })
            })
            .unwrap();
            let found = new_tests(&inspection)
                .into_iter()
                .map(|item| {
                    let nearest = item.nearest.map(|n| format!("{} {}", n.path, n.name));
                    (item.test.name.to_owned(), nearest)
                })
                .collect::<Vec<_>>();
            let scoped = "tests/api/test_api.py TestB::test_b";
            assert_eq!(
                found,
                [
                    ("TestB::test_c".to_owned(), Some(scoped.to_owned())),
                    ("test_new".to_owned(), expected.map(str::to_owned)),
                ],
                "{path}"
            );
        }
    }

    #[test]
    fn platform_attributes_keep_a_rust_test_in_the_list() {
        let path = "tests/api.rs";
        let old = "#[cfg(unix)]\n#[test]\nfn old() {}\nfn helper() {}\n";
        let added = "#[cfg(windows)]\n#[test]\nfn fresh() {}\n\
            #[cfg(unix)]\nmod unix {\n    #[sqlx::test]\n    async fn inner() {}\n}\n\
            fn another_helper() {}\n";
        let patch = format!(
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -4,0 +5,{} @@\n+{}\n",
            added.lines().count(),
            added.trim_end().replace('\n', "\n+")
        );
        let inspection = detect_with_images(&patch, |_| {
            Ok(Images::Both(old.to_owned(), format!("{old}{added}")))
        })
        .unwrap();
        let found = new_tests(&inspection)
            .into_iter()
            .map(|item| (item.test.name, item.nearest.map(|n| n.name)))
            .collect::<Vec<_>>();
        assert_eq!(
            found,
            [("fresh", Some("old")), ("unix::inner", Some("old"))]
        );
    }
}
