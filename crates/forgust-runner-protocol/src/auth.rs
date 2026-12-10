//! Runner authentication: a key pair per runner, a signed challenge on each connection.
//!
//! At registration the runner sends its Ed25519 public key. On every
//! connection the server sends a random nonce ([`crate::ServerMsg::Challenge`])
//! and the runner signs [`challenge_payload`]. The payload binds the signature
//! to this instance, this runner and this protocol version, so it can't be
//! replayed elsewhere. Signing and verifying stay with the two sides (they
//! already depend on a signature library); this crate only fixes the bytes.

use serde::{Deserialize, Serialize};

/// Length of the server's nonce, in bytes.
pub const NONCE_LEN: usize = 32;

/// Key algorithms a runner key may use.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeyAlg {
    Ed25519,
}

/// A runner's public key, as registered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicKey {
    pub alg: KeyAlg,
    /// The raw key, hex-encoded (32 bytes for Ed25519).
    pub key: String,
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

#[cfg(test)]
mod tests {
    use super::*;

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
