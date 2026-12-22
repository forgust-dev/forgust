//! The admin area's view of the secret storage: is it set up, does it answer, what is it
//! used for. Read-only: `[secret_storage]` is in the configuration file.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::Admin;
use crate::error::ApiResult;
use crate::secret_storage::SecretStorage;
use crate::state::AppState;

#[derive(Serialize, ToSchema)]
pub struct SecretStorageStatus {
    /// Absent: the configuration has no `[secret_storage]`.
    pub connection: Option<SecretStorageConnection>,
    pub uses: Vec<SecretStoragePurpose>,
    /// The key stored secrets are sealed with, when the secret storage wraps it.
    pub root_key: Option<SecretStorageRootKey>,
    /// Running jobs that hold temporary credentials.
    pub jobs_holding: i64,
    /// Ended jobs whose temporary credentials could not be revoked yet.
    pub jobs_unrevoked: i64,
}

#[derive(Serialize, ToSchema)]
pub struct SecretStorageConnection {
    /// Without a user or a password.
    pub address: String,
    pub namespace: String,
    /// `approle` or `token`.
    pub auth: String,
    /// Why it can't be used now.
    pub error: Option<String>,
    /// How long it took to answer.
    pub millis: u64,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum SecretStoragePurposeKind {
    RootKey,
    IdTokens,
    Commits,
    JobSecrets,
    AdminTokens,
    ProjectTokens,
}

impl SecretStoragePurposeKind {
    fn name(self) -> &'static str {
        match self {
            Self::RootKey => "root key",
            Self::IdTokens => "CI ID tokens",
            Self::Commits => "signed commits",
            Self::JobSecrets => "job secrets",
            Self::AdminTokens => "admin area tokens",
            Self::ProjectTokens => "project tokens",
        }
    }
}

/// Something the secret storage can be used for.
#[derive(Serialize, ToSchema)]
pub struct SecretStoragePurpose {
    pub kind: SecretStoragePurposeKind,
    pub on: bool,
    /// The transit key, the role or the folder it uses.
    pub uses: Option<String>,
    /// Why it does not work now (its key can't be used).
    pub error: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct SecretStorageRootKey {
    pub version: i32,
    /// In use since.
    pub since: DateTime<Utc>,
    /// A newer key waits for every server to load it.
    pub loading: bool,
    /// What older keys sealed is being re-encrypted.
    pub resealing: bool,
}

fn shown_address(address: &str) -> String {
    let Ok(mut url) = url::Url::parse(address.trim()) else { return String::new() };
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_query(None);
    url.as_str().trim_end_matches('/').into()
}

/// Why the transit key `key` can't be used to sign.
async fn signing_error(store: &SecretStorage, key: &str, kind: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    store.signing_key(key, kind).await.err().map(|e| e.to_string())
}

/// Whether the secret storage is set up and answers, and what it is used for. Asks it now.
#[utoipa::path(get, path = "/api/v1/admin/secret_storage", responses((status = 200, body = SecretStorageStatus)), tag = "admin")]
pub async fn status(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<SecretStorageStatus>> {
    Ok(Json(examine(&state).await?))
}

/// Its state in one line, for the health checks: how it is (`ok`, `warn`, `fail`), and why.
/// None when there is no secret storage: it is optional.
pub fn health(s: &SecretStorageStatus) -> Option<(&'static str, String)> {
    let c = s.connection.as_ref()?;
    if let Some(e) = &c.error {
        return Some(("fail", format!("{}: {e}", c.address)));
    }
    let failing: Vec<String> = s.uses.iter().filter_map(|u| Some(format!("{}: {}", u.kind.name(), u.error.as_ref()?))).collect();
    if !failing.is_empty() {
        return Some(("fail", failing.join(" · ")));
    }
    if s.jobs_unrevoked > 0 {
        return Some(("warn", format!("{}: temporary credentials of {} ended job(s) not revoked yet", c.address, s.jobs_unrevoked)));
    }
    let on = s.uses.iter().filter(|u| u.on).count();
    Some(("ok", format!("{}: signed in, its keys can be used · {on} of {} uses on", c.address, s.uses.len())))
}

pub async fn examine(state: &AppState) -> ApiResult<SecretStorageStatus> {
    let Some(store) = state.secret_storage.as_deref() else {
        return Ok(SecretStorageStatus { connection: None, uses: Vec::new(), root_key: None, jobs_holding: 0, jobs_unrevoked: 0 });
    };
    let c = store.config();
    let (key, jobs) = tokio::try_join!(forgust_db::data_keys::status(&state.db), forgust_db::ci_job_leases::counts(&state.db))?;
    let key = key.filter(|_| !c.transit_key.is_empty());

    let asked = Instant::now();
    let error = store.check().await.err().map(|e| e.to_string());
    let millis = asked.elapsed().as_millis() as u64;
    // one that does not answer is not asked three times more
    let (root, id_tokens, commits) = if error.is_some() {
        (None, None, None)
    } else {
        let root = async {
            match &key {
                Some(k) => store.unwrap(&k.wrapped).await.err().map(|e| e.to_string()),
                None => None,
            }
        };
        tokio::join!(root, signing_error(store, &c.ci_signing_key, "ecdsa-p256"), signing_error(store, &c.commit_signing_key, "ed25519"))
    };

    use SecretStoragePurposeKind::*;
    let purpose = |kind, uses: &str, error| {
        let uses = uses.trim_matches('/');
        SecretStoragePurpose { kind, on: !uses.is_empty(), uses: (!uses.is_empty()).then(|| uses.into()), error }
    };
    let mut root = purpose(RootKey, &c.transit_key, root);
    // named, but the key is still the local one
    root.on = key.is_some();
    let mut jobs_read = purpose(JobSecrets, &c.ci_role, None);
    // without a default role, each secret of a workflow names its own
    jobs_read.on = !c.ci_auth_mount.is_empty();
    Ok(SecretStorageStatus {
        connection: Some(SecretStorageConnection {
            address: shown_address(&c.address),
            namespace: c.namespace.clone(),
            auth: c.auth.clone(),
            error,
            millis,
        }),
        uses: vec![
            root,
            purpose(IdTokens, &c.ci_signing_key, id_tokens),
            purpose(Commits, &c.commit_signing_key, commits),
            jobs_read,
            purpose(AdminTokens, &c.admin_path, None),
            purpose(ProjectTokens, &c.project_role, None),
        ],
        root_key: key.map(|k| SecretStorageRootKey { version: k.version, since: k.since, loading: k.loading, resealing: k.resealing }),
        jobs_holding: jobs.held,
        jobs_unrevoked: jobs.unrevoked,
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_shows_no_password() {
        assert_eq!(super::shown_address("https://me:secret@bao.example.com:8200/?a=b"), "https://bao.example.com:8200");
    }
}
