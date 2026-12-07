//! Launch profile identifier syntax.

pub(super) fn valid_agent_profile_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.bytes().enumerate().all(|(index, byte)| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || (index > 0 && byte == b'-')
        })
}
