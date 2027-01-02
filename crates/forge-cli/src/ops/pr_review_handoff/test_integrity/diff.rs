//! Diff heuristics deliberately flag assertion edits even when stronger.
//! No claim of semantic implication: the independent reviewer resolves them.
use std::collections::{BTreeMap, BTreeSet};

use super::{ForgeError, incomplete, limit};

mod body;
mod cases;
mod context;
mod coverage;
mod evidence;
mod movement;
pub(super) mod nearest;
pub(crate) use evidence::{Images, Inspection};
mod scopes;
mod shell;
mod skip_calls;
mod syntax;

use syntax::Language;

#[derive(Debug, serde::Serialize, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Finding {
    pub path: String,
    pub kind: String,
}

#[derive(Default)]
struct File {
    old: String,
    new: String,
    deleted: bool,
    change_is_non_additive: bool,
    additions: Vec<String>,
    before: Vec<String>,
    after: Vec<String>,
}

#[cfg(test)]
pub(crate) fn detect(patch: &str) -> Result<Vec<Finding>, ForgeError> {
    Ok(detect_with_images(patch, |_| Ok(Images::PatchOnly))?.findings)
}

pub(super) fn head_image(path: &str, source: String) -> evidence::Image {
    evidence::Image::read(source, Language::of(path), test_path(path)).0
}

pub(super) fn enabled_table(path: &str, image: &evidence::Image, key: &str) -> bool {
    if !movement::collected(path, image.language) {
        return false;
    }
    let mut matches = image
        .cases
        .iter()
        .enumerate()
        .filter(|(_, case)| case.key == key);
    let Some((index, case)) = matches.next() else {
        return false;
    };
    if matches.next().is_some() {
        return false;
    }
    let source = body::Source::new(image);
    let limit = image
        .cases
        .get(index + 1)
        .map_or_else(|| image.source.lines().count(), |next| next.line - 1);
    source
        .body(case, limit)
        .is_some_and(|body| source.table(case, &body))
}

pub(crate) fn scoped_source(path: &str) -> bool {
    Language::of(path).has_scopes()
}

/// Tests without scoped keys whose complete images are still compared.
pub(super) fn unscoped_test(path: &str) -> bool {
    path.ends_with("_test.go") || (Language::of(path) == Language::Shell && test_path(path))
}

pub(super) fn paths(patch: &str) -> Result<Vec<String>, ForgeError> {
    let mut paths = Vec::new();
    inspect(patch, |file| {
        paths.push(file.new.clone());
        Ok(())
    })?;
    Ok(paths)
}

pub(super) fn detect_with_images(
    patch: &str,
    mut images: impl FnMut(&str) -> Result<Images, ForgeError>,
) -> Result<Inspection, ForgeError> {
    let mut findings = BTreeSet::new();
    let mut inspection = Inspection::default();
    inspect(patch, |file| {
        finish(file, images(&file.new)?, &mut findings, &mut inspection);
        Ok(())
    })?;
    inspection.findings = findings.into_iter().collect();
    movement::reconcile(&mut inspection);
    Ok(inspection)
}

fn fixture_path(path: &str) -> bool {
    path.split('/')
        .any(|part| matches!(part, "fixture" | "fixtures" | "__fixtures__"))
}

/// A helper needs a new case that pytest runs. An existing file gains only
/// top-level functions here, because other insertions do not add coverage.
fn collected_case(file: &File) -> bool {
    if !movement::collected(&file.new, Language::Python) {
        return false;
    }
    let lines = file.additions.iter().filter(|line| *line != cases::HUNK);
    let text = lines.map(|line| format!("{line}\n")).collect();
    let (image, ..) = evidence::Image::read(text, Language::Python, true);
    let source = body::Source::new(&image);
    image.cases.iter().any(|case| source.collects(case))
}

pub(crate) fn additive_coverage(
    patch: &str,
    fixture_review: impl Fn(&str) -> bool,
    in_test_root: impl Fn(&str) -> bool,
) -> Result<bool, ForgeError> {
    let mut all_additive = !patch.trim().is_empty();
    let mut findings = BTreeSet::new();
    let mut case_roots = BTreeSet::new();
    let mut helper_roots = BTreeSet::new();
    inspect(patch, |file| {
        let coverage = coverage::file_adds_coverage(file);
        let mut helper = false;
        if file.new.ends_with(".py")
            && let Some(root) = file
                .new
                .match_indices('/')
                .map(|(at, _)| &file.new[..=at])
                .find(|dir| in_test_root(dir))
        {
            let (cases, _, _) = signals(
                file.additions.iter().map(String::as_str),
                Language::Python,
                true,
            );
            if coverage && collected_case(file) && !fixture_path(&file.new) {
                case_roots.insert(root.to_owned());
            } else if file.old == "/dev/null" && cases.is_empty() {
                helper_roots.insert(root.to_owned());
                helper = true;
            }
        }
        all_additive &= !file.change_is_non_additive
            && (helper
                || (!fixture_path(&file.new)
                    && (coverage
                        || (fixture_review(&file.new)
                            && coverage::file_adds_fixture_coverage(file)))));
        finish(
            file,
            Images::PatchOnly,
            &mut findings,
            &mut Inspection::default(),
        );
        Ok(())
    })?;
    Ok(all_additive && helper_roots.is_subset(&case_roots) && findings.is_empty())
}

fn inspect(
    patch: &str,
    mut inspect_file: impl FnMut(&File) -> Result<(), ForgeError>,
) -> Result<(), ForgeError> {
    if patch.trim().is_empty() {
        return Ok(());
    }
    if patch.len() > 4 * 1024 * 1024 {
        return Err(limit("diff_bytes", "diff exceeds 4 MiB"));
    }
    if !patch.starts_with("diff --git ") {
        return Err(incomplete());
    }
    let mut file = File::default();
    let mut remaining = (0usize, 0usize);
    let mut count = 0;
    for line in patch.lines() {
        if line.starts_with("diff --git ") {
            if remaining != (0, 0) {
                return Err(incomplete());
            }
            if line.contains('"') {
                return Err(limit("path_bytes", "Git-quoted paths are unsupported"));
            }
            if count > 0 {
                inspect_file(&file)?;
            }
            let names = line
                .strip_prefix("diff --git a/")
                .and_then(|s| s.split_once(" b/"))
                .ok_or_else(incomplete)?;
            file = File {
                old: path_name(names.0, "")?,
                new: path_name(names.1, "")?,
                ..File::default()
            };
            count += 1;
            // The comparison API bounds file lists; fail closed at its limit.
            if count >= 300 {
                return Err(limit("file_count", "comparison contains 300 or more files"));
            }
        } else if remaining != (0, 0) {
            let Some((prefix, content)) = line.split_at_checked(1) else {
                return Err(incomplete());
            };
            match prefix {
                "-" if remaining.0 > 0 => {
                    remaining.0 -= 1;
                    file.change_is_non_additive = true;
                    file.before.push(content.into());
                }
                "+" if remaining.1 > 0 => {
                    remaining.1 -= 1;
                    file.additions.push(content.into());
                    file.after.push(content.into());
                }
                " " if remaining.0 > 0 && remaining.1 > 0 => {
                    if file
                        .additions
                        .last()
                        .is_some_and(|line| line != cases::HUNK)
                    {
                        file.additions.push(cases::HUNK.into());
                    }
                    remaining.0 -= 1;
                    remaining.1 -= 1;
                    file.before.push(content.into());
                    file.after.push(content.into());
                }
                "\\" => {}
                _ => return Err(incomplete()),
            }
        } else if let Some(path) = line.strip_prefix("--- ") {
            file.old = path_name(path, "a/")?;
        } else if let Some(path) = line.strip_prefix("+++ ") {
            file.new = path_name(path, "b/")?;
        } else if line.starts_with("deleted file mode ") {
            file.deleted = true;
            file.change_is_non_additive = true;
        } else if let Some(mode) = line.strip_prefix("new file mode ") {
            file.change_is_non_additive |= !matches!(mode, "100644" | "100755");
        } else if line.starts_with("old mode ") {
            file.change_is_non_additive = true;
        } else if line.starts_with("@@ ") {
            file.additions.push(cases::HUNK.into());
            file.before.push(cases::HUNK.into());
            file.after.push(cases::HUNK.into());
            let mut parts = line.split_whitespace();
            parts.next();
            remaining = (range(parts.next(), '-')?, range(parts.next(), '+')?);
        } else if line.starts_with("Binary files ") || line == "GIT binary patch" {
            // Binary assets are unrelated; source patches must remain inspectable.
            if source(&file.old) || source(&file.new) {
                return Err(incomplete());
            }
        } else if let Some(path) = line.strip_prefix("rename from ") {
            file.old = path_name(path, "")?;
        } else if let Some(path) = line.strip_prefix("rename to ") {
            file.new = path_name(path, "")?;
        } else if line.starts_with(['+', '-']) && !line.starts_with("---") {
            return Err(incomplete());
        }
    }
    if remaining != (0, 0) {
        return Err(incomplete());
    }
    inspect_file(&file)
}

fn path_name(path: &str, prefix: &str) -> Result<String, ForgeError> {
    let path = path.strip_prefix(prefix).unwrap_or(path);
    if !path.is_ascii()
        || path
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || matches!(b, b'"' | b'|'))
    {
        return Err(limit(
            "path_bytes",
            "path requires quoting or contains unsupported non-ASCII, whitespace, control, quote or pipe bytes",
        ));
    }
    Ok(path.to_string())
}

fn range(value: Option<&str>, prefix: char) -> Result<usize, ForgeError> {
    let value = value
        .and_then(|v| v.strip_prefix(prefix))
        .ok_or_else(incomplete)?;
    let (start, length) = value.split_once(',').unwrap_or((value, "1"));
    start.parse::<usize>().map_err(|_| incomplete())?;
    length.parse::<usize>().map_err(|_| incomplete())
}

fn test_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    path.split('/')
        .any(|p| matches!(p, "test" | "tests" | "__tests__"))
        || name.starts_with("test_")
        || (Language::of(path) == Language::Shell && shell_test_name(name))
        || name.ends_with("_test.go")
        || name.contains(".test.")
        || name.contains(".spec.")
        || name.ends_with("Test.java")
}

/// `test-api.sh`, `api_test.sh`, `run-tests.sh` and `test.sh`, but not a
/// tool whose name only mentions tests, such as `stale-test-audit.sh`.
fn shell_test_name(name: &str) -> bool {
    let stem = name.rsplit_once('.').map_or(name, |(stem, _)| stem);
    let word = |part: Option<&str>| matches!(part, Some("test" | "tests"));
    let mut parts = stem.split(['-', '_', '.']);
    word(parts.next()) || word(parts.next_back())
}

pub(crate) const SOURCE_EXTENSIONS: &[&str] = &[
    "rs", "py", "js", "jsx", "cjs", "mjs", "ts", "tsx", "cts", "mts", "go", "java", "kt", "sh",
    "bash", "zsh", "rb", "cs", "cpp", "cc", "c",
];

pub(crate) fn source(path: &str) -> bool {
    path.rsplit('.')
        .next()
        .is_some_and(|ext| SOURCE_EXTENSIONS.contains(&ext))
}

fn finish(file: &File, images: Images, found: &mut BTreeSet<Finding>, inspection: &mut Inspection) {
    let renamed_test =
        !file.deleted && file.old != file.new && source(&file.old) && test_path(&file.old);
    if renamed_test {
        inspection
            .renames
            .insert(file.new.clone(), file.old.clone());
        found.insert(Finding {
            path: file.old.clone(),
            kind: "deleted-test".into(),
        });
    }
    let path = if file.deleted || file.new.is_empty() {
        &file.old
    } else {
        &file.new
    };
    let test = test_path(&file.old) || test_path(&file.new);
    let old_language = Language::of(&file.old);
    let new_language = Language::of(&file.new);
    let mut before = signals(file.before.iter().map(String::as_str), old_language, test);
    let mut after = signals(file.after.iter().map(String::as_str), new_language, test);
    let mut old_cases = before.0;
    let mut new_cases = after.0;
    let mut old_skips = before.2;
    let mut new_skips = after.2;
    // Compare scoped identities only when both complete images are present.
    let shell = old_language == Language::Shell && new_language == Language::Shell;
    let scoped = (old_language.has_scopes() || new_language.has_scopes() || shell)
        && !file.before.is_empty()
        && matches!(images, Images::Both(..));
    let (old, new) = match images {
        Images::Both(old, new) => (Some(old), Some(new)),
        Images::Added(text) => (None, Some(text)),
        Images::Removed(text) => (Some(text), None),
        Images::PatchOnly => (None, None),
    };
    // Shell statements cannot be delimited from the middle of a file.
    if shell && scoped {
        before.1.clear();
        after.1.clear();
    }
    // A diff hunk can begin inside a literal, past its assertion and opener.
    // Keep the hunk findings and check the complete comparison when available.
    let mut assertion_change = removed(&before.1, &after.1);
    let mut old_assertions = Counts::new();
    if let Some(old) = old {
        let (image, cases, assertions, skips) = evidence::Image::read(old, old_language, test);
        old_assertions = assertions;
        if scoped {
            old_cases = cases;
            old_skips = skips;
            if shell {
                before.1 = old_assertions.clone();
            }
        }
        inspection.before.insert(file.old.clone(), image);
    }
    if let Some(new) = new {
        let (image, cases, assertions, skips) = evidence::Image::read(new, new_language, test);
        assertion_change |= removed(&old_assertions, &assertions);
        if scoped {
            new_cases = cases;
            if shell {
                after.1 = assertions;
            }
            if new_language == Language::Rust
                && let Some(before) = inspection.before.get(&file.old)
            {
                exclude_nested_replacements(before, &image, &mut new_cases);
            }
            new_skips = skips;
        }
        inspection.after.insert(file.new.clone(), image);
    }
    if !source(path) {
        return;
    }
    if !file.deleted {
        let mut note = |kind: &str| {
            inspection.optional.push(Finding {
                path: path.clone(),
                kind: kind.into(),
            })
        };
        if removed(&new_cases, &old_cases) || removed(&after.1, &before.1) {
            note("test-addition");
        }
        if (!file.before.is_empty() || !file.after.is_empty())
            && (fixture_path(path) || (test && new_cases == old_cases && before.1 == after.1))
        {
            note("fixture-change");
        }
    }
    let mut add = |kind: String| {
        found.insert(Finding {
            path: path.clone(),
            kind,
        });
    };
    if file.deleted && test {
        add("deleted-test".into());
    } else {
        // One row per removed test, so a declaration cannot cover its siblings.
        // A shell key also names the kind of call after a NUL.
        for key in removed_keys(&old_cases, &new_cases) {
            let key = key.split('\0').next().unwrap_or_default();
            add(format!("deleted-test:{key}"));
        }
    }
    if assertion_change {
        add("assertion-change".into());
    }
    if removed(&new_skips, &old_skips) {
        add("new-skip".into());
    }
}

// Discovery includes declarations in macro input. A nested name alone
// cannot preserve a registration, but it can coexist with a real test.
fn exclude_nested_replacements(
    before: &evidence::Image,
    after: &evidence::Image,
    cases: &mut Counts,
) {
    use context::Registration::{Nested, Registered};
    let mut missing = before
        .cases
        .iter()
        .filter(|case| case.registration == Registered)
        .map(|case| &case.key)
        .collect::<BTreeSet<_>>();
    for case in &after.cases {
        if case.registration == Registered {
            missing.remove(&case.key);
        }
    }
    for case in &after.cases {
        if case.registration == Nested && missing.contains(&case.key) {
            cases.remove(&case.key);
        }
    }
}

type Counts = BTreeMap<String, usize>;
fn removed_keys<'a>(old: &'a Counts, new: &'a Counts) -> impl Iterator<Item = &'a String> {
    old.iter()
        .filter(|(key, count)| **count > new.get(*key).copied().unwrap_or(0))
        .map(|(key, _)| key)
}

fn removed(old: &Counts, new: &Counts) -> bool {
    removed_keys(old, new).next().is_some()
}

fn signals<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    language: Language,
    test_path: bool,
) -> (Counts, Counts, Counts) {
    scan(lines, language, test_path, |_, _, _, _, _, _| {})
}

fn scan<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    language: Language,
    test_path: bool,
    mut record: impl FnMut(&str, &str, usize, usize, usize, context::Registration),
) -> (Counts, Counts, Counts) {
    if language == Language::Shell {
        return shell::scan(lines, test_path, false, |name, occurrence, line| {
            let unknown = context::Registration::Unknown;
            record(name, name, occurrence, line, 0, unknown);
        });
    }
    let mut tests = Counts::new();
    let mut begin = (0, 0, context::Registration::Unknown);
    let mut rust = context::Rust::default();
    let mut add = |scopes: &scopes::Scopes, name: &str, (line, column, registration)| {
        let key = scopes.key(name);
        let occurrence = tests.entry(key.clone()).or_default();
        *occurrence += 1;
        record(&key, name, *occurrence, line, column, registration);
    };
    let mut assertions = Counts::new();
    let mut skips = Counts::new();
    let mut test_attribute = false;
    let mut assertion = String::new();
    let mut depth = 0i32;
    let mut scopes = scopes::Scopes::default();
    let mut lexical = syntax::LexicalState::default();
    let mut pending: Option<cases::Pending> = None;
    for (index, raw) in lines.into_iter().enumerate() {
        if raw == cases::HUNK {
            if let Some(open) = pending.take() {
                add(&scopes, &open.untitled(), begin);
            }
            scopes = scopes::Scopes::default();
            lexical = syntax::LexicalState::default();
            rust = context::Rust::default();
            test_attribute = false;
            // An assertion left open by a hunk does not contain the next one.
            // Languages with scopes are also compared as complete images.
            if language.has_scopes() && !assertion.is_empty() {
                *assertions
                    .entry(std::mem::take(&mut assertion))
                    .or_default() += 1;
                depth = 0;
            }
            continue;
        }
        let in_literal = lexical.in_literal();
        let masked = lexical.mask(raw, language);
        let code = masked.trim();
        let compact = scopes::compact(code);
        let original = scopes::compact(raw);
        let trimmed = raw.trim_start();
        let comment = !in_literal
            && code.is_empty()
            && if language == Language::Python {
                trimmed.starts_with('#')
            } else {
                ["//", "/*", "*"]
                    .iter()
                    .any(|marker| trimmed.starts_with(marker))
            };
        let mut consumed = false;
        if let Some(open) = pending.take() {
            if original.is_empty() || comment {
                pending = Some(open);
            } else {
                match open.resume(&original) {
                    cases::Step::Done(key) => {
                        add(&scopes, &key, begin);
                        consumed = true;
                    }
                    cases::Step::Untitled(key) => add(&scopes, &key, begin),
                    cases::Step::Wait(open) => {
                        pending = Some(open);
                        consumed = true;
                    }
                }
            }
        }
        let registration = if language == Language::Rust {
            rust.line(&masked)
        } else {
            context::Registration::Unknown
        };
        let (case_source, case_code) = scopes.enter(raw, &masked, language);
        // An attribute on a scope header (`#[cfg(test)] mod tests {`) belongs to that scope.
        if case_code.len() < masked.len() {
            test_attribute = false;
        }
        if !case_code.trim().is_empty() {
            if language == Language::Python {
                scopes.python_line(case_code);
            }
            if language == Language::JavaScript && !consumed {
                let source = scopes::compact(case_source);
                let code = scopes::compact(case_code);
                if javascript_case(&code, &source) {
                    begin = (
                        index + 1,
                        raw.len() - case_source.trim_start().len(),
                        registration,
                    );
                    match cases::javascript(&source) {
                        Some(cases::Step::Wait(open)) => pending = Some(open),
                        Some(cases::Step::Done(key) | cases::Step::Untitled(key)) => {
                            add(&scopes, &key, begin);
                        }
                        None => {
                            let key = source.split(['{', ':']).next().unwrap_or(&source);
                            add(&scopes, key, begin);
                        }
                    }
                }
            } else if let Some(name) =
                declaration(case_code.trim(), language, test_path, &mut test_attribute)
            {
                add(
                    &scopes,
                    &name,
                    (
                        index + 1,
                        raw.len() - case_source.trim_start().len(),
                        registration,
                    ),
                );
            }
        }
        if language.has_scopes() && language != Language::Python {
            scopes.finish_line(case_code);
        }
        if !comment
            && (!assertion.is_empty()
                || compact.contains("assert")
                || compact.contains("expect(")
                || (test_path && compact.starts_with(".to")))
        {
            // Inside a multiline literal whitespace and comment markers
            // are data. Keep physical boundaries, including empty lines.
            if in_literal || lexical.in_literal() {
                assertion.push_str(raw);
                assertion.push('\n');
            } else {
                assertion.push_str(&original);
            }
            depth += compact
                .chars()
                .filter(|c| matches!(c, '(' | '[' | '{'))
                .count() as i32;
            depth -= compact
                .chars()
                .filter(|c| matches!(c, ')' | ']' | '}'))
                .count() as i32;
            let continued =
                lexical.in_literal() || (language == Language::Python && code.ends_with('\\'));
            if depth <= 0 && !continued {
                *assertions
                    .entry(std::mem::take(&mut assertion))
                    .or_default() += 1;
                depth = 0;
            }
        }
        if skip_marker(code, &compact, language) {
            *skips.entry(original).or_default() += 1;
        }
    }
    if let Some(open) = pending {
        add(&scopes, &open.untitled(), begin);
    }
    if !assertion.is_empty() {
        *assertions.entry(assertion).or_default() += 1;
    }
    (tests, assertions, skips)
}

fn javascript_case(code: &str, original: &str) -> bool {
    [
        "it(",
        "test(",
        "it.skip(",
        "test.skip(",
        "it.only(",
        "test.only(",
        "it.each(",
        "test.each(",
    ]
    .iter()
    .any(|prefix| code.starts_with(prefix))
        || (code.starts_with("it.each") && original.starts_with("it.each`"))
        || (code.starts_with("test.each") && original.starts_with("test.each`"))
}

fn declaration(
    code: &str,
    language: Language,
    test_path: bool,
    test_attribute: &mut bool,
) -> Option<String> {
    match language {
        Language::Rust => {
            let (registered, test_only, declaration) = scopes::rust_attributes(code);
            *test_attribute |= registered || test_only;
            if declaration.is_empty() {
                return None;
            }
            let attribute = std::mem::take(test_attribute);
            let declaration = scopes::strip_rust_visibility(declaration);
            if attribute && declaration.starts_with("mod ") && declaration.ends_with(';') {
                return Some(scopes::compact(declaration));
            }
            let declaration = declaration.strip_prefix("async ").unwrap_or(declaration);
            let name = declaration
                .strip_prefix("fn ")
                .and_then(scopes::identifier)?;
            (attribute || test_path).then(|| name.to_string())
        }
        Language::Java => {
            let (attribute, declaration) = scopes::java_annotations(code);
            *test_attribute |= attribute;
            if declaration.is_empty() {
                return None;
            }
            let attribute = std::mem::take(test_attribute);
            let (signature, _) = declaration.split_once('(')?;
            let name = scopes::identifier(signature.split_whitespace().last()?)?;
            attribute.then(|| name.to_string())
        }
        Language::Python => {
            let declaration = code.strip_prefix("async ").unwrap_or(code);
            let name = declaration
                .strip_prefix("def ")
                .and_then(scopes::identifier)?;
            name.starts_with("test_").then(|| name.to_string())
        }
        Language::Go => {
            let name = code.strip_prefix("func ").and_then(scopes::identifier)?;
            name.starts_with("Test").then(|| name.to_string())
        }
        _ => None,
    }
}

fn skip_marker(code: &str, compact: &str, language: Language) -> bool {
    match language {
        Language::Rust => {
            (compact.starts_with("#[") || compact.starts_with("#!["))
                && (compact.contains("cfg(any())")
                    || compact.starts_with("#[ignore")
                    || (compact.starts_with("#[cfg_attr(") && compact.contains("ignore")))
        }
        Language::Python => [
            "pytest.mark.skip",
            "pytest.mark.xfail",
            "pytest.skip(",
            "pytest.xfail(",
            "unittest.skip",
            ".skipTest(",
            "unittest.expectedFailure",
            "importorskip(",
            "SkipTest",
            // Pytest settings and hooks that drop tests from collection.
            "__test__=False",
            "collect_ignore",
            "pytest_ignore_collect",
            "pytest_collection_modifyitems",
        ]
        .iter()
        .any(|marker| compact.contains(marker)),
        Language::JavaScript => skip_calls::contains(code),
        Language::Java => compact.starts_with("@Ignore") || compact.starts_with("@Disabled"),
        Language::Go => compact.contains(".Skip("),
        Language::Shell | Language::Other => false,
    }
}
