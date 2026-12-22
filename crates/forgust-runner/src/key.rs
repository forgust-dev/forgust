//! The runner's key, ML-DSA-65 (post-quantum). The private key lives in
//! a file only the runner's user can read; it never leaves the host.
//!
//! A file of a runner registered before ML-DSA holds an Ed25519 key's seed. The
//! new key is derived from that seed, so the file stays as it is and nothing
//! can be lost halfway: the server takes the new key at the next connection
//! ([`RunnerKey::upgrade`]). What Ed25519 publishes says nothing of the seed
//! (only a hash of it is used), so whoever breaks the old key doesn't get the new one.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use aws_lc_rs::signature::{KeyPair, ML_DSA_65_SIGNING, PqdsaKeyPair};
use ed25519_dalek::{Signer, SigningKey};
use forgust_runner_protocol::auth::{KeyAlg, KeyUpgrade, PublicKey, challenge_payload, upgrade_payload};

const HEADER: &str = "forgust-runner-key ml-dsa-65 ";
const OLD_HEADER: &str = "forgust-runner-key ed25519 ";

pub struct RunnerKey {
    seed: [u8; 32],
    key: PqdsaKeyPair,
    /// The Ed25519 key the server may still know this runner by.
    old: Option<SigningKey>,
}

/// Shows the public key only.
impl std::fmt::Debug for RunnerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunnerKey").field(&self.public_key().key).finish()
    }
}

impl RunnerKey {
    pub fn generate() -> Result<Self> {
        Self::of(rand::random(), None)
    }

    fn of(seed: [u8; 32], old: Option<SigningKey>) -> Result<Self> {
        let key = PqdsaKeyPair::from_seed(&ML_DSA_65_SIGNING, &seed).map_err(|_| anyhow::anyhow!("making the ML-DSA key"))?;
        Ok(Self { seed, key, old })
    }

    /// The key of a runner registered with the Ed25519 key of this seed.
    fn from_ed25519(seed: [u8; 32]) -> Result<Self> {
        let mut h = aws_lc_rs::digest::Context::new(&aws_lc_rs::digest::SHA256);
        h.update(b"forgust-runner ed25519 to ml-dsa-65\n");
        h.update(&seed);
        Self::of(h.finish().as_ref().try_into()?, Some(SigningKey::from_bytes(&seed)))
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey { alg: KeyAlg::MlDsa65, key: hex::encode(self.key.public_key().as_ref()) }
    }

    /// The answer to a challenge, hex-encoded, as `Authenticate` carries it.
    pub fn sign(&self, server_url: &str, runner_id: i64, nonce: &[u8]) -> Result<String> {
        let mut sig = vec![0; ML_DSA_65_SIGNING.signature_len()];
        let n = self
            .key
            .sign(&challenge_payload(server_url, runner_id, nonce), &mut sig)
            .map_err(|_| anyhow::anyhow!("signing the server's challenge"))?;
        Ok(hex::encode(&sig[..n]))
    }

    /// This key, vouched for by the Ed25519 one the runner was registered
    /// with. Sent each time: the server passes it over once it has this key.
    pub fn upgrade(&self, server_url: &str, runner_id: i64, nonce: &[u8]) -> Option<KeyUpgrade> {
        let payload = upgrade_payload(server_url, runner_id, nonce, self.key.public_key().as_ref());
        let signature = hex::encode(self.old.as_ref()?.sign(&payload).to_bytes());
        Some(KeyUpgrade { public_key: self.public_key(), signature })
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let (header, seed) = match &self.old {
            Some(old) => (OLD_HEADER, old.to_bytes()),
            None => (HEADER, self.seed),
        };
        write_private(path, format!("{header}{}\n", hex::encode(seed)).as_bytes())
    }

    pub fn load(path: &Path) -> Result<Self> {
        check_private(path)?;
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let seed = |header: &str| <[u8; 32]>::try_from(hex::decode(text.trim().strip_prefix(header)?).ok()?).ok();
        match (seed(HEADER), seed(OLD_HEADER)) {
            (Some(s), _) => Self::of(s, None),
            (_, Some(s)) => Self::from_ed25519(s),
            _ => anyhow::bail!("{} is not a forgust-runner key", path.display()),
        }
    }
}

/// Create or replace `path` with mode 0600, atomically (write, then rename).
pub fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let tmp = path.with_extension("tmp");
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(&tmp)
        .with_context(|| format!("writing {}", tmp.display()))?;
    f.write_all(bytes)?;
    f.sync_all()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Refuse a key that others can read.
fn check_private(path: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = std::fs::metadata(path).with_context(|| format!("reading {}", path.display()))?.permissions().mode();
    if mode & 0o077 != 0 {
        anyhow::bail!("{} can be read by others (mode {:o}): run `chmod 600` on it", path.display(), mode & 0o777);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use aws_lc_rs::signature::{ML_DSA_65, UnparsedPublicKey};
    use ed25519_dalek::{Signature, Verifier};

    const URL: &str = "https://forge.example";

    fn answers(key: &PublicKey, sig: &str, runner: i64) -> bool {
        let key = UnparsedPublicKey::new(&ML_DSA_65, hex::decode(&key.key).unwrap());
        key.verify(&challenge_payload(URL, runner, b"nonce"), &hex::decode(sig).unwrap()).is_ok()
    }

    #[test]
    fn save_load_sign_verify() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        let k = RunnerKey::generate().unwrap();
        k.save(&path).unwrap();
        let k2 = RunnerKey::load(&path).unwrap();
        assert_eq!(k.public_key(), k2.public_key());
        let sig = k2.sign(URL, 7, b"nonce").unwrap();
        assert!(answers(&k.public_key(), &sig, 7));
        assert!(!answers(&k.public_key(), &sig, 8));
        assert!(k2.upgrade(URL, 7, b"nonce").is_none());
    }

    #[test]
    fn an_ed25519_file_gives_the_same_new_key_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        let text = format!("{OLD_HEADER}{}\n", hex::encode([5; 32]));
        write_private(&path, text.as_bytes()).unwrap();
        let k = RunnerKey::load(&path).unwrap();
        assert_eq!(k.public_key(), RunnerKey::load(&path).unwrap().public_key());
        // not the key of the same seed: that one would be the old secret again
        assert_ne!(k.public_key(), RunnerKey::of([5; 32], None).unwrap().public_key());
        assert!(answers(&k.public_key(), &k.sign(URL, 7, b"nonce").unwrap(), 7));

        let up = k.upgrade(URL, 7, b"nonce").unwrap();
        assert_eq!(up.public_key, k.public_key());
        let payload = upgrade_payload(URL, 7, b"nonce", &hex::decode(&up.public_key.key).unwrap());
        let sig = Signature::from_slice(&hex::decode(up.signature).unwrap()).unwrap();
        SigningKey::from_bytes(&[5; 32]).verifying_key().verify(&payload, &sig).unwrap();

        k.save(&path).unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }

    #[test]
    fn refuses_a_readable_key() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        RunnerKey::generate().unwrap().save(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(RunnerKey::load(&path).unwrap_err().to_string().contains("chmod 600"));
    }
}
