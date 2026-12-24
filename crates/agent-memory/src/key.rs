//! The dedup key (spec section "Dedup key").

use sha2::{Digest, Sha256};

use crate::row::Cls;

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// First 16 hex characters of the SHA-256 of the trimmed raw text.
pub fn text_key(text: &str) -> String {
    sha256_hex(text.trim().as_bytes())[..16].to_string()
}

/// `<turn id>#<text key>`, the turn component of a `human` row.
pub fn human_component(turn_id: &str, text: &str) -> String {
    format!("{turn_id}#{}", text_key(text))
}

/// Hex SHA-256 of `<harness>|<provider_session_id>|<component>|<cls>`.
pub fn dedup_id(harness: &str, provider_session_id: &str, component: &str, cls: Cls) -> String {
    sha256_hex(
        format!(
            "{harness}|{provider_session_id}|{component}|{}",
            cls.as_str()
        )
        .as_bytes(),
    )
}
