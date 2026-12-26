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
use crate::secret_storage::{REFERENCE, SecretStorage, TransitKey};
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

/// Write `<data_dir>/secret.key`, which must not be there yet.
fn write_local_key(cfg: &Config, key: &str) -> anyhow::Result<PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = key_file(cfg);
    std::fs::create_dir_all(&cfg.server.data_dir)?;
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
    file.write_all(key.as_bytes())?;
    file.sync_all()?;
    // its name too: soon nothing else has the key
    std::fs::File::open(&cfg.server.data_dir)?.sync_all()?;
    Ok(path)
}

fn create_local_key(cfg: &Config) -> anyhow::Result<String> {
    let key = SecretBox::generate_key();
    let path = write_local_key(cfg, &key)?;
    tracing::warn!(path = %path.display(), "generated security.secret_key; back this file up with the database");
    Ok(key)
}

/// A lost key must not be replaced in silence: what it sealed would be unreadable.
async fn not_lost(cfg: &Config, pool: &PgPool) -> anyhow::Result<()> {
    anyhow::ensure!(
        !forgust_db::data_keys::any_sealed(pool).await?,
        "secrets are stored, but the key that sealed them is missing (security.secret_key or {}): put it back from a backup. \
         If it is lost for good, set security.secret_key to a new one (`openssl rand -base64 32`), then run `forgust admin \
         forget-secrets`: it lists what has to be entered again, and asks before it removes anything",
        key_file(cfg).display()
    );
    Ok(())
}

/// The secret storage, when it wraps the keys.
fn wrapper(store: Option<&SecretStorage>) -> Option<&SecretStorage> {
    store.filter(|s| s.key_name(TransitKey::Root).is_some())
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
            None => {
                not_lost(cfg, pool).await?;
                create_local_key(cfg)?
            }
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
        not_lost(cfg, pool).await?;
        let wrapped = store.wrap(&SecretBox::generate_key()).await.context("wrapping a new data key with the secret storage")?;
        forgust_db::data_keys::insert_first(pool, &wrapped).await?;
        // two processes at once: whoever wrote first wins
        keys = forgust_db::data_keys::all(pool).await?;
    }
    let (secrets, _) = unwrap_all(store, &keys).await?;
    if local.is_some() {
        tracing::warn!(
            "the secret storage wraps the secret key: once it is backed up, remove security.secret_key and {}",
            key_file(cfg).display()
        );
    }
    Ok(secrets)
}

/// What the wrapped keys open and seal, and the one in use.
async fn unwrap_all(store: &SecretStorage, keys: &[DataKey]) -> anyhow::Result<(SecretBox, String)> {
    let (first, later) = keys.split_first().context("no data key")?;
    anyhow::ensure!(first.version == 1, "data key 1 is missing");
    let mut current = unwrap_key(store, first).await?;
    let secrets = SecretBox::from_base64(&current)?;
    for k in later {
        let key = unwrap_key(store, k).await?;
        secrets.add_key(k.version, &key)?;
        if k.active {
            secrets.activate(k.version);
            current = key;
        }
    }
    Ok((secrets, current))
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

/// What [`unwrap_to_local`] did.
pub struct Unwrapped {
    /// Where the key is now.
    pub key: String,
    /// Stored values no key opens, left as they are.
    pub unreadable: u64,
    /// The key was changed since the first one: links in emails already sent stop working.
    pub rotated: bool,
}

/// `forgust admin unwrap-key`: the key in use comes back to `secret.key`, and
/// Forgust can do without the secret storage. No server may run meanwhile: it
/// would go on sealing with a key that is gone.
pub async fn unwrap_to_local(cfg: &Config, pool: &PgPool, store: Option<&SecretStorage>) -> anyhow::Result<Unwrapped> {
    let store =
        wrapper(store).context("the key is read from the secret storage: keep [secret_storage] and its transit_key until it is back")?;
    let keys = forgust_db::data_keys::all(pool).await?;
    anyhow::ensure!(!keys.is_empty(), "the secret storage does not wrap this database's key: there is nothing to bring back");
    let (secrets, key) = unwrap_all(store, &keys).await?;
    let (_, version) = secrets.versions();
    check_opens(pool, &secrets).await?;
    let local = local_key(cfg)?;
    if let Some(local) = &local
        && local.trim() != key
    {
        let at = if cfg.security.secret_key.is_empty() { key_file(cfg).display().to_string() } else { "security.secret_key".into() };
        anyhow::bail!("{at} holds another key than the one in use: move it away first (keep a copy, older backups may need it)");
    }
    // what older keys sealed, if a rotation was not over
    let sealed = if version > 1 { reseal_all(pool, &secrets, version).await? } else { Pass::default() };

    let mut tx = pool.begin().await?;
    forgust_db::data_keys::lock(&mut tx).await?;
    anyhow::ensure!(!recently(&forgust_db::data_keys::last_seen(&mut *tx).await?), "a Forgust server is running: stop them all first");
    forgust_db::data_keys::unwrapped(&mut tx, version).await?;
    let at = match local {
        Some(_) if !cfg.security.secret_key.is_empty() => "security.secret_key".into(),
        Some(_) => key_file(cfg).display().to_string(),
        // before the wrapped copy goes; run again, it is found there
        None => write_local_key(cfg, &key)?.display().to_string(),
    };
    tx.commit().await?;
    Ok(Unwrapped { key: at, unreadable: sealed.unreadable, rotated: version > 1 })
}

/// The stored secrets a key does not open.
#[derive(Default)]
pub struct Unreadable {
    /// Those someone has to enter again, in words.
    pub what: Vec<String>,
    /// The others (past pipelines' variables, running jobs' tokens, imports' tokens).
    pub others: u64,
    /// The secrets the key opens: they stay.
    pub readable: u64,
}

impl Unreadable {
    pub fn is_empty(&self) -> bool {
        self.what.is_empty() && self.others == 0
    }
}

/// `forgust admin forget-secrets`: what the key does not open, taken away when `forget` (all of it
/// or nothing). For a key lost for good: a new one alone leaves pages, sign-ins with a code and
/// CI's ID tokens failing on what it cannot open.
pub async fn unreadable(pool: &PgPool, secrets: &SecretBox, forget: bool) -> anyhow::Result<Unreadable> {
    use forgust_db::data_keys as kdb;
    let mut found = Unreadable::default();
    let mut tx = pool.begin().await?;
    for column in kdb::SEALED {
        let pages = kdb::pages(&mut *tx, column.0).await?;
        for from in (0..pages).step_by(PAGES) {
            for (row, sealed) in kdb::sealed_otherwise(&mut *tx, *column, 0, from, from + PAGES as i64).await? {
                if secrets.decrypt(&sealed).is_ok() {
                    found.readable += 1;
                    continue;
                }
                match kdb::describe(&mut *tx, *column, &row).await? {
                    Some(what) => found.what.push(what),
                    None => found.others += 1,
                }
                if forget {
                    kdb::forget(&mut tx, *column, &row, &sealed).await?;
                }
            }
        }
    }
    found.what.sort();
    if forget && !found.is_empty() {
        let event = forgust_db::audit::NewEvent {
            principal_kind: "system",
            principal_id: None,
            action: "secrets_forgotten",
            target_type: None,
            target_id: None,
            details: serde_json::json!({ "values": found.what.len() as u64 + found.others }),
            ip: None,
        };
        forgust_db::audit::insert(&mut *tx, event).await?;
    }
    tx.commit().await?;
    Ok(found)
}

fn recently(seen: &Option<(chrono::DateTime<chrono::Utc>, f64)>) -> bool {
    seen.is_some_and(|(_, ago)| ago < forgust_db::data_keys::READER_GONE_SECS)
}

/// Wait until servers stopped lately count as stopped; an error as soon as one shows that it runs.
pub async fn wait_for_servers_to_stop(pool: &PgPool) -> anyhow::Result<()> {
    let mut before = None;
    loop {
        let seen = forgust_db::data_keys::last_seen(pool).await?;
        let Some((at, _)) = seen.filter(|_| recently(&seen)) else { return Ok(()) };
        match before {
            None => println!("Making sure that no Forgust server runs: up to two minutes after the last one stopped…"),
            Some(before) => anyhow::ensure!(at <= before, "a Forgust server is running: stop them all first"),
        }
        before = Some(at);
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

/// Every stored setting that is a reference to the secret storage, in words.
pub async fn references(pool: &PgPool, secrets: &SecretBox) -> anyhow::Result<Vec<String>> {
    let mut out = Vec::new();
    for t in forgust_db::data_keys::stored_tokens(pool).await? {
        let is = t.is_reference
            || secrets.decrypt_str(&t.sealed).is_ok_and(|v| {
                // AI review's options are a JSON object
                let options = serde_json::from_str::<std::collections::BTreeMap<String, String>>(&v);
                v.starts_with(REFERENCE) || options.is_ok_and(|o| o.values().any(|v| v.starts_with(REFERENCE)))
            });
        if is {
            out.push(format!("{}: {}", t.path.as_deref().unwrap_or("Admin area"), t.what));
        }
    }
    Ok(out)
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
    let all = reseal_all(db, &state.secrets, sealing).await?;
    if !forgust_db::data_keys::resealed(db, version).await? {
        // another run of the job ended first
        return Ok(());
    }
    let details = serde_json::json!({ "version": version, "values": all.replaced, "unreadable": all.unreadable });
    crate::services::write_audit(state, "system", None, "data_key_rotated", None, details, None).await;
    tracing::info!(version, values = all.replaced, "secrets re-encrypted with the new data key");
    Ok(())
}

/// Re-encrypt what other keys than `sealing`, the one `secrets` seals with, sealed.
async fn reseal_all(db: &PgPool, secrets: &SecretBox, sealing: i32) -> anyhow::Result<Pass> {
    let mut all = Pass::default();
    for column in forgust_db::data_keys::SEALED {
        forgust_db::data_keys::resealing(db, sealing).await?;
        // a value that changes while it is replaced is met again in the next pass
        for _ in 0..5 {
            let pass = reseal_pass(db, secrets, *column, sealing).await?;
            all.replaced += pass.replaced;
            if !pass.changed {
                if pass.unreadable > 0 {
                    tracing::warn!(
                        table = column.0,
                        column = column.1,
                        values = pass.unreadable,
                        "sealed values no key opens: left as they are"
                    );
                }
                all.unreadable += pass.unreadable;
                break;
            }
        }
    }
    Ok(all)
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
async fn reseal_pass(db: &PgPool, secrets: &SecretBox, column: (&'static str, &'static str), sealing: i32) -> anyhow::Result<Pass> {
    let mut pass = Pass::default();
    let pages = forgust_db::data_keys::pages(db, column.0).await?;
    for from in (0..pages).step_by(PAGES) {
        let rows = forgust_db::data_keys::sealed_otherwise(db, column, sealing, from, from + PAGES as i64).await?;
        if rows.is_empty() {
            continue;
        }
        let mut tx = db.begin().await?;
        for (row, old) in rows {
            let Ok(plain) = secrets.decrypt(&old) else {
                pass.unreadable += 1;
                continue;
            };
            if forgust_db::data_keys::replace_sealed(&mut *tx, column, &row, &old, &secrets.encrypt(&plain)?).await? {
                pass.replaced += 1;
            } else {
                pass.changed = true;
            }
        }
        tx.commit().await?;
    }
    Ok(pass)
}
