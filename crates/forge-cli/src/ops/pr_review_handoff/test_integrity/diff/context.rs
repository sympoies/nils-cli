//! Recognize evidence only in a known module, with a known registration.
//! Discovery stays broader so an uncertain test can still be reported.
use super::scopes::{compact, identifier, strip_rust_visibility};

#[derive(Default)]
struct Item {
    registered: bool,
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

/// Only an explicit inline module opener can introduce another eligible scope.
/// Function bodies, closures, impls, macros and anonymous blocks cannot.
pub(super) fn rust_tests(lines: &[String]) -> Vec<bool> {
    let mut modules = vec![true];
    let mut item = Item::default();
    let mut eligible = vec![false; lines.len()];
    for (line, code) in lines.iter().enumerate() {
        for piece in code.split_inclusive(['{', '}', ';']) {
            let Some(module) = modules.last_mut() else {
                return eligible;
            };
            let text = item.attributes(piece.trim(), module);
            let declaration = strip_rust_visibility(text);
            let known = *module && !item.unknown;
            let function = declaration.strip_prefix("async ").unwrap_or(declaration);
            if known && item.registered && function.starts_with("fn ") {
                eligible[line] = true;
            }
            match piece.as_bytes().last() {
                Some(b'{') => {
                    let inline = declaration.strip_prefix("mod ").is_some_and(|rest| {
                        let rest = rest.trim_start();
                        identifier(rest).is_some_and(|name| rest[name.len()..].trim() == "{")
                    });
                    modules.push(known && inline && !item.registered);
                }
                Some(b'}') => {
                    modules.pop();
                }
                Some(b';') => {}
                _ => {
                    // Do not attach a pending attribute to an unrelated item.
                    if !text.is_empty() {
                        item.unknown = true;
                    }
                    continue;
                }
            }
            item = Item::default();
        }
    }
    eligible
}
