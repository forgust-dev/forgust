//! The admin area's view of OpenBao: is it set up, does it answer, what is it
//! used for. Read-only: `[openbao]` is in the configuration file.

use std::time::Instant;

use axum::Json;
use axum::extract::State;
use chrono::{DateTime, Utc};
use serde::Serialize;
use utoipa::ToSchema;

use crate::auth::Admin;
use crate::error::ApiResult;
use crate::openbao::OpenBao;
use crate::state::AppState;

#[derive(Serialize, ToSchema)]
pub struct OpenBaoStatus {
    /// Absent: the configuration has no `[openbao]`.
    pub connection: Option<OpenBaoConnection>,
    pub uses: Vec<OpenBaoPurpose>,
    /// The key stored secrets are sealed with, when OpenBao wraps it.
    pub root_key: Option<OpenBaoRootKey>,
    /// Running jobs that hold temporary credentials.
    pub jobs_holding: i64,
    /// Ended jobs whose temporary credentials could not be revoked yet.
    pub jobs_unrevoked: i64,
}

#[derive(Serialize, ToSchema)]
pub struct OpenBaoConnection {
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
pub enum OpenBaoPurposeKind {
    RootKey,
    IdTokens,
    Commits,
    JobSecrets,
    AdminTokens,
    ProjectTokens,
}

/// Something OpenBao can be used for.
#[derive(Serialize, ToSchema)]
pub struct OpenBaoPurpose {
    pub kind: OpenBaoPurposeKind,
    pub on: bool,
    /// The transit key, the role or the folder it uses.
    pub uses: Option<String>,
    /// Why it does not work now (its key can't be used).
    pub error: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct OpenBaoRootKey {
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
async fn signing_error(bao: &OpenBao, key: &str, kind: &str) -> Option<String> {
    if key.is_empty() {
        return None;
    }
    bao.signing_key(key, kind).await.err().map(|e| e.to_string())
}

/// Whether OpenBao is set up and answers, and what it is used for. Asks it now.
#[utoipa::path(get, path = "/api/v1/admin/openbao", responses((status = 200, body = OpenBaoStatus)), tag = "admin")]
pub async fn status(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<OpenBaoStatus>> {
    let Some(bao) = state.openbao.as_deref() else {
        return Ok(Json(OpenBaoStatus { connection: None, uses: Vec::new(), root_key: None, jobs_holding: 0, jobs_unrevoked: 0 }));
    };
    let c = bao.config();
    let (key, jobs) = tokio::try_join!(forgust_db::data_keys::status(&state.db), forgust_db::ci_job_leases::counts(&state.db))?;
    let key = key.filter(|_| !c.transit_key.is_empty());

    let asked = Instant::now();
    let error = bao.check().await.err().map(|e| e.to_string());
    let millis = asked.elapsed().as_millis() as u64;
    // one that does not answer is not asked three times more
    let (root, id_tokens, commits) = if error.is_some() {
        (None, None, None)
    } else {
        let root = async {
            match &key {
                Some(k) => bao.unwrap(&k.wrapped).await.err().map(|e| e.to_string()),
                None => None,
            }
        };
        tokio::join!(root, signing_error(bao, &c.ci_signing_key, "ecdsa-p256"), signing_error(bao, &c.commit_signing_key, "ed25519"))
    };

    use OpenBaoPurposeKind::*;
    let purpose = |kind, uses: &str, error| {
        let uses = uses.trim_matches('/');
        OpenBaoPurpose { kind, on: !uses.is_empty(), uses: (!uses.is_empty()).then(|| uses.into()), error }
    };
    let mut root = purpose(RootKey, &c.transit_key, root);
    // named, but the key is still the local one
    root.on = key.is_some();
    let mut jobs_read = purpose(JobSecrets, &c.ci_role, None);
    // without a default role, each secret of a workflow names its own
    jobs_read.on = !c.ci_auth_mount.is_empty();
    Ok(Json(OpenBaoStatus {
        connection: Some(OpenBaoConnection {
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
        root_key: key.map(|k| OpenBaoRootKey { version: k.version, since: k.since, loading: k.loading, resealing: k.resealing }),
        jobs_holding: jobs.held,
        jobs_unrevoked: jobs.unrevoked,
    }))
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_address_shows_no_password() {
        assert_eq!(super::shown_address("https://me:secret@bao.example.com:8200/?a=b"), "https://bao.example.com:8200");
    }
}
