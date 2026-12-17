//! The per-run private ssh config and known_hosts for a verified route.
//!
//! The directory is mode 0700 and removed when the guard drops, so it covers
//! success, failure, the local deadline and handled interruptions alike.

use std::fs::{OpenOptions, Permissions};
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use tempfile::TempDir;

use super::Verified;
use crate::Failure;
use crate::transport::LOCAL_IO;

const REDACTED: &[u8] = b"<crew-config>";

pub(crate) struct Composed {
    dir: TempDir,
    config: PathBuf,
}

impl Composed {
    /// The file for `ssh -F`.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Replace the private directory path in captured ssh output.
    pub fn redact(&self, output: &mut Vec<u8>) {
        let dir = self.dir.path().as_os_str().as_encoded_bytes();
        let mut redacted = Vec::with_capacity(output.len());
        let mut rest = output.as_slice();
        while let Some(at) = rest.windows(dir.len()).position(|window| window == dir) {
            redacted.extend_from_slice(&rest[..at]);
            redacted.extend_from_slice(REDACTED);
            rest = &rest[at + dir.len()..];
        }
        redacted.extend_from_slice(rest);
        *output = redacted;
    }
}

pub(crate) fn compose(verified: &Verified) -> Result<Composed, Failure> {
    let dir = tempfile::Builder::new()
        .prefix("remote-cli-crew-")
        // tempfile's default follows the umask.
        .permissions(Permissions::from_mode(0o700))
        .tempdir()
        .map_err(|_| LOCAL_IO)?;
    let known_hosts = dir.path().join("known_hosts");
    let config = dir.path().join("ssh_config");
    // ssh would expand tokens or split on whitespace in the path it reads
    // from the file, and the wrapper never uses `-o` to avoid that.
    let path = known_hosts.to_str().ok_or(LOCAL_IO)?;
    if !path
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-' | b'+'))
    {
        return Err(LOCAL_IO);
    }

    private_file(
        &known_hosts,
        &format!(
            "{} {} {}\n",
            verified.route.settings.host_key_alias, verified.key.algorithm, verified.key.base64
        ),
    )?;
    // ssh keeps the first value it finds. Crew's config is first and
    // verbatim; the wrapper only adds the directives crew never sets.
    let mut text = verified.route.config.clone();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!(
        "\nHost *\n    UserKnownHostsFile {path}\n    GlobalKnownHostsFile /dev/null\n"
    ));
    private_file(&config, &text)?;
    Ok(Composed { dir, config })
}

fn private_file(path: &Path, contents: &str) -> Result<(), Failure> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .and_then(|mut file| file.write_all(contents.as_bytes()))
        .map_err(|_| LOCAL_IO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    #[test]
    fn redaction_replaces_every_occurrence_of_the_private_directory() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().display().to_string();
        let composed = Composed {
            config: dir.path().join("ssh_config"),
            dir: TempDir::new_in(dir.path()).unwrap(),
        };
        let inner = composed.dir.path().display().to_string();
        let mut output = format!("a {inner}/x and {inner}\n{path} stays").into_bytes();
        composed.redact(&mut output);
        assert_eq!(
            String::from_utf8(output).unwrap(),
            format!("a <crew-config>/x and <crew-config>\n{path} stays")
        );
    }
}
