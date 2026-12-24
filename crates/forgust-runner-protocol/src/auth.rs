//! Runner authentication: a key pair per runner, a signed challenge on each connection.
//!
//! At registration the runner sends its ML-DSA-65 public key (post-quantum). On every
//! connection the server sends a random nonce ([`crate::ServerMsg::Challenge`])
//! and the runner signs [`challenge_payload`]. The payload binds the signature
//! to this instance, this runner and this protocol version, so it can't be
//! replayed elsewhere. Signing and verifying stay with the two sides (they
//! already depend on a signature library); this crate only fixes the bytes.
//!
//! Runners registered before ML-DSA have an Ed25519 key: on its next
//! connection such a runner sends its new key too ([`KeyUpgrade`]), signed by
//! the old one, and the server keeps the new one alone.

use serde::{Deserialize, Serialize};

/// Length of the server's nonce, in bytes.
pub const NONCE_LEN: usize = 32;

/// Key algorithms a runner key may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAlg {
    /// Runners registered by 0.15 or older: only to move to the other.
    Ed25519,
    #[serde(rename = "ml_dsa_65")]
    MlDsa65,
}

/// A runner's public key, as registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKey {
    pub alg: KeyAlg,
    /// The raw key, hex-encoded (1952 bytes for ML-DSA-65).
    pub key: String,
}

/// A runner's new key, which its Ed25519 one vouches for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyUpgrade {
    pub public_key: PublicKey,
    /// Of [`upgrade_payload`], by the Ed25519 key, hex-encoded.
    pub signature: String,
}

/// The instance URL as both sides must spell it: no trailing slash.
pub fn normalize_url(url: &str) -> &str {
    url.trim_end_matches('/')
}

/// The bytes a runner signs to answer a challenge.
pub fn challenge_payload(server_url: &str, runner_id: i64, nonce: &[u8]) -> Vec<u8> {
    format!(
        "forgust-runner-auth\nprotocol={}\nurl={}\nrunner={}\nnonce={}\n",
        crate::PROTOCOL_VERSION,
        normalize_url(server_url),
        runner_id,
        hex::encode(nonce)
    )
    .into_bytes()
}

/// The bytes an Ed25519 key signs to be replaced by `new_key` (raw).
pub fn upgrade_payload(server_url: &str, runner_id: i64, nonce: &[u8], new_key: &[u8]) -> Vec<u8> {
    let mut p = challenge_payload(server_url, runner_id, nonce);
    p.extend_from_slice(format!("new-key={}\n", fingerprint(new_key)).as_bytes());
    p
}

/// What names a certificate authority (or a key): the SHA-256 of its DER (its bytes), in hex.
pub fn fingerprint(der: &[u8]) -> String {
    use sha2::Digest;
    hex::encode(sha2::Sha256::digest(der))
}

const RUNNER_TOKEN: &str = "fgrt-";

/// `fgrt-<secret>` with the authority's fingerprint: `fgrt-<fingerprint>.<secret>`.
pub fn pinned_token(token: &str, fingerprint: &str) -> String {
    format!("{RUNNER_TOKEN}{fingerprint}.{}", token.strip_prefix(RUNNER_TOKEN).unwrap_or(token))
}

/// The token to send, and the fingerprint it came with, if any.
pub fn split_token(token: &str) -> (String, Option<String>) {
    let pinned = token.strip_prefix(RUNNER_TOKEN).and_then(|t| t.split_once('.'));
    match pinned {
        Some((fp, secret)) => (format!("{RUNNER_TOKEN}{secret}"), Some(fp.to_ascii_lowercase())),
        None => (token.to_owned(), None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_carries_a_fingerprint() {
        let fp = fingerprint(b"der");
        assert_eq!(split_token(&pinned_token("fgrt-abcd", &fp)), ("fgrt-abcd".into(), Some(fp)));
        assert_eq!(split_token("fgrt-abcd"), ("fgrt-abcd".into(), None));
    }

    #[test]
    fn payload_binds_url_runner_and_nonce() {
        let (nonce, other): ([u8; NONCE_LEN], [u8; NONCE_LEN]) = (rand::random(), rand::random());
        let a = challenge_payload("https://forge.example/", 7, &nonce);
        assert_eq!(a, challenge_payload("https://forge.example", 7, &nonce));
        assert_ne!(a, challenge_payload("https://other.example", 7, &nonce));
        assert_ne!(a, challenge_payload("https://forge.example", 8, &nonce));
        assert_ne!(a, challenge_payload("https://forge.example", 7, &other));
    }
}
