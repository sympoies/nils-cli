//! Recognize evidence only in a known module, with a known registration.
//! Discovery stays broader so an uncertain test can still be reported.
use super::scopes::{compact, identifier, strip_rust_visibility};

#[derive(Default)]
struct Item {
    registered: bool,
    /// Has a test attribute, including one from an unknown framework.
    test: bool,
    unknown: bool,
}

impl Item {
    fn attributes<'a>(&mut self, mut text: &'a str, module: &mut bool) -> &'a str {
        while let Some(rest) = text.strip_prefix('#') {
            let inner = rest.starts_with('!');
            let Some((attribute, tail)) = rest
                .strip_prefix('!')
                .unwrap_or(rest)
                .strip_prefix('[')
                .and_then(|s| s.split_once(']'))
            else {
                // A split opener could govern the entire enclosing module.
                *module = false;
                return "";
            };
            let attr = compact(attribute);
            let name = attr.split('(').next().unwrap_or_default();
            self.test |= matches!(
                name.rsplit("::").next(),
                Some("test" | "rstest" | "test_case")
            );
            match name {
                "allow" | "warn" | "deny" | "forbid" => {}
                "cfg" if attr == "cfg(test)" => {}
                _ if inner => *module = false,
                "test" | "tokio::test" | "async_std::test" | "rstest" | "test_case" => {
                    self.registered = true;
                }
                "case" | "should_panic" => {}
                _ => self.unknown = true,
            }
            text = tail.trim_start();
        }
        text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Registration {
    Registered,
    /// A test whose other attributes or module can keep it from running.
    /// This is enough to list it, but not to prove that a move keeps it.
    Conditional,
    Nested,
    Unknown,
}

enum Scope {
    Module(bool),
    Group(u8),
}

#[derive(Default)]
pub(super) struct Rust {
    stack: Vec<Scope>,
    item: Item,
    invalid: bool,
}

impl Rust {
    /// A module may contain items. Every other delimiter opens a token
    /// group, where even a semicolon or a complete item is just input.
    pub(super) fn line(&mut self, code: &str) -> Registration {
        use Scope::{Group, Module};
        if self.invalid {
            return Registration::Unknown;
        }
        if self.stack.is_empty() {
            self.stack.push(Module(true));
        }
        let mut result = if matches!(self.stack.last(), Some(Group(_))) {
            Registration::Nested
        } else {
            Registration::Unknown
        };
        for piece in code.split_inclusive(['{', '}', ';']) {
            let mut inline = None;
            if let Some(Module(module)) = self.stack.last_mut() {
                let text = self.item.attributes(piece.trim(), module);
                let declaration = strip_rust_visibility(text);
                let known = *module && !self.item.unknown;
                let function = declaration.strip_prefix("async ").unwrap_or(declaration);
                if self.item.test && function.starts_with("fn ") {
                    result = if known && self.item.registered {
                        Registration::Registered
                    } else {
                        Registration::Conditional
                    };
                }
                if let Some(rest) = declaration.strip_prefix("mod ") {
                    let rest = rest.trim_start();
                    if identifier(rest).is_some_and(|name| rest[name.len()..].trim() == "{") {
                        inline = Some(known && !self.item.registered);
                    }
                }
                if !text.is_empty() {
                    self.item.unknown = true;
                }
            }
            for byte in piece.bytes() {
                match byte {
                    b'(' => self.stack.push(Group(b')')),
                    b'[' => self.stack.push(Group(b']')),
                    b'{' => {
                        self.stack.push(inline.map_or(Group(b'}'), Module));
                        self.item = Item::default();
                    }
                    b')' | b']' | b'}' => {
                        let matched = match self.stack.pop() {
                            Some(Group(close)) => close == byte,
                            Some(Module(_)) => byte == b'}' && !self.stack.is_empty(),
                            None => false,
                        };
                        if !matched {
                            self.invalid = true;
                            return Registration::Unknown;
                        }
                        if byte == b'}' {
                            self.item = Item::default();
                        }
                    }
                    b';' if matches!(self.stack.last(), Some(Module(_))) => {
                        self.item = Item::default();
                    }
                    _ => {}
                }
            }
        }
        result
    }
}
