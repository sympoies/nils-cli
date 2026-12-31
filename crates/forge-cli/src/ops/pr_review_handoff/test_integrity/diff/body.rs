//! Delimit a complete declaration before comparing it or recognizing a table.
//! Masking is only for boundaries. The comparison keeps literals and attributes.
use super::evidence::{Case, Form, Image};
use super::{Language, cases, scopes, skip_marker, syntax::LexicalState};

pub(super) struct Body {
    pub start: usize,
    pub end: usize,
    pub signature: String,
    pub code: String,
}

pub(super) struct Source<'a> {
    raw: Vec<&'a str>,
    masked: Vec<String>,
    language: Language,
    disabled: Vec<bool>,
    python_start: Vec<usize>,
    python_parent: Vec<Option<usize>>,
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
        let mut classes = Vec::new();
        let mut start = 0;
        let mut brackets = Vec::new();
        let mut malformed = false;
        for (i, line) in raw.iter().enumerate() {
            let code = state.mask(line, image.language);
            if image.language == Language::Python {
                let statement = code.trim_start();
                let indent = code.len() - statement.len();
                if i == start && !statement.is_empty() {
                    while classes.last().is_some_and(|&(level, _)| level >= indent) {
                        classes.pop();
                    }
                }
                python_parent.push(classes.last().map(|&(_, line)| line));
                if i == start && statement.starts_with("class ") {
                    classes.push((indent, i));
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
        let disabled = disabled_scopes(&masked, image.language);
        Self {
            disabled,
            python_start,
            python_parent,
            raw,
            masked,
            language: image.language,
        }
    }

    fn decorators(&self, line: usize) -> usize {
        let mut start = line;
        let mut cursor = line;
        while cursor > 0 {
            cursor = self.python_start[cursor - 1];
            let previous = self.masked[cursor].trim();
            if previous.starts_with('@') {
                start = cursor;
            } else if !previous.is_empty() {
                break;
            }
        }
        start
    }

    pub fn body(&self, case: &Case, limit: usize) -> Option<Body> {
        let line = case.line - 1;
        let mut start = line;
        if self.language == Language::Python {
            if self.python_start[line] != line {
                return None;
            }
            start = self.decorators(line);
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
        if matches!(case.form, Form::Module | Form::Local) || self.disabled[line] {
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
        if self.language == Language::Rust
            && !code
                .lines()
                .take(line - start + 1)
                .any(|line| scopes::rust_attributes(line.trim()).0)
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
        // Class decorators affect every method, but their source lines
        // belong to the class and must never be consumed as a moved body.
        if self.language == Language::Python {
            let mut parent = self.python_parent[line];
            while let Some(class) = parent {
                let attributes = self.decorators(class)..class;
                if self.disabled[attributes.clone()]
                    .iter()
                    .any(|disabled| *disabled)
                {
                    return None;
                }
                if !attributes.is_empty() {
                    raw.push('\0');
                    raw.push_str(&self.raw[attributes].join("\n"));
                }
                parent = self.python_parent[class];
            }
        }
        Some(Body {
            start,
            end: last + 1,
            signature: raw,
            code: compact,
        })
    }

    pub fn table(&self, case: &Case, body: &Body) -> bool {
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
    let mut rust_prefix = "";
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
            let mut compact = scopes::compact(text);
            // Attribute tokens can be separated by comments and newlines.
            // Join only the opener, leaving braces on their original line.
            if language == Language::Rust {
                compact.insert_str(0, rust_prefix);
                rust_prefix = if compact.ends_with("#!") {
                    "#!"
                } else if compact.ends_with('#') {
                    "#"
                } else {
                    ""
                };
            }
            // Inner attributes apply to the enclosing scope, including depth
            // zero for the whole crate. Unknown conditions are not evidence
            // that the test runs. cfg(test) itself is active in the harness.
            let rust = language == Language::Rust;
            let conditional = |prefix: &str| {
                compact.match_indices(prefix).find_map(|(at, _)| {
                    let rest = &compact[at + prefix.len()..];
                    (rest.is_empty()
                        || (rest.starts_with("cfg") && !rest.starts_with("cfg(test)]")))
                    .then_some(at)
                })
            };
            if rust
                && disabled_at.is_none()
                && let Some(at) = conditional("#![")
            {
                disabled_at = Some(compact[..at].bytes().fold(depth, brace_depth));
            }
            let marker = skip_marker(text, &compact, language)
                || (rust && (compact.contains("#[ignore") || conditional("#[").is_some()));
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
                pending = disabled
                    && (compact.starts_with("#[") || text.starts_with('@') || (rust && pending))
                    && !text.contains(['{', '}', ';']);
                depth = text.bytes().fold(depth, brace_depth);
                if disabled_at.is_some_and(|start| depth < start) {
                    disabled_at = None;
                }
            }
            disabled
        })
        .collect()
}
