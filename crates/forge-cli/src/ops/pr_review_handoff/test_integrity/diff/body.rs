//! Delimit a complete declaration before comparing it or recognizing a table.
//! Masking is only for boundaries. The comparison keeps literals and attributes.
use std::collections::{BTreeMap, BTreeSet};

use super::super::sha256_digest;
use super::evidence::{Case, Form, Image};
use super::{Language, cases, scopes, skip_marker, syntax::LexicalState};

pub(super) struct Body {
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub code: String,
    /// Pytest collects the enclosing classes by default.
    pub collected: bool,
    /// Pytest can collect them, for example through an unknown base.
    pub possible: bool,
    /// The enclosing class statements, and whether each has a constructor.
    pub place: String,
}

/// The classes around a Python statement. Their decorators affect every
/// method, but those lines must never be consumed as a moved body.
#[derive(Clone)]
struct Classes {
    collected: bool,
    possible: bool,
    decorators: String,
    place: String,
}

pub(super) struct Source<'a> {
    raw: Vec<&'a str>,
    masked: Vec<String>,
    language: Language,
    disabled: Vec<bool>,
    python_start: Vec<usize>,
    python_parent: Vec<Option<usize>>,
    /// Module and class statements that decide whether pytest runs the file.
    python_marks: String,
    python_skipped: bool,
    python_constructors: BTreeSet<usize>,
    python_classes: BTreeMap<usize, Option<Classes>>,
}

impl<'a> Source<'a> {
    pub fn new(image: &'a Image) -> Self {
        let mut state = LexicalState::default();
        let raw: Vec<_> = image.source.lines().collect();
        let mut masked = Vec::with_capacity(raw.len());
        // At each physical boundary, remember where its logical statement
        // started. The final boundary also detects unterminated statements.
        let mut python_start = vec![0];
        let mut python_parent = Vec::new();
        let mut statements = Vec::new();
        let mut lexical_start = Vec::with_capacity(raw.len());
        let mut start = 0;
        let mut brackets = Vec::new();
        let mut malformed = false;
        for (i, line) in raw.iter().enumerate() {
            lexical_start.push(state.is_closed());
            let code = state.mask(line, image.language);
            if image.language == Language::Python {
                let statement = code.trim_start();
                let indent = code.len() - statement.len();
                if i == start && !statement.is_empty() {
                    while statements.last().is_some_and(|&(level, _)| level >= indent) {
                        statements.pop();
                    }
                }
                python_parent.push(statements.last().map(|&(_, line)| line));
                if i == start && !statement.is_empty() {
                    statements.push((indent, i));
                }
                for byte in code.bytes() {
                    match byte {
                        b'(' => brackets.push(b')'),
                        b'[' => brackets.push(b']'),
                        b'{' => brackets.push(b'}'),
                        b')' | b']' | b'}' => malformed |= brackets.pop() != Some(byte),
                        _ => {}
                    }
                }
                if !malformed
                    && brackets.is_empty()
                    && state.is_closed()
                    && !code.trim_end().ends_with('\\')
                {
                    start = i + 1;
                }
                python_start.push(start);
            }
            masked.push(code);
        }
        let mut disabled = if image.language == Language::Rust {
            vec![false; raw.len()]
        } else {
            disabled_scopes(&masked, image.language)
        };
        for (flag, closed) in disabled.iter_mut().zip(lexical_start) {
            *flag |= !closed;
        }
        let mut source = Self {
            python_marks: String::new(),
            python_skipped: false,
            python_constructors: BTreeSet::new(),
            python_classes: BTreeMap::new(),
            disabled,
            python_start,
            python_parent,
            raw,
            masked,
            language: image.language,
        };
        if source.language == Language::Python {
            source.python_collection();
            if !source.python_marks.is_empty() {
                source.python_marks = sha256_digest(source.python_marks.as_bytes());
            }
            let parents: BTreeSet<_> = source.python_parent.iter().flatten().copied().collect();
            for line in parents {
                let class = source
                    .classes(line)
                    .and_then(|outer| source.class(line, outer));
                source.python_classes.insert(line, class);
            }
        }
        source
    }

    /// A test also depends on marks and skips outside its own body.
    fn python_collection(&mut self) {
        for line in 0..self.raw.len() {
            let start = self.python_start[line];
            let statement = scopes::compact(&self.masked[start]);
            if start == line && statement.starts_with("def__init__(") {
                self.python_constructors.extend(self.python_parent[line]);
            }
            let mark = statement.starts_with("pytestmark") || statement.starts_with("__test__");
            let code = scopes::compact(&self.masked[line]);
            let skip = ["pytest.skip(", "pytest.xfail(", "importorskip(", "SkipTest"]
                .iter()
                .any(|call| code.contains(call));
            if !(mark || skip) || self.python_function(start) {
                continue;
            }
            self.python_skipped |= skip || skip_marker(&self.masked[line], &code, self.language);
            self.python_marks.push_str(self.raw[line].trim());
            self.python_marks.push('\n');
        }
    }

    fn python_function(&self, line: usize) -> bool {
        let mut statement = Some(line);
        while let Some(at) = statement {
            let code = self.masked[at].trim_start();
            if code.starts_with("def ") || code.starts_with("async def ") {
                return true;
            }
            statement = self.python_parent[at];
        }
        false
    }

    fn decorators(&self, line: usize) -> Option<usize> {
        let mut start = line;
        let mut cursor = line;
        while cursor > 0 {
            cursor = self.python_start[cursor - 1];
            let previous = self.masked[cursor].trim();
            if previous.starts_with('@') {
                let name = previous.split_once('(')?.0.trim();
                if !matches!(name, "@pytest.mark.parametrize" | "@parametrize") {
                    return None;
                }
                start = cursor;
            } else if !previous.is_empty() {
                break;
            }
        }
        Some(start)
    }

    /// Read each class once, because it can have any number of methods. The
    /// enclosing class is already part of `outer`.
    fn class(&self, line: usize, outer: Classes) -> Option<Classes> {
        let lines = (line..self.raw.len()).take_while(|at| self.python_start[*at] == line);
        let end = lines.last().unwrap_or(line);
        let header = self.masked[line..=end].join("\n");
        let name = header.trim_start().strip_prefix("class ")?;
        if self.disabled[line] {
            return None;
        }
        // Pytest collects `Test` classes without a constructor and unittest
        // classes. It ignores a test method in any other.
        let constructor = self.python_constructors.contains(&line);
        let attributes = self.decorators(line)?..line;
        let digest = |outer: &str, lines: std::ops::Range<usize>| {
            sha256_digest(format!("{outer}\n{}", self.raw[lines].join("\n")).as_bytes())
        };
        let named = name.trim_start().starts_with("Test");
        Some(Classes {
            collected: outer.collected && !constructor && (named || unittest_class(name)),
            possible: outer.possible && ((named && !constructor) || name.contains('(')),
            decorators: if attributes.is_empty() {
                outer.decorators
            } else {
                digest(&outer.decorators, attributes)
            },
            place: digest(&format!("{}{constructor}", outer.place), line..end + 1),
        })
    }

    fn classes(&self, line: usize) -> Option<Classes> {
        if let Some(parent) = self.python_parent[line] {
            return self.python_classes.get(&parent)?.clone();
        }
        let top = !self.masked[line].starts_with(char::is_whitespace);
        top.then(|| Classes {
            collected: true,
            possible: true,
            decorators: String::new(),
            place: String::new(),
        })
    }

    pub fn collects(&self, case: &Case) -> bool {
        !self.python_skipped
            && self
                .classes(case.line - 1)
                .is_some_and(|classes| classes.collected)
    }

    pub fn body(&self, case: &Case, limit: usize) -> Option<Body> {
        // A shell function runs only when something calls it, so an equal
        // body cannot prove that a renamed or moved test still runs.
        if self.language == Language::Shell {
            return None;
        }
        let line = case.line - 1;
        let mut start = line;
        if self.language == Language::Python {
            if self.python_start[line] != line {
                return None;
            }
            start = self.decorators(line)?;
        }
        while self.language != Language::Python && start > 0 {
            let prev = self.masked[start - 1].trim();
            let attribute = match self.language {
                Language::Rust => {
                    prev.starts_with("#[") && scopes::rust_attributes(prev).2.is_empty()
                }
                Language::Java => {
                    prev.starts_with('@') && scopes::java_annotations(prev).1.is_empty()
                }
                _ => false,
            };
            if attribute {
                start -= 1;
            } else if prev.is_empty() {
                let mut prior = start - 1;
                while prior > 0 && self.masked[prior].trim().is_empty() {
                    prior -= 1;
                }
                if self.masked[prior].trim_start().starts_with('@')
                    || self.masked[prior].trim_start().starts_with("#[")
                {
                    if self.masked[prior].contains('{') {
                        break;
                    }
                    start = prior;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        if case.form == Form::Module
            || self.disabled[line]
            || (self.language == Language::Rust
                && case.registration != super::context::Registration::Registered)
        {
            return None;
        }
        let indent = self.raw[line].len() - self.raw[line].trim_start().len();
        let mut end = None;
        let mut depth = 0;
        for i in line..limit {
            let part = &self.masked[i][if line == i { case.column } else { 0 }..];
            if self.language == Language::Python {
                if i == line {
                    if !python_suite(part)?.trim().is_empty() {
                        end = Some((i, part.len()));
                        break;
                    }
                } else if self.python_start[i] == i
                    && !part.trim().is_empty()
                    && part.len() - part.trim_start().len() <= indent
                {
                    break;
                } else if !self.raw[i].trim().is_empty() {
                    end = Some((i, part.len()));
                }
                continue;
            }
            let (open, close) = if self.language == Language::JavaScript {
                ('(', ')')
            } else {
                ('{', '}')
            };
            for (at, ch) in part.char_indices() {
                if ch == open {
                    depth += 1;
                }
                if ch == close {
                    depth -= 1;
                    if depth < 0 {
                        return None;
                    }
                    if depth == 0 {
                        if case.form == Form::Each && part[at + 1..].trim_start().starts_with('(') {
                            continue;
                        }
                        end = Some((i, at + 1));
                        break;
                    }
                }
            }
            if end.is_some() {
                break;
            }
        }
        let (last, len) = end?;
        if self.language == Language::Python && self.python_start[last + 1] != last + 1 {
            return None;
        }
        // An unrelated statement sharing a boundary line must not disappear
        // from assertion accounting when this test moves.
        let trailing = &self.masked[last][len + if last == line { case.column } else { 0 }..];
        if !trailing
            .trim()
            .chars()
            .all(|c| matches!(c, ';' | '}' | ')' | ',' | ' '))
        {
            return None;
        }
        let mut raw = String::new();
        let mut code = String::new();
        for index in start..=last {
            let offset = if index == line { case.column } else { 0 };
            let text = &self.raw[index][offset..];
            let mask = &self.masked[index][offset..];
            let len = if index == last { len } else { text.len() };
            raw.push_str(&text[..len]);
            code.push_str(&mask[..len]);
            raw.push('\n');
            code.push('\n');
        }
        if code
            .lines()
            .any(|line| skip_marker(line.trim(), &scopes::compact(line), self.language))
        {
            return None;
        }
        let compact = scopes::compact(&code);
        if self.language == Language::JavaScript
            && (!compact.contains(',') || compact.contains(".only("))
        {
            return None;
        }
        let name = if self.language == Language::JavaScript {
            let args = if case.form == Form::Each {
                raw.split_once(")(")?.1
            } else {
                raw.split_once('(')?.1
            }
            .trim_start();
            let size = cases::quoted(args)?;
            let at = raw.len() - args.len();
            at..at + size
        } else {
            let offset = self.raw[start..line]
                .iter()
                .map(|s| s.len() + 1)
                .sum::<usize>();
            let decl = &code[offset..];
            let at = decl
                .match_indices(&case.name)
                .find(|(at, _)| decl[at + case.name.len()..].trim_start().starts_with('('))?
                .0
                + offset;
            at..at + case.name.len()
        };
        raw.replace_range(name, "");
        // Permit a different enclosing indentation for ordinary code. Preserve
        // whitespace inside multiline literals by refusing to normalize them.
        let prefix = &self.raw[line][..indent];
        let mut lexer = LexicalState::default();
        if indent > 0
            && raw.lines().all(|text| {
                lexer.mask(text, self.language);
                lexer.is_closed()
            })
        {
            raw = raw
                .lines()
                .enumerate()
                .map(|(i, text)| {
                    if i + start == line {
                        text
                    } else {
                        text.strip_prefix(prefix).unwrap_or(text)
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            raw.push('\n');
        }
        let (mut collected, mut possible, mut place) = (true, true, String::new());
        if self.language == Language::Python {
            let classes = self.classes(line)?;
            (collected, possible, place) = (classes.collected, classes.possible, classes.place);
            raw.push_str(&classes.decorators);
            raw.push('\0');
            raw.push_str(&self.python_marks);
        }
        Some(Body {
            start,
            end: last + 1,
            signature: raw,
            code: compact,
            collected,
            possible,
            place,
        })
    }

    pub fn table(&self, case: &Case, body: &Body) -> bool {
        if self.python_skipped || !body.collected {
            return false;
        }
        let code = body.code.split('{').next().unwrap_or_default();
        match self.language {
            Language::JavaScript if case.form == Form::Each => return true,
            Language::Rust
                if code.starts_with("#[")
                    && (code.contains("#[case(")
                        || code.contains("#[test_case(")
                        || code.contains("#[case]")) =>
            {
                return true;
            }
            Language::Python
                if code.starts_with('@')
                    && (code.contains("@pytest.mark.parametrize(")
                        || code.contains("@parametrize(")) =>
            {
                return true;
            }
            _ => {}
        }
        let constants = self
            .masked
            .iter()
            .filter_map(|line| {
                let decl = match self.language {
                    Language::Python if line.starts_with(|c: char| c.is_uppercase()) => line,
                    Language::Python => return None,
                    _ => line.trim_start().strip_prefix("const ")?,
                };
                let (name, value) = decl.split_once('=')?;
                let name = name.split(':').next()?.trim();
                (value.trim_start().trim_start_matches('&').starts_with('[') && !name.is_empty())
                    .then_some(name)
            })
            .collect::<Vec<_>>();
        self.masked[body.start..body.end].iter().any(|line| {
            let Some((_, args)) = line.split_once("for ") else {
                return false;
            };
            let Some((_, value)) = args.split_once(" in ").or_else(|| args.split_once(" of "))
            else {
                return false;
            };
            let value = value.trim_start().trim_start_matches('&');
            value.starts_with('[')
                || scopes::identifier(value).is_some_and(|name| {
                    constants.contains(&name)
                        && value[name.len()..]
                            .trim_start()
                            .starts_with(['{', ':', ')'])
                })
        })
    }
}

// Only a top-level colon starts the suite. An annotation inside the
// parameter list must not make a multiline body look like an inline test.
fn python_suite(header: &str) -> Option<&str> {
    let mut depth = 0usize;
    for (at, byte) in header.bytes().enumerate() {
        match byte {
            b'(' | b'[' | b'{' => depth += 1,
            b')' | b']' | b'}' => depth = depth.checked_sub(1)?,
            b':' if depth == 0 => return Some(&header[at + 1..]),
            _ => {}
        }
    }
    None
}

fn brace_depth(depth: usize, byte: u8) -> usize {
    match byte {
        b'{' => depth + 1,
        b'}' => depth.saturating_sub(1),
        _ => depth,
    }
}

/// Carry a disabling annotation through its enclosing class or module.
/// A skip inside an unrelated test must not disable a later sibling.
fn disabled_scopes(lines: &[String], language: Language) -> Vec<bool> {
    let mut pending = false;
    let mut disabled_at = None;
    let mut depth = 0usize;
    lines
        .iter()
        .map(|line| {
            let text = line.trim();
            if text.is_empty() {
                return false;
            }
            let indentation = line.len() - line.trim_start().len();
            let python = language == Language::Python;
            if python && disabled_at.is_some_and(|start| indentation <= start) {
                disabled_at = None;
            }
            let marker = skip_marker(text, &scopes::compact(text), language);
            let disabled = pending || disabled_at.is_some() || marker;
            if python {
                if disabled && text.starts_with("class ") && disabled_at.is_none() {
                    disabled_at = Some(indentation);
                }
                pending = disabled && text.starts_with('@');
            } else {
                if disabled && text.contains('{') && disabled_at.is_none() {
                    disabled_at = Some(depth + 1);
                }
                pending = disabled && text.starts_with('@') && !text.contains('{');
                depth = text.bytes().fold(depth, brace_depth);
                if disabled_at.is_some_and(|start| depth < start) {
                    disabled_at = None;
                }
            }
            disabled
        })
        .collect()
}

/// A class with an unknown base is not assumed to be a unittest class.
fn unittest_class(header: &str) -> bool {
    header
        .split_once('(')
        .and_then(|(_, rest)| rest.rsplit_once(')'))
        .is_some_and(|(bases, _)| {
            // A base can be the result of a call or a subscript.
            !bases.contains(['(', '['])
                && bases.split(',').any(|base| {
                    let base = base.trim();
                    let name = base.strip_prefix("unittest.").unwrap_or(base);
                    matches!(name, "TestCase" | "IsolatedAsyncioTestCase")
                })
        })
}
