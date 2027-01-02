//! Read shell statements as a shell does. Quotes, here-documents and
//! operators decide where a statement ends, so a line-based scan can lose an
//! expected value or treat a glob as a comment.
//!
//! A shell test fails through the status of a command. Every condition and
//! every command that can fail the run therefore counts as an assertion.
use super::{Counts, Language, cases, signals};
use std::mem::take;

/// Bounds for source that nests quotes and substitutions. Past them the rest
/// of the statement counts as an assertion and a skip, so a row is required.
const MAX_FRAMES: usize = 32;
const MAX_EMBEDDED: usize = 4;
/// Each name passed to a command keeps the name of that command.
const MAX_HEAD: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Open {
    Single,
    Ansi,
    Double,
    Parameter,
    Condition,
    Arithmetic,
    /// Words in parentheses that are not commands.
    Words,
    Group,
    Case,
    Substitution,
    Backtick,
}

impl Open {
    fn substitutes(self) -> bool {
        matches!(self, Self::Substitution | Self::Backtick)
    }

    fn spans_lines(self) -> bool {
        !matches!(self, Self::Group | Self::Case)
    }
}

struct Frame {
    open: Option<Open>,
    start: usize,
    /// Statements can appear here. A `case` alternates with its patterns.
    list: bool,
    /// The next word is a command name.
    command: bool,
    redirect: bool,
    word: String,
    /// The part of the word outside quotes.
    plain: String,
    head: String,
}

impl Frame {
    fn new(open: Option<Open>, start: usize) -> Self {
        let list = matches!(
            open,
            None | Some(Open::Group | Open::Substitution | Open::Backtick)
        );
        Self {
            open,
            start,
            list,
            command: list,
            redirect: false,
            word: String::new(),
            plain: String::new(),
            head: String::new(),
        }
    }
}

#[derive(Default)]
struct Statement {
    text: String,
    asserts: bool,
    skips: bool,
    continued: bool,
    program: Option<Language>,
    embedded: Vec<String>,
    /// Depth outside an assertion helper, and whether its body has opened.
    helper: Option<(usize, bool)>,
}

struct Reader<'a> {
    source: &'a str,
    at: usize,
    test_path: bool,
    nested: bool,
    frames: Vec<Frame>,
    /// Open frames that keep a statement going across a line break.
    unfinished: usize,
    substitutions: usize,
    braces: usize,
    heredocs: Vec<(String, bool)>,
    /// Bytes of embedded programs, which repeat the text that they nest.
    embedded: usize,
    statement: Statement,
    definitions: Vec<(String, usize)>,
    calls: Counts,
    assertions: Counts,
    skips: Counts,
}

/// The result has the same shape as the line scanner. Calls count with
/// their definition, because a shell test that nothing calls does not run.
/// A call has its own key after a NUL: another NUL for a direct call, or the
/// command that receives the name. One cannot replace the other.
pub(super) fn scan<'a>(
    lines: impl IntoIterator<Item = &'a str>,
    test_path: bool,
    nested: bool,
    mut define: impl FnMut(&str, usize, usize),
) -> (Counts, Counts, Counts) {
    let lines: Vec<_> = lines.into_iter().collect();
    let (mut tests, mut assertions, mut skips) = (Counts::new(), Counts::new(), Counts::new());
    let merge = |to: &mut Counts, from: Counts| {
        for (key, count) in from {
            *to.entry(key).or_default() += count;
        }
    };
    for (index, segment) in lines.split(|line| *line == cases::HUNK).enumerate() {
        let mut source = segment.join("\n");
        source.push('\n');
        let mut reader = Reader {
            source: &source,
            at: 0,
            test_path,
            nested,
            frames: vec![Frame::new(None, 0)],
            unfinished: 0,
            substitutions: 0,
            braces: 0,
            heredocs: Vec::new(),
            embedded: 0,
            statement: Statement::default(),
            definitions: Vec::new(),
            calls: Counts::new(),
            assertions: Counts::new(),
            skips: Counts::new(),
        };
        reader.read();
        // A hunk can stop inside a statement. A complete file that does
        // not close its statements was misread and must not hide a change.
        let open = reader.frames.len() > 1 || !reader.heredocs.is_empty();
        reader.statement.asserts |= open && index == 0 && test_path;
        reader.finish();
        let (mut line, mut from) = (1, 0);
        for (name, start) in reader.definitions {
            let skipped = &source.as_bytes()[from..start];
            line += skipped.iter().filter(|byte| **byte == b'\n').count();
            from = start;
            let occurrence = tests.entry(name.clone()).or_default();
            *occurrence += 1;
            define(&name, *occurrence, line);
        }
        merge(&mut tests, reader.calls);
        merge(&mut assertions, reader.assertions);
        merge(&mut skips, reader.skips);
    }
    (tests, assertions, skips)
}

impl<'a> Reader<'a> {
    fn frame(&mut self) -> &mut Frame {
        self.frames.last_mut().expect("the outer frame stays open")
    }

    fn rest(&self) -> &'a str {
        &self.source[self.at..]
    }

    fn push(&mut self, open: Open, length: usize) {
        self.copy(length);
        self.enter(open);
    }

    fn enter(&mut self, open: Open) {
        self.substitutions += usize::from(open.substitutes());
        self.unfinished += usize::from(open.spans_lines());
        self.frames.push(Frame::new(Some(open), self.at));
        self.statement.continued = false;
        self.opened();
    }

    fn leave(&mut self) -> Frame {
        let frame = self.frames.pop().expect("the outer frame stays open");
        if let Some(open) = frame.open {
            self.substitutions -= usize::from(open.substitutes());
            self.unfinished -= usize::from(open.spans_lines());
        }
        frame
    }

    fn pop(&mut self, length: usize) {
        let frame = self.leave();
        let text = &self.source[frame.start..self.at];
        if matches!(frame.open, Some(Open::Single | Open::Ansi | Open::Double)) {
            let text = if frame.open == Some(Open::Double) {
                joined(text)
            } else {
                text.to_owned()
            };
            self.frame().word.push_str(&text);
            if text.contains('\n') || self.statement.program.is_some() {
                self.embed(text);
            }
        }
        self.copy(length);
    }

    fn embed(&mut self, text: String) {
        self.embedded += text.len();
        if self.embedded > MAX_EMBEDDED * self.source.len() {
            self.overflow();
        } else {
            self.statement.embedded.push(text);
        }
    }

    fn overflow(&mut self) {
        self.statement.asserts = true;
        self.statement.skips = true;
    }

    /// Keep source bytes that are data, or syntax with a fixed spelling.
    fn copy(&mut self, length: usize) {
        let text = &self.source[self.at..self.at + length];
        self.statement.text.push_str(text);
        self.at += length;
    }

    fn character(&self) -> usize {
        self.rest().chars().next().map_or(0, char::len_utf8)
    }

    fn escape(&self) -> usize {
        1 + self.rest()[1..].chars().next().map_or(0, char::len_utf8)
    }

    fn space(&mut self) {
        if !self.statement.text.is_empty() && !self.statement.text.ends_with(' ') {
            self.statement.text.push(' ');
        }
    }

    /// Conditions inside a substitution produce data for the outer command.
    fn assertion(&mut self) {
        self.statement.asserts |= self.test_path && self.substitutions == 0;
    }

    fn depth(&self) -> usize {
        self.braces + self.frames.len()
    }

    fn opened(&mut self) {
        let depth = self.depth();
        if let Some((outside, opened)) = &mut self.statement.helper {
            *opened |= depth > *outside;
        }
    }

    fn read(&mut self) {
        while self.at < self.source.len() {
            if self.frames.len() > MAX_FRAMES {
                self.overflow();
                return self.copy(self.source.len() - self.at);
            }
            match self.frame().open {
                Some(Open::Single) => self.quoted("'", false),
                Some(Open::Ansi) => self.quoted("'", true),
                Some(Open::Double) => {
                    if !self.expansion() {
                        self.quoted("\"", true);
                    }
                }
                Some(Open::Parameter) => self.parameter(),
                _ => self.code(),
            }
        }
    }

    fn quoted(&mut self, close: &str, escapes: bool) {
        if self.rest().starts_with(close) {
            self.pop(close.len());
        } else if close == "\"" && self.rest().starts_with("\\\n") {
            self.at += 2;
        } else {
            let length = if escapes && self.rest().starts_with('\\') {
                self.escape()
            } else {
                self.character()
            };
            self.copy(length);
        }
    }

    fn expansion(&mut self) -> bool {
        let rest = self.rest();
        let (open, length) = if rest.starts_with("$((") {
            (Open::Arithmetic, 3)
        } else if rest.starts_with("$(") {
            (Open::Substitution, 2)
        } else if rest.starts_with("${") {
            (Open::Parameter, 2)
        } else if rest.starts_with('`') {
            if self.frame().open == Some(Open::Backtick) {
                self.word();
                self.pop(1);
                return true;
            }
            (Open::Backtick, 1)
        } else {
            return false;
        };
        self.frame().word.push('$');
        self.push(open, length);
        true
    }

    fn parameter(&mut self) {
        let quoted =
            self.frames.len() > 1 && self.frames[self.frames.len() - 2].open == Some(Open::Double);
        if self.rest().starts_with('}') {
            self.pop(1);
        } else if self.rest().starts_with('"') {
            self.push(Open::Double, 1);
        } else if self.rest().starts_with('\'') && !quoted {
            self.push(Open::Single, 1);
        } else if self.rest().starts_with('\\') {
            let length = self.escape();
            self.copy(length);
        } else if !self.expansion() {
            let length = self.character();
            self.copy(length);
        }
    }

    fn code(&mut self) {
        use Open::{Arithmetic, Condition, Group, Substitution, Words};
        let rest = self.rest();
        let open = self.frame().open;
        if open == Some(Condition)
            && self.frame().plain == "]]"
            && rest.starts_with(|c: char| c.is_whitespace() || ";&|)".contains(c))
        {
            self.leave();
            return;
        }
        let at = self.at;
        // Operators are ordinary text in a condition, an array or a pattern.
        let list = self.frame().list;
        let text = matches!(open, Some(Condition | Arithmetic | Words));
        if rest.starts_with("\\\n") {
            // The shell joins both lines before it splits words.
            self.at += 2;
        } else if rest.starts_with('\\') {
            let length = self.escape();
            let frame = self.frame();
            frame.word.push_str(&rest[1..length]);
            frame.plain.push_str(&rest[..length]);
            self.copy(length);
        } else if rest.starts_with("$'") {
            self.push(Open::Ansi, 2);
        } else if rest.starts_with('\'') {
            self.push(Open::Single, 1);
        } else if rest.starts_with('"') {
            self.push(Open::Double, 1);
        } else if rest.starts_with('\n') {
            self.newline();
        } else if rest.starts_with(char::is_whitespace) {
            self.word();
            self.space();
            // A definition has already consumed its parentheses.
            if self.at == at {
                self.at += self.character();
            }
        } else if rest.starts_with('#') && self.frame().word.is_empty() && open != Some(Arithmetic)
        {
            self.at += rest.find('\n').unwrap_or(rest.len());
        } else if rest.starts_with("<<") && !rest.starts_with("<<<") && !text {
            self.word();
            self.heredoc();
        } else if rest.starts_with("<(") || rest.starts_with(">(") {
            self.word();
            self.push(Substitution, 2);
        } else if rest.starts_with(['<', '>']) {
            self.word();
            let length = rest.bytes().take_while(|b| b"<>&|".contains(b)).count();
            self.copy(length);
            self.frame().redirect = !text;
        } else if rest.starts_with("((") && self.frame().command && self.frame().word.is_empty() {
            self.assertion();
            self.frame().command = false;
            self.push(Arithmetic, 2);
        } else if rest.starts_with('(') {
            self.word();
            if self.at != at {
                return;
            }
            if open == Some(Condition) {
                self.append(1);
            } else if open == Some(Open::Case) && !list {
                self.copy(1);
            } else if self.frame().command && !self.source[..at].ends_with('=') {
                self.frame().command = false;
                self.push(Group, 1);
            } else {
                self.push(Words, 1);
            }
        } else if rest.starts_with(')') {
            self.close();
        } else if rest.starts_with(';') || (rest.starts_with(['&', '|']) && !rest.starts_with("&>"))
        {
            if text {
                self.append(1);
                return;
            }
            self.word();
            let mut length = 0;
            while let Some(byte) = rest.as_bytes().get(length) {
                length += match byte {
                    b';' | b'&' | b'|' => 1,
                    b'\\' if rest[length..].starts_with("\\\n") => 2,
                    _ => break,
                };
            }
            let operator = rest[..length].replace("\\\n", "");
            let operator = operator.as_str();
            if matches!(operator, "&&" | "||") && list {
                self.assertion();
            }
            let pattern = operator.starts_with(";;") || operator == ";&";
            let continued = list && matches!(operator, "&&" | "||" | "|" | "|&");
            self.statement.text.push_str(operator);
            self.at += length;
            self.statement.continued = continued;
            let frame = self.frame();
            if pattern && frame.open == Some(Open::Case) {
                frame.list = false;
            }
            frame.command = frame.list;
        } else if !self.expansion() {
            let length = self.character();
            self.append(length);
        }
    }

    fn append(&mut self, length: usize) {
        let text = &self.source[self.at..self.at + length];
        let frame = self.frames.last_mut().expect("the outer frame stays open");
        frame.word.push_str(text);
        frame.plain.push_str(text);
        self.copy(length);
    }

    fn close(&mut self) {
        self.word();
        let open = self.frame().open;
        match open {
            Some(Open::Arithmetic) if self.rest().starts_with("))") => self.pop(2),
            Some(Open::Group | Open::Substitution | Open::Words) => self.pop(1),
            Some(Open::Case) => {
                self.copy(1);
                let frame = self.frame();
                frame.list = true;
                frame.command = true;
            }
            Some(Open::Condition | Open::Arithmetic) => self.append(1),
            _ => {
                self.copy(1);
                let frame = self.frame();
                frame.command = frame.list;
            }
        }
    }

    fn newline(&mut self) {
        self.word();
        self.at += 1;
        for (end, tabs) in take(&mut self.heredocs) {
            let start = self.at;
            let mut length = self.rest().len();
            let mut next = self.source.len();
            let mut offset = 0;
            let mut closed = false;
            for line in self.rest().split_inclusive('\n') {
                let mut text = line.trim_end_matches('\n');
                if tabs {
                    text = text.trim_start_matches('\t');
                }
                if text == end {
                    length = offset;
                    next = start + offset + line.len();
                    closed = true;
                    break;
                }
                offset += line.len();
            }
            let body = &self.source[start..start + length];
            self.statement.text.push('\n');
            self.statement.text.push_str(body);
            self.embed(body.to_owned());
            self.at = next;
            if !closed {
                self.heredocs.push((end, tabs));
            }
        }
        let frame = self.frame();
        frame.command = frame.list;
        frame.redirect = false;
        let depth = self.depth();
        let helper = self
            .statement
            .helper
            .is_some_and(|(outside, opened)| !opened || depth > outside);
        if self.unfinished == 0 && !helper && !self.statement.continued {
            self.finish();
        } else {
            self.space();
        }
    }

    fn heredoc(&mut self) {
        let rest = &self.source[self.at + 2..];
        let tabs = rest.starts_with('-');
        let word = rest[usize::from(tabs)..].trim_start_matches([' ', '\t']);
        let length = word
            .find(|c: char| c.is_whitespace() || ";&|<>()".contains(c))
            .unwrap_or(word.len());
        let end = word[..length].replace(['\'', '"', '\\'], "");
        let total = self.source.len() - self.at - word.len() + length;
        self.copy(total);
        if !end.is_empty() {
            self.heredocs.push((end, tabs));
        }
    }

    fn finish(&mut self) {
        let statement = take(&mut self.statement);
        let text = statement.text.trim_end().to_owned();
        if statement.skips {
            *self.skips.entry(text.clone()).or_default() += 1;
        }
        if statement.asserts {
            *self.assertions.entry(text).or_default() += 1;
            return;
        }
        // The program in a string or a here-document has its own assertions.
        let language = statement.program.unwrap_or(Language::Other);
        for body in statement.embedded {
            let (_, assertions, skips) = if language == Language::Shell && !self.nested {
                scan(body.lines(), self.test_path, true, |_, _, _| {})
            } else if language == Language::Shell {
                signals(body.lines(), Language::Other, false)
            } else {
                signals(body.lines(), language, self.test_path)
            };
            for (to, from) in [(&mut self.assertions, assertions), (&mut self.skips, skips)] {
                for (key, count) in from {
                    *to.entry(key).or_default() += count;
                }
            }
        }
    }

    /// Classify the finished word. A definition also consumes its parentheses.
    fn word(&mut self) {
        let at = self.at;
        let quotes = self.source[..at].ends_with(['\'', '"']);
        let frame = self.frame();
        let word = take(&mut frame.word);
        let plain = take(&mut frame.plain);
        if word.is_empty() && !quotes {
            return;
        }
        let redirect = take(&mut frame.redirect);
        let command = frame.command;
        let open = frame.open;
        self.statement.continued = false;
        if open == Some(Open::Case) && word == "esac" {
            self.leave();
            self.frame().command = false;
            return;
        }
        if redirect || open == Some(Open::Condition) {
            return;
        }
        let after = self.rest().trim_start_matches([' ', '\t']);
        let parentheses = after
            .strip_prefix('(')
            .is_some_and(|rest| rest.trim_start_matches([' ', '\t']).starts_with(')'));
        if command {
            self.frame().head.clear();
        }
        let named = self.frame().head == "function";
        if plain == word && !word.contains('=') && ((command && parentheses) || named) {
            self.define(&word);
            if parentheses {
                self.at += self.rest().find(')').map_or(0, |close| close + 1);
                self.statement.text.push_str("()");
            }
            return;
        }
        self.program(&word);
        let name = word.starts_with("test_").then_some(&word).filter(|name| {
            name.chars()
                .all(|c| c.is_alphanumeric() || "_-:".contains(c))
        });
        if let Some(name) = name {
            let head = self.frame().head.as_str();
            // These use the name as text. `for test_name in` is a variable.
            let text = matches!(
                head,
                "local"
                    | "declare"
                    | "typeset"
                    | "export"
                    | "readonly"
                    | "read"
                    | "unset"
                    | "echo"
                    | "printf"
                    | "type"
                    | "for"
            );
            let call = (command || head.len() <= MAX_HEAD).then(|| {
                let head = if command { "\0" } else { head };
                format!("{name}\0{head}")
            });
            if self.test_path && !text {
                match call {
                    Some(call) => *self.calls.entry(call).or_default() += 1,
                    None => self.overflow(),
                }
            }
        } else if plain.contains("assert") {
            self.statement.asserts = true;
        }
        if self.frame().head == "for" {
            self.frame().head.clear();
        }
        if command {
            self.command(word);
        } else {
            self.argument(&word);
        }
    }

    fn define(&mut self, word: &str) {
        if word.starts_with("test_") {
            if self.test_path {
                self.definitions.push((word.to_owned(), self.at));
            }
        } else if word.contains("assert") || (self.test_path && fails(word)) {
            // A weaker helper weakens every test that uses it.
            self.statement.asserts = true;
            let depth = self.depth();
            self.statement.helper.get_or_insert((depth, false));
        }
        let frame = self.frame();
        frame.head.clear();
        frame.command = true;
    }

    fn program(&mut self, word: &str) {
        let name = word.rsplit('/').next().unwrap_or_default();
        let language = match name {
            "bash" | "sh" | "zsh" | "dash" | "ksh" => Language::Shell,
            "node" => Language::JavaScript,
            _ if name.starts_with("python") => Language::Python,
            _ => return,
        };
        self.statement.program.get_or_insert(language);
    }

    fn command(&mut self, word: String) {
        match word.as_str() {
            "if" | "elif" => return self.assertion(),
            "then" | "else" | "do" | "while" | "until" | "!" | "time" => return,
            "{" => {
                self.braces += 1;
                return self.opened();
            }
            "}" => self.braces = self.braces.saturating_sub(1),
            "[[" => {
                self.assertion();
                self.frame().command = false;
                return self.enter(Open::Condition);
            }
            "case" => {
                self.frame().command = false;
                return self.enter(Open::Case);
            }
            "test" | "[" | "grep" | "egrep" | "fgrep" | "rg" | "cmp" | "diff" => self.assertion(),
            "skip" => self.statement.skips |= self.test_path && self.substitutions == 0,
            _ => {
                let assignment = word.split_once('=').is_some_and(|(name, _)| {
                    !name.is_empty()
                        && name
                            .chars()
                            .all(|c| c.is_alphanumeric() || matches!(c, '_' | '[' | ']' | '+'))
                });
                if assignment {
                    return;
                }
                if fails(&word) {
                    self.assertion();
                }
            }
        }
        let frame = self.frame();
        frame.command = false;
        frame.head = word;
    }

    fn argument(&mut self, word: &str) {
        let option = word.starts_with('-') && !word.starts_with("--");
        match self.frame().head.as_str() {
            "exit" if word == "77" => {
                self.statement.skips |= self.test_path && self.substitutions == 0;
            }
            "exit" | "return" if word != "0" => self.assertion(),
            "set" if (option && word.contains('e')) || word == "errexit" => self.assertion(),
            "jq" if (option && word.contains('e')) || word == "--exit-status" => self.assertion(),
            _ => {}
        }
    }
}

/// Double-quoted text without its line continuations.
fn joined(text: &str) -> String {
    let (mut joined, mut rest) = (String::new(), text);
    while let Some(at) = rest.find('\\') {
        let length = 1 + rest[at + 1..].chars().next().map_or(0, char::len_utf8);
        let (before, after) = rest.split_at(at + length);
        joined.push_str(before.strip_suffix("\\\n").unwrap_or(before));
        rest = after;
    }
    joined + rest
}

fn fails(name: &str) -> bool {
    name == "die"
        || ["fail", "expect", "refute"]
            .iter()
            .any(|prefix| name.starts_with(prefix))
}
