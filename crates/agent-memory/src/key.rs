//! The dedup key.

use crate::row::Cls;

/// First 16 hex characters of the SHA-256 of the trimmed raw text.
pub fn text_key(_text: &str) -> String {
    String::new()
}

/// `<turn id>#<text key>`.
pub fn human_component(_turn_id: &str, _text: &str) -> String {
    String::new()
}

/// Hex SHA-256 of `<harness>|<provider_session_id>|<component>|<cls>`.
pub fn dedup_id(_harness: &str, _provider_session_id: &str, _component: &str, _cls: Cls) -> String {
    String::new()
}
