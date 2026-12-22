//! The secret storage, OpenBao or HashiCorp Vault, whose API is the same
//! (`[secret_storage]`, optional, ADR-0033): a small
//! client for what Forgust asks of it. Signing in, transit (wrapping data keys,
//! signing CI ID tokens) and reading KV secrets, as Forgust or as a CI job.

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use anyhow::Context;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tokio::sync::Mutex;

use crate::config::{Config, SecretStorageConfig};

/// What marks a setting as a reference rather than the secret.
pub const REFERENCE: &str = "secretref:";

/// A field of a KV secret: `mount/path#field`.
#[derive(Debug)]
pub struct SecretRef {
    /// The mount and the path in it, as `bao kv get` takes them.
    pub path: String,
    pub field: String,
}

impl SecretRef {
    pub fn parse(s: &str) -> Result<SecretRef, &'static str> {
        let (path, field) = s.trim().split_once('#').ok_or("write it as `mount/path#field`")?;
        let (path, field) = (path.trim().trim_matches('/'), field.trim());
        if field.is_empty() {
            return Err("the field is missing: `mount/path#field`");
        }
        let segments: Vec<&str> = path.split('/').collect();
        if segments.len() < 2 {
            return Err("the path starts with the mount: `mount/path#field`");
        }
        // it becomes part of a URL
        let plain = |s: &&str| !s.is_empty() && *s != "." && *s != ".." && s.chars().all(|c| c.is_alphanumeric() || "-_.@ ".contains(c));
        if !segments.iter().all(plain) {
            return Err("a path has letters, digits, spaces and `-_.@` between its `/`");
        }
        Ok(SecretRef { path: path.into(), field: field.into() })
    }
}

impl std::fmt::Display for SecretRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}#{}", self.path, self.field)
    }
}

/// Why the secret storage gave nothing. Its text never holds a secret.
#[derive(Debug, thiserror::Error)]
pub enum SecretStorageError {
    #[error("the secret storage can't be reached ({0})")]
    Unreachable(String),
    #[error("the secret storage is sealed")]
    Sealed,
    /// Status, and what it says.
    #[error("the secret storage refused ({0}): {1}")]
    Refused(u16, String),
    #[error("{0}")]
    Other(String),
}

type StoreResult<T> = Result<T, SecretStorageError>;

struct Token {
    value: String,
    /// When to renew it (two thirds of its life), and when it ends; `None`: it doesn't.
    until: Option<(Instant, Instant)>,
    renewable: bool,
}

impl Token {
    fn of(auth: &Value) -> StoreResult<Token> {
        let value =
            auth["client_token"].as_str().ok_or_else(|| SecretStorageError::Other("the secret storage's sign-in gave no token".into()))?;
        let ttl = Duration::from_secs(auth["lease_duration"].as_u64().unwrap_or(0));
        let now = Instant::now();
        Ok(Token {
            value: value.into(),
            until: (!ttl.is_zero()).then(|| (now + ttl * 2 / 3, now + ttl)),
            renewable: auth["renewable"].as_bool().unwrap_or(false),
        })
    }
}

/// A version of a transit signing key.
pub struct SigningVersion {
    pub version: u64,
    /// PEM, or for ed25519 its 32 bytes in base64.
    pub public_key: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

/// Where the secret storage is, and how it is asked.
#[derive(Clone)]
struct Api {
    base: String,
    namespace: String,
    http: reqwest::Client,
}

pub struct SecretStorage {
    cfg: SecretStorageConfig,
    api: Api,
    token: Mutex<Option<Token>>,
}

/// What a path holds, and the lease of what was made for this reading
/// (a database account, a cloud key).
struct Secret {
    fields: Value,
    lease: Option<Lease>,
}

struct Lease {
    id: String,
    /// How long it lasts, when it can be renewed.
    renewable_for: Option<Duration>,
}

/// A CI job's token at the secret storage. Dropped, it is revoked, and all it was lent
/// with it: whatever stops the reading midway leaves nothing behind.
pub struct JobSession {
    api: Api,
    token: String,
    /// How long the token lasts, unless renewed.
    pub lasts: Duration,
    /// What it was lent and can renew.
    pub leases: Vec<String>,
    /// When to renew the token and its leases first.
    pub renew_in: Duration,
}

impl JobSession {
    pub fn token(&self) -> &str {
        &self.token
    }

    /// Someone else revokes it from now on.
    pub fn handed_over(mut self) {
        self.token.clear();
    }
}

impl Drop for JobSession {
    fn drop(&mut self) {
        if self.token.is_empty() {
            return;
        }
        let (api, token) = (self.api.clone(), std::mem::take(&mut self.token));
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            rt.spawn(async move {
                if let Err(e) = api.revoke(&token).await {
                    tracing::debug!(error = %e, "a job's secret storage token not revoked");
                }
            });
        }
    }
}

impl Api {
    async fn send(&self, method: Method, path: &str, body: Option<&Value>, token: Option<&str>) -> StoreResult<Value> {
        let mut req = self.http.request(method, format!("{}/{path}", self.base)).header("X-Vault-Request", "true");
        if !self.namespace.is_empty() {
            req = req.header("X-Vault-Namespace", &self.namespace);
        }
        if let Some(t) = token {
            req = req.header("X-Vault-Token", t);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        // the innermost reason ("connection refused"), without the URL
        let unreachable = |e: reqwest::Error| {
            SecretStorageError::Unreachable(if e.is_timeout() {
                "no answer in time".into()
            } else {
                anyhow::Error::from(e).root_cause().to_string()
            })
        };
        let resp = req.send().await.map_err(unreachable)?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(unreachable)?;
        if status.is_success() {
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_slice(&bytes).map_err(|_| SecretStorageError::Other("the secret storage's answer is not JSON".into()));
        }
        let said = serde_json::from_slice::<Value>(&bytes).ok();
        let errors = said.as_ref().and_then(|v| v["errors"].as_array()).map(|a| {
            let all: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            all.join("; ").split_whitespace().collect::<Vec<_>>().join(" ")
        });
        let errors = errors.filter(|e| !e.is_empty()).unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_lowercase());
        if status == StatusCode::SERVICE_UNAVAILABLE && errors.contains("sealed") {
            return Err(SecretStorageError::Sealed);
        }
        Err(SecretStorageError::Refused(status.as_u16(), errors.chars().take(500).collect()))
    }

    async fn revoke(&self, token: &str) -> StoreResult<()> {
        self.send(Method::POST, "auth/token/revoke-self", Some(&json!({})), Some(token)).await.map(|_| ())
    }
}

/// When to renew what lasts this long.
fn renewal(lasts: Duration) -> Duration {
    lasts / 2
}

impl SecretStorage {
    /// Signed in, or why it can't be. `None` without `[secret_storage]`.
    pub async fn connect(cfg: &SecretStorageConfig) -> anyhow::Result<Option<SecretStorage>> {
        if !cfg.enabled() {
            return Ok(None);
        }
        let url = url::Url::parse(cfg.address.trim()).context("secret_storage.address")?;
        anyhow::ensure!(matches!(url.scheme(), "http" | "https"), "secret_storage.address: an http or https URL");
        let http = crate::tls::http_client().timeout(Duration::from_secs(cfg.timeout_secs.max(1))).build()?;
        let api = Api { base: format!("{}/v1", url.as_str().trim_end_matches('/')), namespace: cfg.namespace.clone(), http };
        let store = SecretStorage { cfg: cfg.clone(), api, token: Mutex::new(None) };
        store.keep_signed_in().await.with_context(|| format!("signing in to the secret storage at {}", cfg.address))?;
        if cfg.auth == "token" {
            tracing::warn!("secret_storage.auth is `token`: for development only, use approle");
        }
        if url.scheme() == "http" && !crate::oauth::is_loopback(&url) {
            tracing::warn!("secret_storage.address is plain http: secrets cross the network unencrypted");
        }
        Ok(Some(store))
    }

    pub fn config(&self) -> &SecretStorageConfig {
        &self.cfg
    }

    async fn sign_in(&self) -> StoreResult<Token> {
        let c = &self.cfg;
        match c.auth.as_str() {
            "approle" => {
                let file = &c.secret_id_file;
                let secret_id = std::fs::read_to_string(file)
                    .map_err(|e| SecretStorageError::Other(format!("secret_storage.secret_id_file: reading {}: {e}", file.display())))?;
                let body = json!({ "role_id": c.role_id, "secret_id": secret_id.trim() });
                let mount = if c.auth_mount.is_empty() { "approle" } else { c.auth_mount.trim_matches('/') };
                Token::of(&self.api.send(Method::POST, &format!("auth/{mount}/login"), Some(&body), None).await?["auth"])
            }
            "token" => {
                self.api.send(Method::GET, "auth/token/lookup-self", None, Some(&c.token)).await?;
                Ok(Token { value: c.token.clone(), until: None, renewable: false })
            }
            other => Err(SecretStorageError::Other(format!("secret_storage.auth is approle or token, not `{other}`"))),
        }
    }

    /// Forgust's token, renewed when two thirds of its life are over; a new
    /// sign-in when it can't be, or when `refused` is the one it has.
    async fn token(&self, refused: Option<&str>) -> StoreResult<String> {
        let mut held = self.token.lock().await;
        if let Some(t) = held.as_ref().filter(|t| refused != Some(t.value.as_str())) {
            let now = Instant::now();
            match t.until {
                Some((renew, end)) if now >= renew => {
                    if t.renewable && now < end {
                        let renewed = self.api.send(Method::POST, "auth/token/renew-self", Some(&json!({})), Some(&t.value)).await;
                        // near its longest life, a renewal gives less and less: sign in again
                        if let Ok(t) = renewed.and_then(|v| Token::of(&v["auth"]))
                            && t.until.is_none_or(|(_, end)| end > Instant::now() + Duration::from_secs(60))
                        {
                            let value = t.value.clone();
                            *held = Some(t);
                            return Ok(value);
                        }
                    }
                }
                _ => return Ok(t.value.clone()),
            }
        }
        match self.sign_in().await {
            Ok(t) => {
                let value = t.value.clone();
                *held = Some(t);
                Ok(value)
            }
            // the one it has may still do
            Err(e) => match held.as_ref() {
                Some(t) if refused.is_none() && t.until.is_some_and(|(_, end)| Instant::now() < end) => Ok(t.value.clone()),
                _ => Err(e),
            },
        }
    }

    /// Renews the token when it is time, so it never ends while Forgust runs.
    pub async fn keep_signed_in(&self) -> StoreResult<()> {
        self.token(None).await.map(|_| ())
    }

    /// Whether the secret storage answers and takes Forgust's token now.
    pub async fn check(&self) -> StoreResult<()> {
        let token = self.token(None).await?;
        match self.api.send(Method::GET, "auth/token/lookup-self", None, Some(&token)).await {
            // revoked, or its policies don't let it look: a new sign-in tells
            Err(SecretStorageError::Refused(403, _)) if self.cfg.auth != "token" => self.token(Some(&token)).await.map(|_| ()),
            r => r.map(|_| ()),
        }
    }

    /// A request as Forgust; one refused is tried once more with a new sign-in
    /// (the token may have been revoked).
    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> StoreResult<Value> {
        let token = self.token(None).await?;
        match self.api.send(method.clone(), path, body, Some(&token)).await {
            Err(SecretStorageError::Refused(403, _)) if self.cfg.auth != "token" => {
                let token = self.token(Some(&token)).await?;
                self.api.send(method, path, body, Some(&token)).await
            }
            r => r,
        }
    }

    fn transit(&self, op: &str, key: &str) -> String {
        format!("{}/{op}/{key}", self.cfg.transit_mount.trim_matches('/'))
    }

    /// A data key (base64), encrypted by the transit key.
    pub async fn wrap(&self, key: &str) -> StoreResult<String> {
        let path = self.transit("encrypt", &self.cfg.transit_key);
        let v = self.call(Method::POST, &path, Some(&json!({ "plaintext": key }))).await?;
        v["data"]["ciphertext"].as_str().map(str::to_string).ok_or_else(|| SecretStorageError::Other("transit gave no ciphertext".into()))
    }

    pub async fn unwrap(&self, wrapped: &str) -> StoreResult<String> {
        let path = self.transit("decrypt", &self.cfg.transit_key);
        let v = self.call(Method::POST, &path, Some(&json!({ "ciphertext": wrapped }))).await?;
        v["data"]["plaintext"].as_str().map(str::to_string).ok_or_else(|| SecretStorageError::Other("transit gave no plaintext".into()))
    }

    /// The versions of the transit key `key`, which must be of type `needed`, oldest first.
    pub async fn signing_key(&self, key: &str, needed: &str) -> StoreResult<Vec<SigningVersion>> {
        let v = self.call(Method::GET, &self.transit("keys", key), None).await?;
        let kind = v["data"]["type"].as_str().unwrap_or_default();
        if kind != needed {
            return Err(SecretStorageError::Other(format!("the transit key `{key}` is {kind}: it must be {needed}")));
        }
        let mut out: Vec<SigningVersion> = v["data"]["keys"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(n, k)| {
                Some(SigningVersion {
                    version: n.parse().ok()?,
                    public_key: k["public_key"].as_str()?.into(),
                    created_at: k["creation_time"].as_str()?.parse().ok()?,
                })
            })
            .collect();
        out.sort_by_key(|k| k.version);
        if out.is_empty() {
            return Err(SecretStorageError::Other(format!("the transit key `{key}` has no version")));
        }
        Ok(out)
    }

    async fn sign(&self, path: &str, body: Value) -> StoreResult<String> {
        let v = self.call(Method::POST, path, Some(&body)).await?;
        // `vault:v1:<signature>`
        let sig = v["data"]["signature"].as_str().and_then(|s| s.rsplit(':').next());
        sig.map(str::to_string).ok_or_else(|| SecretStorageError::Other("transit gave no signature".into()))
    }

    /// A JWS signature (ES256) of `input` by the key of CI ID tokens, URL-safe base64.
    pub async fn sign_jws(&self, version: u64, input: &[u8]) -> StoreResult<String> {
        let body = json!({ "input": STANDARD.encode(input), "marshaling_algorithm": "jws", "key_version": version });
        self.sign(&format!("{}/sha2-256", self.transit("sign", &self.cfg.ci_signing_key)), body).await
    }

    /// An ed25519 signature of `input` by the key of commits.
    pub async fn sign_commit(&self, version: u64, input: &[u8]) -> StoreResult<Vec<u8>> {
        let body = json!({ "input": STANDARD.encode(input), "key_version": version });
        let sig = self.sign(&self.transit("sign", &self.cfg.commit_signing_key), body).await?;
        STANDARD.decode(sig).map_err(|_| SecretStorageError::Other("transit's signature is not base64".into()))
    }

    /// Where the API reads `path`, and which kind of mount it is in: version 2
    /// of KV puts `data/` after the mount.
    async fn locate(&self, path: &str, token: &str) -> StoreResult<(String, Kind)> {
        let v = self.api.send(Method::GET, &format!("sys/internal/ui/mounts/{}", encode(path)), None, Some(token)).await?;
        let d = &v["data"];
        let mount = d["path"].as_str().unwrap_or_default().trim_matches('/');
        let rest = path.strip_prefix(mount).map(|r| r.trim_matches('/')).filter(|r| !mount.is_empty() && !r.is_empty());
        let Some(rest) = rest else { return Err(SecretStorageError::Other(format!("`{path}` is not in a secrets engine"))) };
        let engine = match (d["type"].as_str().unwrap_or_default(), d["options"]["version"].as_str()) {
            ("kv" | "generic", Some("2")) => Kind::Kv2,
            ("kv" | "generic", _) => Kind::Kv1,
            _ => Kind::Other,
        };
        Ok((format!("{}/{}{}", encode(mount), if engine == Kind::Kv2 { "data/" } else { "" }, encode(rest)), engine))
    }

    /// What is at `path`; `stored`: only in KV, where reading makes nothing.
    async fn secret(&self, path: &str, token: &str, stored: bool) -> StoreResult<Secret> {
        let (at, engine) = self.locate(path, token).await?;
        if stored && engine == Kind::Other {
            return Err(SecretStorageError::Other(format!(
                "`{path}` is not in a KV engine: only CI jobs can be given temporary credentials"
            )));
        }
        let mut v = match self.api.send(Method::GET, &at, None, Some(token)).await {
            Err(SecretStorageError::Refused(404, _)) => {
                return Err(SecretStorageError::Other(format!("the secret storage has no secret at `{path}`")));
            }
            v => v?,
        };
        let lease = v["lease_id"].as_str().filter(|id| !id.is_empty()).map(|id| Lease {
            id: id.into(),
            renewable_for: v["renewable"]
                .as_bool()
                .unwrap_or(false)
                .then(|| Duration::from_secs(v["lease_duration"].as_u64().unwrap_or(0))),
        });
        Ok(Secret { fields: if engine == Kind::Kv2 { v["data"]["data"].take() } else { v["data"].take() }, lease })
    }

    fn field(secret: &Value, r: &SecretRef) -> StoreResult<String> {
        match &secret[&r.field] {
            Value::String(s) => Ok(s.clone()),
            Value::Null => Err(SecretStorageError::Other(format!("the secret at `{}` has no field `{}`", r.path, r.field))),
            Value::Object(_) | Value::Array(_) => Err(SecretStorageError::Other(format!("`{r}` is not a single value"))),
            other => Ok(other.to_string()),
        }
    }

    /// A secret Forgust itself may read (its configuration's).
    pub async fn read(&self, r: &SecretRef) -> StoreResult<String> {
        let token = self.token(None).await?;
        Self::field(&self.secret(&r.path, &token, true).await?.fields, r)
    }

    async fn sign_in_with(&self, role: &str, jwt: &str) -> StoreResult<JobSession> {
        let login = format!("auth/{}/login", self.cfg.ci_auth_mount.trim_matches('/'));
        let v = self.api.send(Method::POST, &login, Some(&json!({ "role": role, "jwt": jwt })), None).await?;
        let token = Token::of(&v["auth"])?.value;
        // 0: it doesn't end by itself
        let lasts = v["auth"]["lease_duration"].as_u64().filter(|s| *s > 0).unwrap_or(30 * 86400);
        let lasts = Duration::from_secs(lasts);
        Ok(JobSession { api: self.api.clone(), token, lasts, leases: Vec::new(), renew_in: renewal(lasts) })
    }

    /// A stored secret as a project: signed in with a token that says which.
    pub async fn read_as_project(&self, jwt: &str, r: &SecretRef) -> StoreResult<String> {
        let session = self.sign_in_with(&self.cfg.project_role, jwt).await?;
        Self::field(&self.secret(&r.path, session.token(), true).await?.fields, r)
    }

    /// Secrets as a CI job: signed in with its ID token, so the secret storage's role
    /// decides what it may read. The session comes with them when something was
    /// made for the job: that lives as long as the session does.
    pub async fn read_as_job(&self, role: &str, jwt: &str, refs: &[&SecretRef]) -> StoreResult<(Vec<String>, Option<JobSession>)> {
        let mut session = self.sign_in_with(role, jwt).await?;
        let token = session.token();
        // a user and a password are of one secret: asked once
        let paths: BTreeSet<&str> = refs.iter().map(|r| r.path.as_str()).collect();
        let read = futures::future::try_join_all(paths.into_iter().map(|path| async move {
            self.secret(path, token, false).await.map(|s| (path, s)).map_err(|e| match e {
                SecretStorageError::Refused(s, why) => SecretStorageError::Refused(s, format!("`{path}`: {why}")),
                e => e,
            })
        }))
        .await?;
        let secrets: BTreeMap<&str, Secret> = read.into_iter().collect();
        let values = refs.iter().map(|r| Self::field(&secrets[r.path.as_str()].fields, r)).collect::<StoreResult<_>>()?;
        let mut leased = false;
        for lease in secrets.into_values().filter_map(|s| s.lease) {
            leased = true;
            if let Some(lasts) = lease.renewable_for {
                session.renew_in = session.renew_in.min(renewal(lasts));
                session.leases.push(lease.id);
            }
        }
        Ok((values, leased.then_some(session)))
    }

    /// Renews a job's session and what it was lent: (how long the session
    /// lasts, when to renew again).
    pub async fn renew_job(&self, token: &str, leases: &[String]) -> StoreResult<(Duration, Duration)> {
        let v = self.api.send(Method::POST, "auth/token/renew-self", Some(&json!({})), Some(token)).await?;
        let secs = |v: &Value| Duration::from_secs(v["lease_duration"].as_u64().unwrap_or(0));
        let lasts = secs(&v["auth"]);
        let renew = leases.iter().map(|id| async move {
            self.api.send(Method::POST, "sys/leases/renew", Some(&json!({ "lease_id": id })), Some(token)).await.map(|v| secs(&v))
        });
        let shortest = futures::future::try_join_all(renew).await?.into_iter().fold(lasts, Duration::min);
        Ok((lasts, renewal(shortest)))
    }

    /// Ends a job's session, and what it was lent; fine when it ended already.
    pub async fn revoke_job(&self, token: &str) -> StoreResult<()> {
        match self.api.revoke(token).await {
            Err(SecretStorageError::Refused(403, _)) => Ok(()),
            r => r,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Kv1,
    Kv2,
    /// One that makes what it gives: databases, clouds.
    Other,
}

fn encode(path: &str) -> String {
    path.split('/').map(crate::blob::encode_segment).collect::<Vec<_>>().join("/")
}

/// Replace the settings that point to the secret storage with their secrets.
pub async fn resolve(cfg: &mut Config) -> anyhow::Result<()> {
    let names: Vec<String> = cfg.secrets_mut().into_iter().filter(|(_, v)| v.starts_with(REFERENCE)).map(|(n, _)| n).collect();
    if names.is_empty() {
        return Ok(());
    }
    let Some(store) = SecretStorage::connect(&cfg.secret_storage).await? else {
        anyhow::bail!("{} read from the secret storage, but secret_storage.address is not set", names.join(", "));
    };
    for (name, value) in cfg.secrets_mut() {
        if let Some(r) = value.strip_prefix(REFERENCE) {
            let r = SecretRef::parse(r).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
            *value = store.read(&r).await.with_context(|| format!("{name}: reading {r}"))?;
            // for many settings, empty means the default: never in silence
            anyhow::ensure!(!value.trim().is_empty(), "{name}: {r} is empty in the secret storage");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_name_a_mount_a_path_and_a_field() {
        let r = SecretRef::parse("secret/forgust/db#url").unwrap();
        assert_eq!((r.path.as_str(), r.field.as_str()), ("secret/forgust/db", "url"));
        assert_eq!(r.to_string(), "secret/forgust/db#url");
        for bad in ["secret/db", "secret#x", "secret/db#", "secret/../sys#x", "secret//db#x", "secret/a?b#x", "#x"] {
            assert!(SecretRef::parse(bad).is_err(), "{bad}");
        }
    }

    #[tokio::test]
    async fn a_reference_without_secret_storage_is_an_error() {
        let mut cfg = Config::default();
        cfg.telemetry.metrics_token = "secretref:secret/forgust#metrics".into();
        let e = resolve(&mut cfg).await.unwrap_err().to_string();
        assert!(e.contains("telemetry.metrics_token") && e.contains("secret_storage.address"), "{e}");
        // and none at all asks nothing
        resolve(&mut Config::default()).await.unwrap();
    }
}
