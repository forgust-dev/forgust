//! The key that seals what is stored encrypted, from the config or wrapped by
//! the secret storage, and its rotation (ADR-0033):
//!
//! 1. `forgust admin rotate-key` stores a new key, wrapped.
//! 2. Every server process loads it ([`tick`]) and says so.
//! 3. Once all have it, it is put in use.
//! 4. Once all seal with it, a job re-encrypts what older keys sealed. The old
//!    keys stay, for a value in a restored backup or missed by the job.

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Context;
use forgust_db::data_keys::DataKey;
use sqlx::PgPool;

use crate::config::Config;
use crate::crypto::SecretBox;
use crate::secret_storage::SecretStorage;
use crate::state::AppState;

fn key_file(cfg: &Config) -> PathBuf {
    cfg.server.data_dir.join("secret.key")
}

/// The secret key of the config, or of `<data_dir>/secret.key`.
fn local_key(cfg: &Config) -> anyhow::Result<Option<String>> {
    if !cfg.security.secret_key.is_empty() {
        return Ok(Some(cfg.security.secret_key.clone()));
    }
    let path = key_file(cfg);
    if !path.exists() {
        return Ok(None);
    }
    Ok(Some(std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?))
}

fn create_local_key(cfg: &Config) -> anyhow::Result<String> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = key_file(cfg);
    std::fs::create_dir_all(&cfg.server.data_dir)?;
    let key = SecretBox::generate_key();
    std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?.write_all(key.as_bytes())?;
    tracing::warn!(path = %path.display(), "generated security.secret_key; back this file up with the database");
    Ok(key)
}

/// The secret storage, when it wraps the keys.
fn wrapper(store: Option<&SecretStorage>) -> Option<&SecretStorage> {
    store.filter(|b| !b.config().transit_key.is_empty())
}

/// What seals secrets: the keys the secret storage wraps when there are, else the local one
/// (made on the first start).
pub async fn load(cfg: &Config, pool: &PgPool, store: Option<&SecretStorage>) -> anyhow::Result<SecretBox> {
    let mut keys = forgust_db::data_keys::all(pool).await?;
    let local = local_key(cfg)?;
    let Some(store) = wrapper(store) else {
        // back from the secret storage: only while the first key is the only one, and still here
        if let Some(last) = keys.last()
            && (last.version > 1 || local.is_none())
        {
            anyhow::bail!(
                "this database's secrets are sealed with a key the secret storage wraps: set [secret_storage] and its transit_key"
            );
        }
        let secrets = SecretBox::from_base64(&match local {
            Some(k) => k,
            None => create_local_key(cfg)?,
        })?;
        // the local key may be another than the one the secret storage wraps
        if !keys.is_empty() {
            check_opens(pool, &secrets)
                .await
                .context("the secret storage wraps this database's secret key: set [secret_storage] and its transit_key")?;
        }
        return Ok(secrets);
    };
    if keys.is_empty() {
        if let Some(local) = local {
            tracing::warn!("the secret key is not in the secret storage yet: run `forgust admin wrap-key`");
            return SecretBox::from_base64(&local);
        }
        // a lost key must not be replaced in silence
        anyhow::ensure!(
            !forgust_db::data_keys::any_sealed(pool).await?,
            "secrets are stored, but the key that sealed them is missing (security.secret_key or {})",
            key_file(cfg).display()
        );
        let wrapped = store.wrap(&SecretBox::generate_key()).await.context("wrapping a new data key with the secret storage")?;
        forgust_db::data_keys::insert_first(pool, &wrapped).await?;
        // two processes at once: whoever wrote first wins
        keys = forgust_db::data_keys::all(pool).await?;
    }
    let (first, later) = keys.split_first().context("no data key")?;
    anyhow::ensure!(first.version == 1, "data key 1 is missing");
    let secrets = SecretBox::from_base64(&unwrap_key(store, first).await?)?;
    for k in later {
        secrets.add_key(k.version, &unwrap_key(store, k).await?)?;
        if k.active {
            secrets.activate(k.version);
        }
    }
    if local.is_some() {
        tracing::warn!(
            "the secret storage wraps the secret key: once it is backed up, remove security.secret_key and {}",
            key_file(cfg).display()
        );
    }
    Ok(secrets)
}

async fn unwrap_key(store: &SecretStorage, k: &DataKey) -> anyhow::Result<String> {
    store.unwrap(&k.wrapped).await.with_context(|| format!("unwrapping data key {} with the secret storage", k.version))
}

/// `forgust admin wrap-key`: the local key, wrapped by the secret storage and
/// checked. It is left where it is; returns where that is.
pub async fn wrap_local(cfg: &Config, pool: &PgPool, store: Option<&SecretStorage>) -> anyhow::Result<String> {
    let store = wrapper(store).context("set [secret_storage] and its transit_key first")?;
    let local = local_key(cfg)?.context("there is no security.secret_key and no secret.key to wrap")?;
    let local = local.trim();
    let opens = SecretBox::from_base64(local)?;
    anyhow::ensure!(forgust_db::data_keys::all(pool).await?.is_empty(), "the secret storage wraps this database's key already");
    check_opens(pool, &opens).await?;
    let wrapped = store.wrap(local).await?;
    anyhow::ensure!(store.unwrap(&wrapped).await? == local, "the secret storage did not give the same key back: nothing was changed");
    anyhow::ensure!(forgust_db::data_keys::insert_first(pool, &wrapped).await?, "the secret storage wraps this database's key already");
    Ok(if cfg.security.secret_key.is_empty() { key_file(cfg).display().to_string() } else { "security.secret_key".into() })
}

/// That the key opens what is stored (the first value found): wrapping a wrong
/// one, and removing the right one, would lose everything.
async fn check_opens(pool: &PgPool, secrets: &SecretBox) -> anyhow::Result<()> {
    for column in forgust_db::data_keys::SEALED {
        let pages = forgust_db::data_keys::pages(pool, column.0).await?;
        for from in (0..pages).step_by(PAGES) {
            let rows = forgust_db::data_keys::sealed_otherwise(pool, *column, 0, from, from + PAGES as i64).await?;
            if let Some((_, sealed)) = rows.first() {
                secrets.decrypt(sealed).context("the secret key does not open the secrets stored in this database")?;
                return Ok(());
            }
        }
    }
    Ok(())
}

/// `forgust admin rotate-key`: a new key, which the running servers take from here.
pub async fn rotate(pool: &PgPool, store: Option<&SecretStorage>) -> anyhow::Result<i32> {
    let store = wrapper(store).context("only a key the secret storage wraps can be rotated: set [secret_storage] and its transit_key")?;
    anyhow::ensure!(!forgust_db::data_keys::all(pool).await?.is_empty(), "run `forgust admin wrap-key` first");
    let wrapped = store.wrap(&SecretBox::generate_key()).await?;
    forgust_db::data_keys::insert_next(pool, &wrapped).await?.context("the last rotation is not over: its key is being taken into use")
}

pub const TICK: Duration = Duration::from_secs(30);

/// A step of a rotation, if one is going on; run every [`TICK`] by each server
/// process. One that has no secret storage says so too: it could not open what a new
/// key seals, so none is put in use while it runs.
pub async fn tick(state: &AppState) -> anyhow::Result<()> {
    let db = &state.db;
    let mut outcome = Ok(());
    if let Some(store) = &state.secret_storage {
        outcome = store.keep_signed_in().await.map_err(anyhow::Error::from);
    }
    // nothing wrapped, or wrapped since the start: the key is the same
    let keys = forgust_db::data_keys::all(db).await?;
    if keys.is_empty() {
        return outcome;
    }
    let Some(store) = wrapper(state.secret_storage.as_deref()) else {
        let (loaded, sealing) = state.secrets.versions();
        forgust_db::data_keys::seen(db, &state.process, loaded, sealing).await?;
        if keys.iter().any(|k| !k.active) {
            tracing::warn!("a new data key waits for this server, which has no [secret_storage]: configure it and restart");
        }
        return outcome;
    };
    for k in &keys {
        if !state.secrets.has_key(k.version) {
            match unwrap_key(store, k).await {
                Ok(key) => state.secrets.add_key(k.version, &key)?,
                Err(e) => outcome = Err(e),
            }
        }
        if k.active {
            state.secrets.activate(k.version);
        }
    }
    // said even when the secret storage does not answer or a key could not be loaded: the others then wait for this process
    let (_, sealing) = state.secrets.versions();
    let loaded = keys.iter().map(|k| k.version).take_while(|v| state.secrets.has_key(*v)).last().unwrap_or(1);
    forgust_db::data_keys::seen(db, &state.process, loaded, sealing).await?;
    outcome?;
    for v in forgust_db::data_keys::activate_loaded(db).await? {
        tracing::info!(version = v, "a new data key is in use");
    }
    let mut tx = db.begin().await?;
    if let Some(version) = forgust_db::data_keys::take_reseal(&mut *tx).await? {
        state.jobs.enqueue(&mut tx, crate::jobs::ResealSecrets { version }.request()).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Table pages read at once.
const PAGES: usize = 256;

/// Re-encrypt what older keys sealed. Safe to run again: it takes up what is left.
pub async fn reseal(state: &AppState, version: i32) -> anyhow::Result<()> {
    let db = &state.db;
    if !state.secrets.has_key(version) {
        tick(state).await?;
    }
    state.secrets.activate(version);
    let (_, sealing) = state.secrets.versions();
    anyhow::ensure!(sealing >= version, "data key {version} is not loaded");
    let (mut count, mut unreadable) = (0, 0);
    for column in forgust_db::data_keys::SEALED {
        forgust_db::data_keys::resealing(db, version).await?;
        // a value that changes while it is replaced is met again in the next pass
        for _ in 0..5 {
            let pass = reseal_pass(state, *column, sealing).await?;
            count += pass.replaced;
            if !pass.changed {
                if pass.unreadable > 0 {
                    tracing::warn!(
                        table = column.0,
                        column = column.1,
                        values = pass.unreadable,
                        "sealed values no key opens: left as they are"
                    );
                }
                unreadable += pass.unreadable;
                break;
            }
        }
    }
    if !forgust_db::data_keys::resealed(db, version).await? {
        // another run of the job ended first
        return Ok(());
    }
    let details = serde_json::json!({ "version": version, "values": count, "unreadable": unreadable });
    crate::services::write_audit(state, "system", None, "data_key_rotated", None, details, None).await;
    tracing::info!(version, values = count, "secrets re-encrypted with the new data key");
    Ok(())
}

#[derive(Default)]
struct Pass {
    replaced: u64,
    /// No key opens them.
    unreadable: u64,
    /// Some changed between their reading and their replacement.
    changed: bool,
}

/// Once through a column, re-encrypting what another key than `sealing` sealed.
async fn reseal_pass(state: &AppState, column: (&'static str, &'static str), sealing: i32) -> anyhow::Result<Pass> {
    let db = &state.db;
    let mut pass = Pass::default();
    let pages = forgust_db::data_keys::pages(db, column.0).await?;
    for from in (0..pages).step_by(PAGES) {
        let rows = forgust_db::data_keys::sealed_otherwise(db, column, sealing, from, from + PAGES as i64).await?;
        if rows.is_empty() {
            continue;
        }
        let mut tx = db.begin().await?;
        for (row, old) in rows {
            let Ok(plain) = state.secrets.decrypt(&old) else {
                pass.unreadable += 1;
                continue;
            };
            if forgust_db::data_keys::replace_sealed(&mut *tx, column, &row, &old, &state.secrets.encrypt(&plain)?).await? {
                pass.replaced += 1;
            } else {
                pass.changed = true;
            }
        }
        tx.commit().await?;
    }
    Ok(pass)
}
