//! CI `id_tokens`: OIDC tokens a job hands to a cloud provider (AWS,
//! GCP, Vault...) to prove which project, ref and environment it runs for.
//! Signed with the instance's P-256 key (ES256; GitLab uses RS256, which the
//! usual consumers accept alike), or by the secret storage's transit engine, which then
//! never lets the key out (ADR-0033); the issuer is `server.external_url`, its
//! keys at `/oauth/discovery/keys`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::Router;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ring::rand::SystemRandom;
use ring::signature::{ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair};
use serde_json::{Value, json};
use sha2::Digest;

use crate::ci::workflows::JobProblem;
use crate::secret_storage::{SecretStorage, SigningVersion, TransitKey};
use crate::state::AppState;

const KEY_NAME: &str = "ci_id_tokens_es256";

pub struct SigningKey {
    pair: EcdsaKeyPair,
    pub kid: String,
}

/// The JWK of an uncompressed P-256 point, and its key id.
fn jwk(point: &[u8]) -> (String, Value) {
    let kid = URL_SAFE_NO_PAD.encode(&sha2::Sha256::digest(point)[..16]);
    let jwk = json!({
        "kty": "EC", "crv": "P-256", "alg": "ES256", "use": "sig", "kid": kid,
        "x": URL_SAFE_NO_PAD.encode(&point[1..33]), "y": URL_SAFE_NO_PAD.encode(&point[33..65]),
    });
    (kid, jwk)
}

/// What a JWT's signature covers: its header and claims.
fn signing_input(kid: &str, claims: &Value) -> anyhow::Result<String> {
    let head = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&json!({ "alg": "ES256", "typ": "JWT", "kid": kid }))?);
    Ok(format!("{head}.{}", URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims)?)))
}

impl SigningKey {
    fn from_pkcs8(der: &[u8]) -> anyhow::Result<Self> {
        let pair = EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, der, &SystemRandom::new())
            .map_err(|_| anyhow::anyhow!("the CI signing key is damaged"))?;
        let kid = jwk(pair.public_key().as_ref()).0;
        Ok(SigningKey { pair, kid })
    }

    /// The public key as a JWK.
    pub fn jwk(&self) -> Value {
        jwk(self.pair.public_key().as_ref()).1
    }

    pub fn sign(&self, claims: &Value) -> anyhow::Result<String> {
        let input = signing_input(&self.kid, claims)?;
        let sig = self.pair.sign(&SystemRandom::new(), input.as_bytes()).map_err(|_| anyhow::anyhow!("signing failed"))?;
        Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref())))
    }
}

/// A version of the secret storage's signing key, its public half.
struct Remote {
    version: u64,
    created_at: chrono::DateTime<chrono::Utc>,
    kid: String,
    jwk: Value,
}

impl Remote {
    fn of(v: SigningVersion) -> anyhow::Result<Remote> {
        use rustls_pki_types::pem::PemObject;
        let der = rustls_pki_types::SubjectPublicKeyInfoDer::from_pem_slice(v.public_key.as_bytes())
            .map_err(|e| anyhow::anyhow!("the secret storage's public key: {e}"))?;
        // a P-256 key's description ends with its uncompressed point
        let point = der.as_ref().len().checked_sub(65).map(|at| &der.as_ref()[at..]).filter(|p| p[0] == 4);
        let (kid, jwk) = jwk(point.ok_or_else(|| anyhow::anyhow!("the secret storage's public key is not on P-256"))?);
        Ok(Remote { version: v.version, created_at: v.created_at, kid, jwk })
    }
}

/// How long the versions of the secret storage's key are remembered. A new one signs only
/// once every process publishes it.
const REMOTE_FRESH: Duration = Duration::from_secs(30);
const NEW_VERSION_WAITS: chrono::Duration = chrono::Duration::seconds(90);

/// The longest a token lives: how long a key is published after its last one.
const MAX_LIFETIME_SECS: i64 = 86400;

/// What signs CI ID tokens: the instance's key, or the secret storage's.
pub struct Signer {
    local: tokio::sync::OnceCell<Arc<SigningKey>>,
    remote: tokio::sync::Mutex<Option<(Instant, Arc<Vec<Remote>>)>>,
}

/// The secret storage, when it signs.
fn remote_signer(store: Option<&SecretStorage>) -> Option<&SecretStorage> {
    store.filter(|s| s.key_name(TransitKey::IdTokens).is_some())
}

impl Signer {
    /// With the secret storage, checks that its key is there, and stops the instance's own
    /// from signing (it is published for a while longer).
    pub async fn new(db: &sqlx::PgPool, store: Option<&SecretStorage>) -> anyhow::Result<Signer> {
        use anyhow::Context;
        let signer = Signer { local: Default::default(), remote: Default::default() };
        let store = remote_signer(store);
        if let Some(store) = store {
            signer.remote_keys(store).await.with_context(|| store.reading(TransitKey::IdTokens))?;
        }
        forgust_db::ci::retire_instance_key(db, KEY_NAME, store.is_some()).await?;
        Ok(signer)
    }

    async fn remote_keys(&self, store: &SecretStorage) -> anyhow::Result<Arc<Vec<Remote>>> {
        let mut held = self.remote.lock().await;
        if let Some((at, keys)) = held.as_ref()
            && at.elapsed() < REMOTE_FRESH
        {
            return Ok(keys.clone());
        }
        let read = match store.versions(TransitKey::IdTokens).await {
            Ok(v) => v.into_iter().map(Remote::of).collect::<anyhow::Result<Vec<_>>>(),
            Err(e) => Err(e.into()),
        };
        let keys = match (read, held.as_ref()) {
            (Ok(keys), _) => Arc::new(keys),
            // the secret storage is away: what it published still checks the tokens out there
            (Err(e), Some((_, keys))) => {
                tracing::warn!(error = format!("{e:#}"), "the secret storage's signing key not read again");
                keys.clone()
            }
            (Err(e), None) => return Err(e),
        };
        *held = Some((Instant::now(), keys.clone()));
        Ok(keys)
    }

    async fn sign(&self, state: &AppState, claims: &Value) -> anyhow::Result<String> {
        let Some(store) = remote_signer(state.secret_storage.as_deref()) else { return key(state).await?.sign(claims) };
        // the job's log says why it has no token
        self.sign_remotely(store, claims).await.map_err(|e| JobProblem(format!("the job's ID token was not signed: {e:#}")).into())
    }

    async fn sign_remotely(&self, store: &SecretStorage, claims: &Value) -> anyhow::Result<String> {
        let keys = self.remote_keys(store).await?;
        let now = chrono::Utc::now();
        let k = keys.iter().rev().find(|k| now - k.created_at > NEW_VERSION_WAITS).or(keys.first());
        let k = k.ok_or_else(|| anyhow::anyhow!("the secret storage's signing key has no version"))?;
        let input = signing_input(&k.kid, claims)?;
        let sig = store.sign_jws(k.version, input.as_bytes()).await?;
        Ok(format!("{input}.{sig}"))
    }

    async fn published(&self, state: &AppState) -> anyhow::Result<Vec<Value>> {
        let Some(store) = remote_signer(state.secret_storage.as_deref()) else { return Ok(vec![key(state).await?.jwk()]) };
        let mut out: Vec<Value> = self.remote_keys(store).await?.iter().rev().map(|k| k.jwk.clone()).collect();
        if forgust_db::ci::instance_key_retired_since(&state.db, KEY_NAME, MAX_LIFETIME_SECS as f64).await? {
            out.push(key(state).await?.jwk());
        }
        Ok(out)
    }
}

/// The instance's key: made on first use and kept (encrypted) in the database.
pub async fn key(state: &AppState) -> anyhow::Result<Arc<SigningKey>> {
    state
        .ci_signer
        .local
        .get_or_try_init(|| async {
            let der = crate::services::instance_keys::load(state, KEY_NAME, || {
                let der = EcdsaKeyPair::generate_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, &SystemRandom::new())
                    .map_err(|_| anyhow::anyhow!("key generation failed"))?;
                Ok(der.as_ref().to_vec())
            })
            .await?;
            Ok::<_, anyhow::Error>(Arc::new(SigningKey::from_pkcs8(&der)?))
        })
        .await
        .cloned()
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/.well-known/openid-configuration", get(discovery))
        .route("/oauth/discovery/keys", get(jwks))
        .route("/-/jwks", get(jwks))
}

async fn discovery(State(state): State<AppState>) -> Response {
    let iss = state.cfg.server.external_url.clone();
    axum::Json(json!({
        "issuer": iss,
        "jwks_uri": format!("{iss}/oauth/discovery/keys"),
        "response_types_supported": ["id_token"],
        "subject_types_supported": ["public", "pairwise"],
        "id_token_signing_alg_values_supported": ["ES256"],
        "claims_supported": [
            "sub", "aud", "exp", "iat", "iss", "jti", "nbf", "namespace_id", "namespace_path", "project_id",
            "project_path", "user_id", "user_login", "user_email", "pipeline_id", "pipeline_source", "job_id",
            "ref", "ref_type", "ref_path", "ref_protected", "environment", "environment_protected",
            "deployment_tier", "runner_id", "runner_environment", "sha", "project_visibility", "token_use",
        ],
    }))
    .into_response()
}

async fn jwks(State(state): State<AppState>) -> Response {
    match state.ci_signer.published(&state).await {
        Ok(keys) => axum::Json(json!({ "keys": keys })).into_response(),
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "CI signing key");
            axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// What a job's token says about it (GitLab's claim names).
pub struct JobFacts<'a> {
    pub project: &'a forgust_db::projects::Project,
    pub namespace_path: &'a str,
    pub user: Option<&'a forgust_db::users::User>,
    pub pipeline: &'a forgust_db::ci::Pipeline,
    pub job_id: i64,
    pub runner_id: i64,
    pub environment: Option<(&'a str, &'a str, bool)>,
    pub timeout_secs: i64,
}

impl JobFacts<'_> {
    /// The token the job signs in to the secret storage with.
    pub async fn token_for(&self, state: &AppState, audience: &str) -> anyhow::Result<String> {
        let made = tokens(state, self, &[(String::new(), vec![audience.to_string()])]).await?;
        made.into_iter().next().map(|(_, jwt)| jwt).ok_or_else(|| anyhow::anyhow!("no token was made"))
    }
}

/// The token a project signs in to the secret storage with, for the secrets of its
/// settings (mirrors, webhooks). `token_use` tells it from a job's: a job
/// chooses its token's audience, never its claims.
pub async fn project_token(state: &AppState, p: &forgust_db::projects::Project, audience: &str) -> anyhow::Result<String> {
    let now = chrono::Utc::now().timestamp();
    let claims = json!({
        "iss": state.cfg.server.external_url,
        "sub": format!("project_path:{}", p.full_path),
        "aud": audience,
        "iat": now, "nbf": now - 5, "exp": now + 300,
        "jti": crate::crypto::random_urlsafe(16),
        "token_use": "project",
        "namespace_id": p.namespace_id.to_string(),
        "project_id": p.id.to_string(),
        "project_path": p.full_path,
    });
    state.ci_signer.sign(state, &claims).await
}

/// The ref of the commit a merge train's pipeline tests; None for any other pipeline.
async fn train_ref(state: &AppState, pl: &forgust_db::ci::Pipeline) -> anyhow::Result<Option<String>> {
    let Some(mr) = pl.merge_request_id else { return Ok(None) };
    if !forgust_db::ci::is_merge_train(&state.db, pl.id).await? {
        return Ok(None);
    }
    let mr = forgust_db::merge_requests::find_by_id(&state.db, mr).await?.ok_or_else(|| anyhow::anyhow!("merge request vanished"))?;
    Ok(Some(crate::services::merge_train::train_ref(mr.iid)))
}

/// One token per `id_tokens` entry: (variable name, JWT).
pub async fn tokens(state: &AppState, f: &JobFacts<'_>, wanted: &[(String, Vec<String>)]) -> anyhow::Result<Vec<(String, String)>> {
    let now = chrono::Utc::now().timestamp();
    let (ref_type, git_ref, ref_path) = match train_ref(state, f.pipeline).await? {
        // not the source branch's commit, but its merge with the target: never named as the branch
        Some(r) => ("merge_train", r.clone(), r),
        None if f.pipeline.tag => ("tag", f.pipeline.git_ref.clone(), format!("refs/tags/{}", f.pipeline.git_ref)),
        None => ("branch", f.pipeline.git_ref.clone(), format!("refs/heads/{}", f.pipeline.git_ref)),
    };
    let visibility = match f.project.visibility {
        forgust_db::visibility::PUBLIC => "public",
        forgust_db::visibility::INTERNAL => "internal",
        _ => "private",
    };
    let claims = |aud: &[String]| {
        let mut c = json!({
            "iss": state.cfg.server.external_url,
            "sub": format!("project_path:{}:ref_type:{ref_type}:ref:{git_ref}", f.project.full_path),
            "aud": if aud.len() == 1 { Value::String(aud[0].clone()) } else { json!(aud) },
            "iat": now, "nbf": now - 5, "exp": now + f.timeout_secs.clamp(300, MAX_LIFETIME_SECS),
            "jti": crate::crypto::random_urlsafe(16),
            "namespace_id": f.project.namespace_id.to_string(),
            "namespace_path": f.namespace_path,
            "project_id": f.project.id.to_string(),
            "project_path": f.project.full_path,
            "token_use": "job",
            "project_visibility": visibility,
            "pipeline_id": f.pipeline.id.to_string(),
            "pipeline_source": f.pipeline.source,
            "job_id": f.job_id.to_string(),
            "ref": git_ref,
            "ref_type": ref_type,
            "ref_path": ref_path,
            "ref_protected": f.pipeline.protected.to_string(),
            "runner_id": f.runner_id,
            "runner_environment": "self-hosted",
            "sha": f.pipeline.sha,
        });
        if let Some(u) = f.user {
            c["user_id"] = Value::String(u.id.to_string());
            c["user_login"] = Value::String(u.username.clone());
            c["user_email"] = Value::String(u.email.clone());
        }
        if let Some((env, tier, protected)) = f.environment {
            c["environment"] = Value::String(env.into());
            c["deployment_tier"] = Value::String(tier.into());
            c["environment_protected"] = Value::String(protected.to_string());
        }
        c
    };
    let sign = |(name, aud): &(String, Vec<String>)| {
        let (name, c) = (name.clone(), claims(aud));
        async move { anyhow::Ok((name, state.ci_signer.sign(state, &c).await?)) }
    };
    futures::future::try_join_all(wanted.iter().map(sign)).await
}
