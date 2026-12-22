//! OpenBao, the optional secrets backend (`[openbao]`, ADR-0033): a small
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

use crate::config::{Config, OpenBaoConfig};

/// What marks a setting as a reference rather than the secret.
pub const REFERENCE: &str = "openbao:";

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

/// Why OpenBao gave nothing. Its text never holds a secret.
#[derive(Debug, thiserror::Error)]
pub enum BaoError {
    #[error("OpenBao can't be reached ({0})")]
    Unreachable(String),
    #[error("OpenBao is sealed")]
    Sealed,
    /// Status, and what it says.
    #[error("OpenBao refused ({0}): {1}")]
    Refused(u16, String),
    #[error("{0}")]
    Other(String),
}

type BaoResult<T> = Result<T, BaoError>;

struct Token {
    value: String,
    /// When to renew it (two thirds of its life), and when it ends; `None`: it doesn't.
    until: Option<(Instant, Instant)>,
    renewable: bool,
}

impl Token {
    fn of(auth: &Value) -> BaoResult<Token> {
        let value = auth["client_token"].as_str().ok_or_else(|| BaoError::Other("OpenBao's sign-in gave no token".into()))?;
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
    pub public_pem: String,
    pub created_at: chrono::DateTime<chrono::Utc>,
}

pub struct OpenBao {
    cfg: OpenBaoConfig,
    base: String,
    http: reqwest::Client,
    token: Mutex<Option<Token>>,
}

impl OpenBao {
    /// Signed in, or why it can't be. `None` without `[openbao]`.
    pub async fn connect(cfg: &OpenBaoConfig) -> anyhow::Result<Option<OpenBao>> {
        if !cfg.enabled() {
            return Ok(None);
        }
        let url = url::Url::parse(cfg.address.trim()).context("openbao.address")?;
        anyhow::ensure!(matches!(url.scheme(), "http" | "https"), "openbao.address: an http or https URL");
        let http = crate::tls::http_client().timeout(Duration::from_secs(cfg.timeout_secs.max(1))).build()?;
        let bao = OpenBao { cfg: cfg.clone(), base: format!("{}/v1", url.as_str().trim_end_matches('/')), http, token: Mutex::new(None) };
        bao.keep_signed_in().await.with_context(|| format!("signing in to OpenBao at {}", cfg.address))?;
        if cfg.auth == "token" {
            tracing::warn!("openbao.auth is `token`: for development only, use approle or kubernetes");
        }
        if url.scheme() == "http" && !crate::oauth::is_loopback(&url) {
            tracing::warn!("openbao.address is plain http: secrets cross the network unencrypted");
        }
        Ok(Some(bao))
    }

    pub fn config(&self) -> &OpenBaoConfig {
        &self.cfg
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>, token: Option<&str>) -> BaoResult<Value> {
        let mut req = self.http.request(method, format!("{}/{path}", self.base)).header("X-Vault-Request", "true");
        if !self.cfg.namespace.is_empty() {
            req = req.header("X-Vault-Namespace", &self.cfg.namespace);
        }
        if let Some(t) = token {
            req = req.header("X-Vault-Token", t);
        }
        if let Some(b) = body {
            req = req.json(b);
        }
        // the innermost reason ("connection refused"), without the URL
        let unreachable = |e: reqwest::Error| {
            BaoError::Unreachable(if e.is_timeout() { "no answer in time".into() } else { anyhow::Error::from(e).root_cause().to_string() })
        };
        let resp = req.send().await.map_err(unreachable)?;
        let status = resp.status();
        let bytes = resp.bytes().await.map_err(unreachable)?;
        if status.is_success() {
            if bytes.is_empty() {
                return Ok(Value::Null);
            }
            return serde_json::from_slice(&bytes).map_err(|_| BaoError::Other("OpenBao's answer is not JSON".into()));
        }
        let said = serde_json::from_slice::<Value>(&bytes).ok();
        let errors = said.as_ref().and_then(|v| v["errors"].as_array()).map(|a| {
            let all: Vec<&str> = a.iter().filter_map(Value::as_str).collect();
            all.join("; ").split_whitespace().collect::<Vec<_>>().join(" ")
        });
        let errors = errors.filter(|e| !e.is_empty()).unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_lowercase());
        if status == StatusCode::SERVICE_UNAVAILABLE && errors.contains("sealed") {
            return Err(BaoError::Sealed);
        }
        Err(BaoError::Refused(status.as_u16(), errors.chars().take(500).collect()))
    }

    async fn sign_in(&self) -> BaoResult<Token> {
        let c = &self.cfg;
        let read = |what: &str, p: &std::path::Path| {
            std::fs::read_to_string(p)
                .map(|s| s.trim().to_string())
                .map_err(|e| BaoError::Other(format!("openbao.{what}: reading {}: {e}", p.display())))
        };
        let (default_mount, body) = match c.auth.as_str() {
            "approle" => {
                let secret_id = read("secret_id_file", &c.secret_id_file)?;
                ("approle", json!({ "role_id": c.role_id, "secret_id": secret_id }))
            }
            // read each time: Kubernetes replaces it
            "kubernetes" => {
                let jwt = read("kubernetes_token_file", &c.kubernetes_token_file)?;
                ("kubernetes", json!({ "role": c.kubernetes_role, "jwt": jwt }))
            }
            "token" => {
                self.send(Method::GET, "auth/token/lookup-self", None, Some(&c.token)).await?;
                return Ok(Token { value: c.token.clone(), until: None, renewable: false });
            }
            other => return Err(BaoError::Other(format!("openbao.auth is approle, kubernetes or token, not `{other}`"))),
        };
        let mount = if c.auth_mount.is_empty() { default_mount } else { c.auth_mount.trim_matches('/') };
        Token::of(&self.send(Method::POST, &format!("auth/{mount}/login"), Some(&body), None).await?["auth"])
    }

    /// Forgust's token, renewed when two thirds of its life are over; a new
    /// sign-in when it can't be, or when `refused` is the one it has.
    async fn token(&self, refused: Option<&str>) -> BaoResult<String> {
        let mut held = self.token.lock().await;
        if let Some(t) = held.as_ref().filter(|t| refused != Some(t.value.as_str())) {
            let now = Instant::now();
            match t.until {
                Some((renew, end)) if now >= renew => {
                    if t.renewable && now < end {
                        let renewed = self.send(Method::POST, "auth/token/renew-self", Some(&json!({})), Some(&t.value)).await;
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
    pub async fn keep_signed_in(&self) -> BaoResult<()> {
        self.token(None).await.map(|_| ())
    }

    /// A request as Forgust; one refused is tried once more with a new sign-in
    /// (the token may have been revoked).
    async fn call(&self, method: Method, path: &str, body: Option<&Value>) -> BaoResult<Value> {
        let token = self.token(None).await?;
        match self.send(method.clone(), path, body, Some(&token)).await {
            Err(BaoError::Refused(403, _)) if self.cfg.auth != "token" => {
                let token = self.token(Some(&token)).await?;
                self.send(method, path, body, Some(&token)).await
            }
            r => r,
        }
    }

    fn transit(&self, op: &str, key: &str) -> String {
        format!("{}/{op}/{key}", self.cfg.transit_mount.trim_matches('/'))
    }

    /// A data key (base64), encrypted by the transit key.
    pub async fn wrap(&self, key: &str) -> BaoResult<String> {
        let path = self.transit("encrypt", &self.cfg.transit_key);
        let v = self.call(Method::POST, &path, Some(&json!({ "plaintext": key }))).await?;
        v["data"]["ciphertext"].as_str().map(str::to_string).ok_or_else(|| BaoError::Other("transit gave no ciphertext".into()))
    }

    pub async fn unwrap(&self, wrapped: &str) -> BaoResult<String> {
        let path = self.transit("decrypt", &self.cfg.transit_key);
        let v = self.call(Method::POST, &path, Some(&json!({ "ciphertext": wrapped }))).await?;
        v["data"]["plaintext"].as_str().map(str::to_string).ok_or_else(|| BaoError::Other("transit gave no plaintext".into()))
    }

    /// The versions of the key that signs CI ID tokens, oldest first.
    pub async fn signing_key(&self) -> BaoResult<Vec<SigningVersion>> {
        let v = self.call(Method::GET, &self.transit("keys", &self.cfg.ci_signing_key), None).await?;
        let kind = v["data"]["type"].as_str().unwrap_or_default();
        if kind != "ecdsa-p256" {
            return Err(BaoError::Other(format!("the transit key `{}` is {kind}: it must be ecdsa-p256", self.cfg.ci_signing_key)));
        }
        let mut out: Vec<SigningVersion> = v["data"]["keys"]
            .as_object()
            .into_iter()
            .flatten()
            .filter_map(|(n, k)| {
                Some(SigningVersion {
                    version: n.parse().ok()?,
                    public_pem: k["public_key"].as_str()?.into(),
                    created_at: k["creation_time"].as_str()?.parse().ok()?,
                })
            })
            .collect();
        out.sort_by_key(|k| k.version);
        if out.is_empty() {
            return Err(BaoError::Other(format!("the transit key `{}` has no version", self.cfg.ci_signing_key)));
        }
        Ok(out)
    }

    /// A JWS signature (ES256) of `input`, URL-safe base64.
    pub async fn sign(&self, version: u64, input: &[u8]) -> BaoResult<String> {
        let body = json!({ "input": STANDARD.encode(input), "marshaling_algorithm": "jws", "key_version": version });
        let v = self.call(Method::POST, &format!("{}/sha2-256", self.transit("sign", &self.cfg.ci_signing_key)), Some(&body)).await?;
        // `vault:v1:<signature>`
        let sig = v["data"]["signature"].as_str().and_then(|s| s.rsplit(':').next());
        sig.map(str::to_string).ok_or_else(|| BaoError::Other("transit gave no signature".into()))
    }

    /// Where the API reads a KV secret: version 2 puts `data/` after the mount.
    async fn kv_path(&self, path: &str, token: &str) -> BaoResult<(String, bool)> {
        let v = self.send(Method::GET, &format!("sys/internal/ui/mounts/{}", encode(path)), None, Some(token)).await?;
        let d = &v["data"];
        let mount = d["path"].as_str().unwrap_or_default().trim_matches('/');
        let rest = path.strip_prefix(mount).map(|r| r.trim_matches('/')).filter(|r| !mount.is_empty() && !r.is_empty());
        let Some(rest) = rest else { return Err(BaoError::Other(format!("`{path}` is not in a KV mount"))) };
        let v2 = d["options"]["version"].as_str() == Some("2");
        Ok((format!("{}/{}{}", encode(mount), if v2 { "data/" } else { "" }, encode(rest)), v2))
    }

    /// All the fields of the secret at `path`.
    async fn secret(&self, path: &str, token: &str) -> BaoResult<Value> {
        let (at, v2) = self.kv_path(path, token).await?;
        let mut v = match self.send(Method::GET, &at, None, Some(token)).await {
            Err(BaoError::Refused(404, _)) => return Err(BaoError::Other(format!("OpenBao has no secret at `{path}`"))),
            v => v?,
        };
        Ok(if v2 { v["data"]["data"].take() } else { v["data"].take() })
    }

    fn field(secret: &Value, r: &SecretRef) -> BaoResult<String> {
        match &secret[&r.field] {
            Value::String(s) => Ok(s.clone()),
            Value::Null => Err(BaoError::Other(format!("the secret at `{}` has no field `{}`", r.path, r.field))),
            Value::Object(_) | Value::Array(_) => Err(BaoError::Other(format!("`{r}` is not a single value"))),
            other => Ok(other.to_string()),
        }
    }

    /// A secret Forgust itself may read (its configuration's).
    pub async fn read(&self, r: &SecretRef) -> BaoResult<String> {
        let token = self.token(None).await?;
        Self::field(&self.secret(&r.path, &token).await?, r)
    }

    /// Secrets as a CI job: signed in with its ID token, so OpenBao's role
    /// decides what it may read.
    pub async fn read_as_job(&self, role: &str, jwt: &str, refs: &[&SecretRef]) -> BaoResult<Vec<String>> {
        let login = format!("auth/{}/login", self.cfg.ci_auth_mount.trim_matches('/'));
        let v = self.send(Method::POST, &login, Some(&json!({ "role": role, "jwt": jwt })), None).await?;
        let token = &Token::of(&v["auth"])?.value;
        // a user and a password are often of one secret: asked once
        let paths: BTreeSet<&str> = refs.iter().map(|r| r.path.as_str()).collect();
        let read = futures::future::try_join_all(paths.into_iter().map(|path| async move {
            self.secret(path, token).await.map(|s| (path, s)).map_err(|e| match e {
                BaoError::Refused(s, why) => BaoError::Refused(s, format!("`{path}`: {why}")),
                e => e,
            })
        }))
        .await;
        // it served: no need to leave it valid
        if let Err(e) = self.send(Method::POST, "auth/token/revoke-self", Some(&json!({})), Some(token)).await {
            tracing::debug!(error = %e, "a job's OpenBao token not revoked");
        }
        let secrets: BTreeMap<&str, Value> = read?.into_iter().collect();
        refs.iter().map(|r| Self::field(&secrets[r.path.as_str()], r)).collect()
    }
}

fn encode(path: &str) -> String {
    path.split('/').map(crate::blob::encode_segment).collect::<Vec<_>>().join("/")
}

/// Replace the settings that point to OpenBao with their secrets.
pub async fn resolve(cfg: &mut Config) -> anyhow::Result<()> {
    let names: Vec<String> = cfg.secrets_mut().into_iter().filter(|(_, v)| v.starts_with(REFERENCE)).map(|(n, _)| n).collect();
    if names.is_empty() {
        return Ok(());
    }
    let Some(bao) = OpenBao::connect(&cfg.openbao).await? else {
        anyhow::bail!("{} read from OpenBao, but openbao.address is not set", names.join(", "));
    };
    for (name, value) in cfg.secrets_mut() {
        if let Some(r) = value.strip_prefix(REFERENCE) {
            let r = SecretRef::parse(r).map_err(|e| anyhow::anyhow!("{name}: {e}"))?;
            *value = bao.read(&r).await.with_context(|| format!("{name}: reading {r}"))?;
            // for many settings, empty means the default: never in silence
            anyhow::ensure!(!value.trim().is_empty(), "{name}: {r} is empty in OpenBao");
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
    async fn a_reference_without_openbao_is_an_error() {
        let mut cfg = Config::default();
        cfg.telemetry.metrics_token = "openbao:secret/forgust#metrics".into();
        let e = resolve(&mut cfg).await.unwrap_err().to_string();
        assert!(e.contains("telemetry.metrics_token") && e.contains("openbao.address"), "{e}");
        // and none at all asks nothing
        resolve(&mut Config::default()).await.unwrap();
    }
}
