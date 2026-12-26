//! The client's own identity settings for a crew alias.
//!
//! Crew never sends a key or a key path, so the wrapper asks the local ssh
//! configuration which keys to offer. `ssh -G` prints the effective settings
//! without connecting. Only `IdentityFile` and `IdentitiesOnly` are read; the
//! destination, user, port and host key still come from crew alone.

use std::cmp::Reverse;
use std::ffi::{CStr, CString};
use std::mem::MaybeUninit;
use std::process::Command;
use std::ptr;
use std::time::Duration;

use nils_common::cli_contract::exit;

use super::child;
use crate::Failure;

/// `ssh -G` is local, but it runs the user's own `Match exec` commands.
const LIMIT: Duration = Duration::from_secs(5);

/// Deliberately not `Debug`: a key path must never reach a log line.
pub(crate) struct Identity {
    files: Vec<String>,
    only: &'static str,
    printed: Vec<Vec<u8>>,
}

pub(super) fn read(alias: &str) -> Result<Identity, Failure> {
    let mut ssh = Command::new("ssh");
    ssh.args(["-T", "-G", "--", alias]);
    child::run(ssh, LIMIT)
        // Output that reached the limit may be missing an identity line.
        .filter(|(status, output)| status.success() && output.len() < child::MAX_OUTPUT_BYTES)
        .and_then(|(_, output)| Identity::parse(&output))
        .ok_or_else(|| {
            Failure::owned(
                exit::UNAVAILABLE,
                "crew-local-identity",
                format!("The local ssh configuration gave no usable identity settings for {alias}"),
            )
        })
}

impl Identity {
    fn parse(output: &[u8]) -> Option<Self> {
        let mut files = Vec::new();
        let mut only = None;
        for line in output.split(|byte| *byte == b'\n') {
            if let Some(value) = line.strip_prefix(b"identityfile ") {
                let value = std::str::from_utf8(value).ok()?;
                files.push(value.to_string());
            } else if let Some(value) = line.strip_prefix(b"identitiesonly ") {
                only = Some(match value {
                    b"yes" => "yes",
                    b"no" => "no",
                    _ => return None,
                });
            }
        }
        if files.is_empty() || !files.iter().all(|file| literal(file)) {
            return None;
        }
        Some(Self {
            printed: printed_forms(&files)?,
            files,
            only: only?,
        })
    }

    /// The lines for the wrapper's own `Host *` block.
    pub fn directives(&self) -> String {
        let mut lines = String::new();
        for file in &self.files {
            lines.push_str(&format!("    IdentityFile \"{file}\"\n"));
        }
        lines + &format!("    IdentitiesOnly {}\n", self.only)
    }

    /// Every form in which ssh may print a configured key path, longest
    /// first, so that a path is never cut short by one that is its prefix.
    pub fn printed(&self) -> &[Vec<u8>] {
        &self.printed
    }
}

/// Whether ssh reads `value` between double quotes as exactly itself. It
/// would expand `%` tokens and `$` variables, and `"` and `\` end or escape
/// the quoted text.
fn literal(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|c| c.is_control() || matches!(c, '%' | '$' | '"' | '\\'))
}

fn printed_forms(files: &[String]) -> Option<Vec<Vec<u8>>> {
    let mut forms = Vec::new();
    // `none` is ssh's word for no key, not a path.
    for file in files.iter().filter(|file| *file != "none") {
        for path in [file.clone().into_bytes(), expand_tilde(file)?] {
            forms.push(escape_non_ascii(&path));
            forms.push(path);
        }
    }
    forms.sort_by_key(|form| Reverse(form.len()));
    Some(forms)
}

/// Outside a UTF-8 locale ssh logs every non-ASCII byte as `\ooo`.
fn escape_non_ascii(path: &[u8]) -> Vec<u8> {
    let mut escaped = Vec::with_capacity(path.len());
    for byte in path {
        if byte.is_ascii() {
            escaped.push(*byte);
        } else {
            escaped.extend_from_slice(format!("\\{byte:03o}").as_bytes());
        }
    }
    escaped
}

/// Expand a leading `~` or `~user` as ssh does, from the passwd entry and
/// never from `HOME`. An unknown user is `None`: ssh could not use it either.
fn expand_tilde(path: &str) -> Option<Vec<u8>> {
    let Some(rest) = path.strip_prefix('~') else {
        return Some(path.as_bytes().to_vec());
    };
    let (user, rest) = rest.split_once('/').unwrap_or((rest, ""));
    let mut expanded = home(user)?;
    if !expanded.ends_with(b"/") {
        expanded.push(b'/');
    }
    expanded.extend_from_slice(rest.trim_start_matches('/').as_bytes());
    Some(expanded)
}

/// The home directory of `user`, or of the current user when it is empty.
fn home(user: &str) -> Option<Vec<u8>> {
    let name = CString::new(user).ok()?;
    let mut entry = MaybeUninit::<libc::passwd>::uninit();
    let mut buffer = vec![0; 16 * 1024];
    let mut found = ptr::null_mut();
    // SAFETY: Every pointer is valid for the call, and the length is the
    // buffer's own.
    let status = unsafe {
        if user.is_empty() {
            libc::getpwuid_r(
                libc::getuid(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        } else {
            libc::getpwnam_r(
                name.as_ptr(),
                entry.as_mut_ptr(),
                buffer.as_mut_ptr(),
                buffer.len(),
                &mut found,
            )
        }
    };
    if status != 0 || found.is_null() {
        return None;
    }
    // SAFETY: On success `found` points at the filled `entry`, whose strings
    // live in `buffer`. Both are still alive here.
    Some(
        unsafe { CStr::from_ptr((*found).pw_dir) }
            .to_bytes()
            .to_vec(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn printed_forms_cover_tilde_expansion_and_octal_escapes() {
        let identity =
            Identity::parse("identitiesonly no\nidentityfile ~root/clé\n".as_bytes()).unwrap();
        let home = String::from_utf8(home("root").unwrap()).unwrap();
        let printed: Vec<_> = identity
            .printed()
            .iter()
            .map(|form| String::from_utf8(form.clone()).unwrap())
            .collect();
        for form in [
            "~root/clé".to_string(),
            "~root/cl\\303\\251".to_string(),
            format!("{home}/clé"),
            format!("{home}/cl\\303\\251"),
        ] {
            assert!(printed.contains(&form), "{form} not in {printed:?}");
        }
        assert_eq!(printed.len(), 4);
    }
}
