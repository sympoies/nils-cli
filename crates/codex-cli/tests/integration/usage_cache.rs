use sha2::{Digest, Sha256};

pub(super) fn sha256_hex(input: &[u8]) -> String {
    use std::fmt::Write as _;
    let mut output = String::with_capacity(64);
    for byte in Sha256::digest(input) {
        write!(&mut output, "{byte:02x}").expect("write to string");
    }
    output
}

/// Supply the same synthetic subject to fixtures with opaque access tokens.
pub(super) fn identified(login: &str) -> String {
    let mut value: serde_json::Value = serde_json::from_str(login).expect("fixture");
    let subject = "eyJzdWIiOiJ1c2VyXzEyMyJ9";
    value["tokens"]["id_token"] = format!("e30.{subject}.sig").into();
    value.to_string()
}

pub(super) fn bound(account: &str, data: &str) -> String {
    let digest = sha256_hex(format!("user_123::{account}").as_bytes());
    format!("identity_sha256={digest}\n{data}")
}
