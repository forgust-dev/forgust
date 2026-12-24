//! HTTP Message Signatures (RFC 9421) on what Forgust sends: two on each request,
//! by keys of the instance's own, Ed25519 and ML-DSA-44, which a quantum computer
//! would not break. Receivers read the public keys at [`DIRECTORY`] and share no
//! secret; they check the two signatures, or the one they know how to.
//!
//! They prove which instance sent a request, not for whom: any project's
//! webhook is signed by the same keys, so what tells them apart is signed too.
//!
//! The ML-DSA signature takes 3 KB of headers, more than some receivers accept:
//! `features.webhooks_post_quantum` turns it off.

use anyhow::Context;
use axum::Router;
use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use base64::Engine;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use ed25519_dalek::Signer;
use ml_dsa::{ExpandedSigningKey, MlDsa44};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::services::instance_keys;
use crate::state::AppState;

/// Where the public keys are (draft-meunier-webbotauth-httpsig-directory): not
/// among those of CI's ID tokens, which cloud providers trust for other things.
pub const DIRECTORY: &str = "/.well-known/http-message-signatures-directory";
const DIRECTORY_TYPE: &str = "application/http-message-signatures-directory+json";

const ED25519_NAME: &str = "http_signatures_ed25519";
const ML_DSA_NAME: &str = "http_signatures_ml_dsa_44";

/// The instance's keys, and their public halves as JWKs.
pub struct Keys {
    ed25519: ed25519_dalek::SigningKey,
    ed25519_jwk: Value,
    ml_dsa: Box<ExpandedSigningKey<MlDsa44>>,
    ml_dsa_jwk: Value,
}

/// `jwk`, with its thumbprint (RFC 7638) as its key id. `jwk` holds only what the
/// thumbprint covers, in alphabetical order.
fn with_kid(mut jwk: Value) -> Value {
    jwk["kid"] = Value::from(URL_SAFE_NO_PAD.encode(Sha256::digest(jwk.to_string())));
    jwk["use"] = Value::from("sig");
    jwk
}

/// RFC 8037.
fn ed25519_jwk(public: &[u8]) -> Value {
    with_kid(json!({ "crv": "Ed25519", "kty": "OKP", "x": URL_SAFE_NO_PAD.encode(public) }))
}

/// RFC 9964.
fn ml_dsa_jwk(public: &[u8]) -> Value {
    with_kid(json!({ "alg": "ML-DSA-44", "kty": "AKP", "pub": URL_SAFE_NO_PAD.encode(public) }))
}

/// The `Signature-Input` of a signature over `components` (name, value).
fn signature_params(components: &[(&str, &str)], created: i64, kid: &str) -> String {
    let names: Vec<String> = components.iter().map(|(name, _)| format!("\"{name}\"")).collect();
    format!("({});created={created};keyid=\"{kid}\"", names.join(" "))
}

/// What is signed (RFC 9421, 2.5): each component on its line, then `params`.
fn signature_base(components: &[(&str, &str)], params: &str) -> String {
    let lines: String = components.iter().map(|(name, value)| format!("\"{name}\": {value}\n")).collect();
    format!("{lines}\"@signature-params\": {params}")
}

impl Keys {
    fn from_seeds(ed25519: &[u8; 32], ml_dsa: &[u8; 32]) -> Keys {
        let ed25519 = ed25519_dalek::SigningKey::from_bytes(ed25519);
        let ml_dsa = Box::new(ExpandedSigningKey::<MlDsa44>::from_seed(&(*ml_dsa).into()));
        Keys {
            ed25519_jwk: ed25519_jwk(ed25519.verifying_key().as_bytes()),
            ml_dsa_jwk: ml_dsa_jwk(&ml_dsa.verifying_key().encode()),
            ed25519,
            ml_dsa,
        }
    }

    /// The `Signature-Input` and `Signature` of a request with these `components`
    /// (name, value: as the receiver sees them).
    fn sign(&self, components: &[(&str, &str)], created: i64, post_quantum: bool) -> anyhow::Result<(String, String)> {
        let params = |jwk: &Value, alg: &str| {
            let kid = jwk["kid"].as_str().expect("set by with_kid");
            format!("{};alg=\"{alg}\"", signature_params(components, created, kid))
        };
        let params_ed = params(&self.ed25519_jwk, "ed25519");
        let sig = self.ed25519.sign(signature_base(components, &params_ed).as_bytes()).to_bytes();
        let mut input = format!("ed25519={params_ed}");
        let mut signature = format!("ed25519=:{}:", STANDARD.encode(sig));
        if post_quantum {
            let params_pq = params(&self.ml_dsa_jwk, "ml-dsa-44");
            let sig = self
                .ml_dsa
                .sign_randomized(signature_base(components, &params_pq).as_bytes(), &[], &mut rand::rng())
                .map_err(|_| anyhow::anyhow!("signing with ML-DSA failed"))?
                .encode();
            input += &format!(", ml-dsa-44={params_pq}");
            signature += &format!(", ml-dsa-44=:{}:", STANDARD.encode(sig));
        }
        Ok((input, signature))
    }
}

/// The headers that sign a POST of `body` to `url`, and `headers` with it.
pub async fn sign_post(
    state: &AppState,
    url: &url::Url,
    headers: &[(&str, &str)],
    body: &[u8],
) -> anyhow::Result<[(&'static str, String); 3]> {
    let (authority, path, query) = target(url);
    let digest = content_digest(body);
    let mut components: Vec<(&str, &str)> =
        vec![("@method", "POST"), ("@authority", &authority), ("@path", &path), ("@query", &query), ("content-digest", &digest)];
    components.extend_from_slice(headers);
    let keys = keys(state).await.context("the signing keys")?;
    let (input, signature) = keys.sign(&components, chrono::Utc::now().timestamp(), state.cfg.features.webhooks_post_quantum)?;
    Ok([("content-digest", digest), ("signature-input", input), ("signature", signature)])
}

/// A `Content-Digest` (RFC 9530): signed, it stands for the body.
fn content_digest(body: &[u8]) -> String {
    format!("sha-256=:{}:", STANDARD.encode(Sha256::digest(body)))
}

/// `@authority`, `@path` and `@query` of a request to `url`. Not `@target-uri`: its
/// scheme is not the one a receiver behind a TLS proxy sees.
fn target(url: &url::Url) -> (String, String, String) {
    // without the port when it is the scheme's own
    let authority = &url[url::Position::BeforeHost..url::Position::AfterPort];
    (authority.to_string(), url.path().to_string(), format!("?{}", url.query().unwrap_or_default()))
}

async fn seed(state: &AppState, name: &str) -> anyhow::Result<[u8; 32]> {
    let seed = instance_keys::load(state, name, || Ok(rand::random::<[u8; 32]>().to_vec())).await?;
    seed.try_into().map_err(|_| anyhow::anyhow!("the key `{name}` is damaged"))
}

async fn keys(state: &AppState) -> anyhow::Result<&Keys> {
    let load = || async { Ok(Keys::from_seeds(&seed(state, ED25519_NAME).await?, &seed(state, ML_DSA_NAME).await?)) };
    state.http_signature_keys.get_or_try_init(load).await
}

pub fn router() -> Router<AppState> {
    Router::new().route(DIRECTORY, get(directory))
}

async fn directory(State(state): State<AppState>) -> Response {
    match keys(&state).await {
        Ok(keys) => {
            let headers = [(header::CONTENT_TYPE, DIRECTORY_TYPE), (header::CACHE_CONTROL, "public, max-age=3600")];
            let mut public = vec![&keys.ed25519_jwk];
            if state.cfg.features.webhooks_post_quantum {
                public.push(&keys.ml_dsa_jwk);
            }
            (headers, json!({ "keys": public }).to_string()).into_response()
        }
        Err(e) => {
            tracing::error!(error = format!("{e:#}"), "HTTP signature keys");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_as_the_rfc_does() {
        // RFC 9421, B.2.6, with the key of B.1.4
        let seed = URL_SAFE_NO_PAD.decode("n4Ni-HpISpVObnQMW0wOhCKROaIKqKtW_2ZYb2p9KcU").unwrap();
        let key = ed25519_dalek::SigningKey::from_bytes(&seed.try_into().unwrap());
        let components = [
            ("date", "Tue, 20 Apr 2021 02:07:55 GMT"),
            ("@method", "POST"),
            ("@path", "/foo"),
            ("@authority", "example.com"),
            ("content-type", "application/json"),
            ("content-length", "18"),
        ];
        let params = signature_params(&components, 1618884473, "test-key-ed25519");
        assert_eq!(
            params,
            r#"("date" "@method" "@path" "@authority" "content-type" "content-length");created=1618884473;keyid="test-key-ed25519""#
        );
        assert_eq!(
            STANDARD.encode(key.sign(signature_base(&components, &params).as_bytes()).to_bytes()),
            "wqcAqbmYJ2ji2glfAMaRy4gruYYnx2nEFN2HN6jrnDnQCK1u02Gb04v9EDgwUPiu4A0w6vuQv5lIp5WPpBKRCw=="
        );
    }

    #[test]
    fn key_ids_are_thumbprints() {
        // RFC 8037, A.3
        let public = URL_SAFE_NO_PAD.decode("11qYAYKxCrfVS_7TyWQHOg7hcvPapiMlrwIaaPcHURo").unwrap();
        assert_eq!(ed25519_jwk(&public)["kid"], "kPrK_qmxVWaYVA9wwBF6Iuo3vVzz7TxHCTwXBygrS4k");
        // RFC 9964, figure 1: the ML-DSA-44 key of an all-zero seed
        assert_eq!(Keys::from_seeds(&[0; 32], &[0; 32]).ml_dsa_jwk["kid"], "T4xl70S7MT6Zeq6r9V9fPJGVn76wfnXJ21-gyo0Gu6o");
    }

    #[test]
    fn digests_as_the_rfc_does() {
        // RFC 9530, B.1
        assert_eq!(content_digest(b"{\"hello\": \"world\"}\n"), "sha-256=:RK/0qy18MlBSVnWgjwz6lZEWjP/lF5HF9bvEF8FabDg=:");
    }

    #[test]
    fn targets_as_the_receiver_sees_them() {
        let of = |u: &str| target(&u.parse().unwrap());
        assert_eq!(of("https://Hooks.example.com:443"), ("hooks.example.com".into(), "/".into(), "?".into()));
        assert_eq!(of("http://[::1]:8080/a%20b?x=1&y=%2F#part"), ("[::1]:8080".into(), "/a%20b".into(), "?x=1&y=%2F".into()));
    }
}
