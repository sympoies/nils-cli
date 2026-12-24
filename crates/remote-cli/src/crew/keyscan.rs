//! Host-key verification for a crew route.
//!
//! Crew vouches for a host with a SHA256 fingerprint, not a key. The wrapper
//! scans the destination with `ssh-keyscan`, hashes each scanned key's public
//! blob, and trusts only a key whose type and fingerprint equal crew's. Nothing
//! the scanner prints is trusted on its own: no match is a refusal.

use std::fs::File;
use std::os::unix::fs::FileExt;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use sha2::{Digest, Sha256};

use super::wire::KeyReference;
use super::{HOST_KEY_MISMATCH, HOST_KEY_SCAN_FAILED};
use crate::Failure;

const MAX_OUTPUT_BYTES: u64 = 64 * 1024;
/// ssh-keyscan tries up to three key types, each with its own connect
/// timeout; the grace covers process start and output.
const KEY_TYPES: u32 = 3;
const GRACE: Duration = Duration::from_secs(2);

/// A scanned public key whose type and fingerprint matched crew's.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct HostKey {
    pub algorithm: String,
    pub base64: String,
}

pub(super) fn scan_and_verify(
    hostname: &str,
    port: u16,
    connect_timeout: u32,
    expected: &KeyReference,
) -> Result<HostKey, Failure> {
    let output = scan(hostname, port, connect_timeout)?;
    select_matching(&String::from_utf8_lossy(&output), expected)
}

/// Pick the scanned key with crew's type and fingerprint. No usable key at all is a
/// failed scan; usable keys that all differ are a mismatch.
fn select_matching(output: &str, expected: &KeyReference) -> Result<HostKey, Failure> {
    let mut scanned = false;
    for line in output.lines() {
        let mut fields = line.split_whitespace();
        let (Some(first), Some(algorithm), Some(encoded)) =
            (fields.next(), fields.next(), fields.next())
        else {
            continue;
        };
        if first.starts_with('#') {
            continue;
        }
        let Ok(blob) = STANDARD.decode(encoded) else {
            continue;
        };
        // The declared type must be the one inside the blob, or the line
        // would name a different key type than the one that was hashed.
        if blob_type(&blob) != Some(algorithm.as_bytes()) {
            continue;
        }
        scanned = true;
        let digest = STANDARD_NO_PAD.encode(Sha256::digest(&blob));
        if expected.key_type == algorithm
            && expected.fingerprint.strip_prefix("SHA256:") == Some(digest.as_str())
        {
            return Ok(HostKey {
                algorithm: algorithm.to_string(),
                base64: encoded.to_string(),
            });
        }
    }
    Err(if scanned {
        HOST_KEY_MISMATCH
    } else {
        HOST_KEY_SCAN_FAILED
    })
}

/// The key type string that opens an SSH public-key blob.
fn blob_type(blob: &[u8]) -> Option<&[u8]> {
    let len = u32::from_be_bytes(blob.get(..4)?.try_into().ok()?) as usize;
    blob.get(4..4usize.checked_add(len)?)
}

fn scan(hostname: &str, port: u16, connect_timeout: u32) -> Result<Vec<u8>, Failure> {
    let stdout = tempfile::tempfile().map_err(|_| HOST_KEY_SCAN_FAILED)?;
    let mut command = Command::new("ssh-keyscan");
    super::env::scrub(&mut command);
    let mut child = command
        .args(["-T", &connect_timeout.to_string(), "-p", &port.to_string()])
        .args(["--", hostname])
        .stdin(Stdio::null())
        .stdout(stdout.try_clone().map_err(|_| HOST_KEY_SCAN_FAILED)?)
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|_| HOST_KEY_SCAN_FAILED)?;

    // The exit status is deliberately ignored: ssh-keyscan fails when any
    // key type is missing on the host even though another one printed.
    let deadline = Instant::now()
        + Duration::from_secs(u64::from(connect_timeout) * u64::from(KEY_TYPES))
        + GRACE;
    wait(&mut child, deadline)?;
    read(&stdout).map_err(|_| HOST_KEY_SCAN_FAILED)
}

fn wait(child: &mut Child, deadline: Instant) -> Result<(), Failure> {
    loop {
        match child.try_wait() {
            Ok(Some(_)) => return Ok(()),
            Ok(None) if Instant::now() < deadline => thread::sleep(Duration::from_millis(10)),
            _ => {
                // SAFETY: The unreaped child leads its own process group.
                if unsafe { libc::kill(-(child.id() as i32), libc::SIGKILL) } != 0 {
                    let _ = child.kill();
                }
                let _ = child.wait();
                return Err(HOST_KEY_SCAN_FAILED);
            }
        }
    }
}

fn read(file: &File) -> std::io::Result<Vec<u8>> {
    let len = file.metadata()?.len().min(MAX_OUTPUT_BYTES) as usize;
    let mut output = vec![0; len];
    file.read_exact_at(&mut output, 0)?;
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pretty_assertions::assert_eq;

    const KEY: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJFukuemVJg5Y2Njfxm4FT16ywoZtPYuEwdpQZ7p56zk";
    const FINGERPRINT: &str = "SHA256:N7FaXnvIuL2i1nzCtgsZ6sHV2qxP44QbQKzsGzx+rQ8";
    const OTHER: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIPatLeYnthNdXo4uy1IBPFHsFQGOurCIFiftWmnkV5XS";

    fn expected(key_type: &str, fingerprint: &str) -> KeyReference {
        KeyReference {
            key_type: key_type.into(),
            fingerprint: fingerprint.into(),
        }
    }

    #[test]
    fn only_the_key_with_crews_fingerprint_is_selected() {
        let output = format!("# banner\nh ssh-ed25519 {OTHER}\nh ssh-ed25519 {KEY}\n");
        assert_eq!(
            select_matching(&output, &expected("ssh-ed25519", FINGERPRINT)),
            Ok(HostKey {
                algorithm: "ssh-ed25519".into(),
                base64: KEY.into()
            })
        );
    }

    #[test]
    fn distinguishes_a_mismatch_from_a_scan_without_usable_keys() {
        let other = format!("h ssh-ed25519 {OTHER}\n");
        let expected = expected("ssh-ed25519", FINGERPRINT);
        assert_eq!(select_matching(&other, &expected), Err(HOST_KEY_MISMATCH));
        for unusable in [
            "",
            "# only a comment\n",
            "h ssh-ed25519\n",
            "h ssh-ed25519 !!!\n",
            // Right bytes, wrong declared type: not trusted.
            &format!("h ssh-rsa {KEY}\n"),
            // Not a blob at all.
            "h ssh-ed25519 AAAA\n",
        ] {
            assert_eq!(
                select_matching(unusable, &expected),
                Err(HOST_KEY_SCAN_FAILED),
                "{unusable:?}"
            );
        }
    }

    #[test]
    fn a_fingerprint_without_the_sha256_prefix_never_matches() {
        let output = format!("h ssh-ed25519 {KEY}\n");
        let bare = FINGERPRINT.strip_prefix("SHA256:").unwrap();
        assert_eq!(
            select_matching(&output, &expected("ssh-ed25519", bare)),
            Err(HOST_KEY_MISMATCH)
        );
    }

    #[test]
    fn the_right_fingerprint_with_another_type_never_matches() {
        let output = format!("h ssh-ed25519 {KEY}\n");
        assert_eq!(
            select_matching(&output, &expected("ssh-rsa", FINGERPRINT)),
            Err(HOST_KEY_MISMATCH)
        );
    }
}
