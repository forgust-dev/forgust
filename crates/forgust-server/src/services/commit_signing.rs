//! The commits Forgust makes (merges, squashes, rebases, edits in the browser),
//! signed as SSH signatures by an ed25519 key that stays in the secret storage (ADR-0033).

use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use base64::Engine;
use russh::keys::ssh_key::public::{Ed25519PublicKey, KeyData};
use russh::keys::ssh_key::{Algorithm, HashAlg, LineEnding, Signature, SshSig};

use crate::secret_storage::SecretStorage;

/// How long the key's newest version is remembered.
const FRESH: Duration = Duration::from_secs(60);
/// What git signs commits for.
pub const NAMESPACE: &str = "git";

#[derive(Clone)]
struct Key {
    version: u64,
    public: KeyData,
}

pub struct Signer {
    db: sqlx::PgPool,
    store: Arc<SecretStorage>,
    key: tokio::sync::Mutex<Option<(Instant, Key)>>,
}

impl Signer {
    /// Checks that the key is there; None when commits are not signed.
    pub async fn new(db: &sqlx::PgPool, store: Option<&Arc<SecretStorage>>) -> anyhow::Result<Option<Signer>> {
        let Some(store) = store.filter(|b| !b.config().commit_signing_key.is_empty()) else { return Ok(None) };
        let signer = Signer { db: db.clone(), store: store.clone(), key: Default::default() };
        signer.key().await.with_context(|| {
            format!(
                "reading the transit key secret_storage.commit_signing_key names (`{}`, of type ed25519)",
                store.config().commit_signing_key
            )
        })?;
        Ok(Some(signer))
    }

    /// The newest version, recorded as Forgust's before it signs anything.
    async fn key(&self) -> anyhow::Result<Key> {
        let mut held = self.key.lock().await;
        if let Some((at, key)) = held.as_ref()
            && at.elapsed() < FRESH
        {
            return Ok(key.clone());
        }
        let versions = self.store.signing_key(&self.store.config().commit_signing_key, "ed25519").await?;
        let newest = versions.last().context("the key has no version")?;
        let bytes = base64::engine::general_purpose::STANDARD.decode(&newest.public_key).context("the secret storage's public key")?;
        let bytes: [u8; 32] = bytes.try_into().map_err(|_| anyhow::anyhow!("the secret storage's public key is not 32 bytes"))?;
        let key = Key { version: newest.version, public: KeyData::Ed25519(Ed25519PublicKey(bytes)) };
        if held.as_ref().is_none_or(|(_, k)| k.version != key.version) {
            let fingerprint = key.public.fingerprint(HashAlg::Sha256).to_string();
            forgust_db::commit_signing_keys::add(&self.db, &fingerprint).await?;
        }
        *held = Some((Instant::now(), key.clone()));
        Ok(key)
    }

    async fn signature(&self, commit: &[u8]) -> anyhow::Result<String> {
        let key = self.key().await?;
        let signed = SshSig::signed_data(NAMESPACE, HashAlg::Sha512, commit)?;
        let raw = self.store.sign_commit(key.version, &signed).await?;
        let sig = SshSig::new(key.public, NAMESPACE, HashAlg::Sha512, Signature::new(Algorithm::Ed25519, raw)?)?;
        Ok(sig.to_pem(LineEnding::LF)?)
    }
}

#[async_trait::async_trait]
impl forgust_storage::CommitSigner for Signer {
    async fn sign(&self, commit: &[u8]) -> Result<String, String> {
        self.signature(commit).await.map_err(|e| format!("{e:#}"))
    }
}
