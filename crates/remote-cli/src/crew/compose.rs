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

const CONFIG_LABEL: &[u8] = b"<crew-config>";
const IDENTITY_LABEL: &[u8] = b"<identity-file>";

pub(crate) struct Composed {
    /// Removed on drop.
    _dir: TempDir,
    config: PathBuf,
    /// Paths that must not reach any output, each with its replacement. The
    /// first match wins, so a longer path comes before its own prefix.
    private: Vec<(Vec<u8>, &'static [u8])>,
}

impl Composed {
    /// The file for `ssh -F`.
    pub fn config(&self) -> &Path {
        &self.config
    }

    /// Replace the private directory and the client's key paths in captured
    /// ssh output.
    pub fn redact(&self, output: &mut Vec<u8>) {
        let mut redacted = Vec::with_capacity(output.len());
        let mut rest = output.as_slice();
        while let Some(byte) = rest.first() {
            let found = self.private.iter().find(|(path, _)| rest.starts_with(path));
            if let Some((path, label)) = found {
                redacted.extend_from_slice(label);
                rest = &rest[path.len()..];
            } else {
                redacted.push(*byte);
                rest = &rest[1..];
            }
        }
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
    // verbatim; the wrapper only adds the directives crew must not set.
    let mut text = verified.route.config.clone();
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&format!(
        "\nHost *\n    UserKnownHostsFile {path}\n    GlobalKnownHostsFile /dev/null\n{}",
        verified.identity.directives()
    ));
    private_file(&config, &text)?;
    let mut private = vec![(
        dir.path().as_os_str().as_encoded_bytes().to_vec(),
        CONFIG_LABEL,
    )];
    let identity = verified.identity.printed().iter();
    private.extend(identity.map(|path| (path.clone(), IDENTITY_LABEL)));
    Ok(Composed {
        _dir: dir,
        config,
        private,
    })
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
    fn redaction_replaces_every_occurrence_of_a_private_path() {
        let composed = Composed {
            _dir: tempfile::tempdir().unwrap(),
            config: PathBuf::new(),
            private: vec![
                (b"/run/dir".to_vec(), CONFIG_LABEL),
                (b"/keys/id_two".to_vec(), IDENTITY_LABEL),
                (b"/keys/id".to_vec(), IDENTITY_LABEL),
            ],
        };
        let mut output =
            b"a /run/dir/x and /run/dir\n/keys/id_two /keys/id.pub\xff /run stays".to_vec();
        composed.redact(&mut output);
        assert_eq!(
            output,
            b"a <crew-config>/x and <crew-config>\n<identity-file> <identity-file>.pub\xff /run stays"
        );
    }
}
