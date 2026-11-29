//! A throwaway RSA key generated for the current test run, for tests that sign
//! RS256 tokens. Nothing is committed or reused across runs, and it is never a real key.
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeyPair, KeySize};
use aws_lc_rs::signature::KeyPair as _;
use base64::Engine;
use std::sync::OnceLock;

pub struct RsaTestKey {
    /// PKCS#8 private key, PEM encoded.
    pub pem: String,
    /// PKCS#1 `RSAPublicKey` DER, as `jsonwebtoken::DecodingKey::from_rsa_der` expects.
    pub public_der: Vec<u8>,
}

pub fn rsa_test_key() -> &'static RsaTestKey {
    static KEY: OnceLock<RsaTestKey> = OnceLock::new();
    KEY.get_or_init(|| {
        let pair = KeyPair::generate(KeySize::Rsa2048).expect("generate test RSA key");
        let der = AsDer::<Pkcs8V1Der>::as_der(&pair).expect("encode test RSA key");
        let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
        let lines: Vec<_> = body
            .as_bytes()
            .chunks(64)
            .map(|line| std::str::from_utf8(line).expect("base64 is ASCII"))
            .collect();
        RsaTestKey {
            // The markers are assembled so no key-shaped literal is committed.
            pem: format!(
                "{BEGIN}\n{}\n{END}\n",
                lines.join("\n"),
                BEGIN = concat!("-----BEGIN ", "PRIVATE KEY", "-----"),
                END = concat!("-----END ", "PRIVATE KEY", "-----"),
            ),
            public_der: pair.public_key().as_ref().to_vec(),
        }
    })
}
