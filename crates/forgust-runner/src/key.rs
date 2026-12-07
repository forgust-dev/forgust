//! The runner's Ed25519 key (ADR-0027 amendment 1). The private key lives in
//! a file only the runner's user can read; it never leaves the host.

use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result};
use ed25519_dalek::{Signer, SigningKey};
use forgust_runner_protocol::auth::{KeyAlg, PublicKey};

const HEADER: &str = "forgust-runner-key ed25519 ";

pub struct RunnerKey(SigningKey);

/// Shows the public key only.
impl std::fmt::Debug for RunnerKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("RunnerKey").field(&self.public_key().key).finish()
    }
}

impl RunnerKey {
    pub fn generate() -> Self {
        Self(SigningKey::from_bytes(&rand::random::<[u8; 32]>()))
    }

    pub fn public_key(&self) -> PublicKey {
        PublicKey { alg: KeyAlg::Ed25519, key: hex::encode(self.0.verifying_key().as_bytes()) }
    }

    /// Hex-encoded signature, as `Authenticate` carries it.
    pub fn sign(&self, payload: &[u8]) -> String {
        hex::encode(self.0.sign(payload).to_bytes())
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let text = format!("{HEADER}{}\n", hex::encode(self.0.to_bytes()));
        write_private(path, text.as_bytes())
    }

    pub fn load(path: &Path) -> Result<Self> {
        check_private(path)?;
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        let seed = text
            .trim()
            .strip_prefix(HEADER)
            .and_then(|h| hex::decode(h).ok())
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .with_context(|| format!("{} is not a forgust-runner key", path.display()))?;
        Ok(Self(SigningKey::from_bytes(&seed)))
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
    use ed25519_dalek::{Signature, Verifier, VerifyingKey};

    #[test]
    fn save_load_sign_verify() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        let k = RunnerKey::generate();
        k.save(&path).unwrap();
        let k2 = RunnerKey::load(&path).unwrap();
        assert_eq!(k.public_key(), k2.public_key());

        let pk: [u8; 32] = hex::decode(k.public_key().key).unwrap().try_into().unwrap();
        let sig: [u8; 64] = hex::decode(k2.sign(b"payload")).unwrap().try_into().unwrap();
        let vk = VerifyingKey::from_bytes(&pk).unwrap();
        assert!(vk.verify(b"payload", &Signature::from_bytes(&sig)).is_ok());
        assert!(vk.verify(b"other", &Signature::from_bytes(&sig)).is_err());
    }

    #[test]
    fn refuses_a_readable_key() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        RunnerKey::generate().save(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(RunnerKey::load(&path).unwrap_err().to_string().contains("chmod 600"));
    }
}
