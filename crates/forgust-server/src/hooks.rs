//! Push-time enforcement (architecture: Push path).
//!
//! git runs `forgust hook pre-receive|post-receive` (installed as `core.hooksPath`
//! for each receive-pack). The hook reads ref updates from stdin, works out which
//! updates are force pushes in its own environment (new objects are still in the
//! quarantine directory), and asks the internal API over a Unix socket.

use std::io::BufRead;
use std::path::{Path, PathBuf};

use axum::extract::State;
use axum::http::HeaderMap;
use axum::routing::post;
use axum::{Json, Router};
use bytes::Bytes;
use forgust_db::access::DEVELOPER;
use http_body_util::{BodyExt, Full};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::auth::Principal;
use crate::crypto;
use crate::error::{ApiError, ApiResult};
use crate::jobs::{PostReceive, RefUpdate};
use crate::state::AppState;
use forgust_storage::is_zero_oid;

pub const ENV_SOCKET: &str = "FORGUST_HOOK_SOCKET";
pub const ENV_SECRET: &str = "FORGUST_HOOK_SECRET";
pub const ENV_PROJECT: &str = "FORGUST_PROJECT_ID";
pub const ENV_PRINCIPAL: &str = "FORGUST_PRINCIPAL";
pub const ENV_PROTOCOL: &str = "FORGUST_PROTOCOL";
/// A push to the project's old path (after a rename or a transfer): its clone URL now.
pub const ENV_MOVED_TO: &str = "FORGUST_MOVED_TO";

/// What a git client is told when it used a project's old path: the command that points its
/// remote at the new one (`url`, in the form of the protocol it used). Lines for stderr.
pub fn moved_notice(url: &str) -> Vec<String> {
    ["", "This project moved. Update your remote:", "", &format!("  git remote set-url origin {url}"), ""]
        .iter()
        .map(|l| format!("Forgust: {l}").trim_end().to_string())
        .collect()
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HookUpdate {
    pub old: String,
    pub new: String,
    pub name: String,
    /// Non-fast-forward (computed by the hook in the quarantine environment).
    pub force: bool,
}

impl HookUpdate {
    /// The ref did not exist before (its old id is null).
    pub fn is_create(&self) -> bool {
        is_zero_oid(&self.old)
    }

    /// The ref is gone (its new id is null).
    pub fn is_delete(&self) -> bool {
        is_zero_oid(&self.new)
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HookRequest {
    pub project_id: i64,
    pub principal: String,
    pub protocol: String,
    pub updates: Vec<HookUpdate>,
    /// The push's quarantine directory (pre-receive): its objects are not in
    /// the repository yet.
    #[serde(default)]
    pub quarantine: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HookResponse {
    pub allowed: bool,
    pub message: String,
}

/// Write the hook scripts that git calls (`core.hooksPath`).
pub fn install_hooks(dir: &Path, exe: Option<&Path>) -> anyhow::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(dir)?;
    let exe = match exe {
        Some(e) => e.to_path_buf(),
        None => std::env::current_exe()?,
    };
    for name in ["pre-receive", "post-receive"] {
        let path = dir.join(name);
        let script = format!("#!/bin/sh\nexec '{}' hook {name}\n", exe.display().to_string().replace('\'', "'\\''"));
        std::fs::write(&path, script)?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))?;
    }
    Ok(())
}

/// Environment for a receive-pack that should run our hooks.
pub fn hook_env(state: &AppState, project_id: i64, principal: &Principal, protocol: &str) -> Vec<(String, String)> {
    vec![
        (ENV_SOCKET.into(), state.hooks.socket.display().to_string()),
        (ENV_SECRET.into(), state.hooks.secret.clone()),
        (ENV_PROJECT.into(), project_id.to_string()),
        (ENV_PRINCIPAL.into(), principal.encode()),
        (ENV_PROTOCOL.into(), protocol.into()),
    ]
}

// ------------------------------------------------------------------ hook side (CLI)

/// Entry point of `forgust hook <name>`. Returns the process exit code.
pub async fn run_hook(name: &str) -> i32 {
    match run_hook_inner(name).await {
        Ok(code) => code,
        Err(e) => {
            eprintln!("Forgust: hook {name} failed: {e:#}");
            // fail closed for pre-receive, open for post-receive (the push landed)
            if name == "pre-receive" { 1 } else { 0 }
        }
    }
}

async fn run_hook_inner(name: &str) -> anyhow::Result<i32> {
    let socket = PathBuf::from(std::env::var(ENV_SOCKET)?);
    let secret = std::env::var(ENV_SECRET)?;
    let project_id: i64 = std::env::var(ENV_PROJECT)?.parse()?;
    let principal = std::env::var(ENV_PRINCIPAL)?;
    let protocol = std::env::var(ENV_PROTOCOL).unwrap_or_default();

    let mut updates = Vec::new();
    for line in std::io::stdin().lock().lines() {
        let line = line?;
        let mut parts = line.split_whitespace();
        let (Some(old), Some(new), Some(refname)) = (parts.next(), parts.next(), parts.next()) else { continue };
        let force = name == "pre-receive" && !is_zero_oid(old) && !is_zero_oid(new) && !is_ancestor(old, new)?;
        updates.push(HookUpdate { old: old.into(), new: new.into(), name: refname.into(), force });
    }
    let quarantine = std::env::var("GIT_QUARANTINE_PATH").ok().filter(|q| !q.is_empty());
    let body = serde_json::to_vec(&HookRequest { project_id, principal, protocol, updates, quarantine })?;
    let resp: HookResponse = call_socket(&socket, &format!("/internal/{name}"), &secret, body).await?;
    // once per push, refused or not (git shows a hook's stderr as `remote:` lines)
    if name == "pre-receive"
        && let Ok(url) = std::env::var(ENV_MOVED_TO)
    {
        for l in moved_notice(&url) {
            eprintln!("{l}");
        }
    }
    if !resp.message.is_empty() {
        for l in resp.message.lines() {
            eprintln!("{}", format!("Forgust: {l}").trim_end());
        }
    }
    Ok(if resp.allowed { 0 } else { 1 })
}

/// Runs in the hook's environment, so quarantined objects are visible.
fn is_ancestor(old: &str, new: &str) -> anyhow::Result<bool> {
    let status = std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", old, new])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()?;
    match status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => anyhow::bail!("git merge-base failed"),
    }
}

async fn call_socket<T: for<'de> Deserialize<'de>>(socket: &Path, path: &str, secret: &str, body: Vec<u8>) -> anyhow::Result<T> {
    let stream = tokio::net::UnixStream::connect(socket).await?;
    let (mut sender, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(stream)).await?;
    tokio::spawn(conn);
    let req = hyper::Request::post(path)
        .header("host", "localhost")
        .header("content-type", "application/json")
        .header("x-forgust-hook-secret", secret)
        .body(Full::new(Bytes::from(body)))?;
    let resp = sender.send_request(req).await?;
    let status = resp.status();
    let bytes = resp.into_body().collect().await?.to_bytes();
    anyhow::ensure!(status.is_success(), "internal API returned {status}: {}", String::from_utf8_lossy(&bytes));
    Ok(serde_json::from_slice(&bytes)?)
}

// ------------------------------------------------------------------ server side

pub fn internal_router(state: AppState) -> Router {
    Router::new().route("/internal/pre-receive", post(pre_receive)).route("/internal/post-receive", post(post_receive)).with_state(state)
}

fn check_secret(state: &AppState, headers: &HeaderMap) -> ApiResult<()> {
    let sent = headers.get("x-forgust-hook-secret").and_then(|v| v.to_str().ok()).unwrap_or("");
    if !crypto::eq_ct(sent, &state.hooks.secret) {
        return Err(ApiError::Unauthorized);
    }
    Ok(())
}

/// Rebuild the principal from its `kind:id` encoding.
pub async fn decode_principal(state: &AppState, encoded: &str) -> ApiResult<Principal> {
    let (kind, id) = encoded.split_once(':').ok_or_else(|| ApiError::bad("bad principal"))?;
    let (id, by_token) = match id.strip_suffix(":token") {
        Some(id) => (id, true),
        None => (id, false),
    };
    let id: i64 = id.parse().map_err(|_| ApiError::bad("bad principal"))?;
    Ok(match kind {
        "user" | "bot" => {
            let user = forgust_db::users::find(&state.db, id).await?.ok_or(ApiError::Unauthorized)?;
            if !user.is_active() {
                return Err(ApiError::forbidden("this account is blocked"));
            }
            // a token's push: what it may do already passed its scopes; what
            // stays is that it carries no administrator's powers
            Principal::User { user, scopes: by_token.then(|| vec!["api".to_string()]) }
        }
        "deploy_key" => Principal::DeployKey { key_id: id },
        "deploy_token" => {
            // only the id matters for push rules: deploy tokens never push to protected branches
            Principal::DeployToken {
                token: forgust_db::tokens::DeployToken {
                    id,
                    name: String::new(),
                    username: String::new(),
                    project_id: None,
                    namespace_id: None,
                    scopes: vec![],
                    expires_at: None,
                    expired: false,
                    revoked: false,
                    created_at: chrono::Utc::now(),
                    last_used_at: None,
                    token_prefix: None,
                    previous_expires_at: None,
                    secret_used_at: None,
                },
            }
        }
        _ => return Err(ApiError::forbidden("this principal cannot push")),
    })
}

/// Refs users may not write directly.
const INTERNAL_REF_PREFIXES: &[&str] = &[
    "refs/merge-requests/",
    "refs/keep-around/",
    "refs/forgust/",
    "refs/pipelines/",
    "refs/environments/",
    forgust_storage::REBASE_PREFIX,
];

/// The role a protection rule (a branch's, a tag's) weighs: a CI job acts for its user (it creates tags
/// through the releases API), an administrator is an Owner; 0 for what is no person.
pub async fn push_level(state: &AppState, principal: &Principal, project_id: i64) -> anyhow::Result<i16> {
    let (Principal::User { user, .. } | Principal::Job { user, .. }) = principal else { return Ok(0) };
    // an administrator's session or admin_mode token, or a job of theirs
    // in its own project; not their other tokens
    let admin = match principal {
        Principal::Job { project_id: own, .. } => user.is_admin && *own == project_id,
        _ => principal.is_admin(),
    };
    if admin {
        return Ok(forgust_db::access::OWNER);
    }
    Ok(forgust_db::authz::project_level(&state.db, user.id, project_id).await?.unwrap_or(0))
}

/// Decide one push against protected branch rules.
pub async fn check_push(
    state: &AppState,
    principal: &Principal,
    project_id: i64,
    updates: &[HookUpdate],
    quarantine: Option<&Path>,
) -> ApiResult<HookResponse> {
    let project = forgust_db::projects::find(&state.db, project_id).await?;
    if project.as_ref().is_some_and(|p| p.archived()) {
        return Ok(HookResponse { allowed: false, message: crate::auth::authz::ARCHIVED.into() });
    }
    // a pull mirror's branches and tags come from its source only
    if let Some(url) = forgust_db::project_mirrors::pulled_from(&state.db, project_id).await? {
        return Ok(HookResponse { allowed: false, message: crate::services::repo_mirrors::read_only(&url) });
    }
    // storage quota: new objects must fit (a push that only moves or deletes refs
    // brings none and always passes)
    if let Some(q) = quarantine {
        // a walk of the quarantine folder: off the async workers
        let dir = q.to_path_buf();
        let incoming = tokio::task::spawn_blocking(move || crate::services::quotas::dir_bytes(&dir)).await.unwrap_or(0);
        if incoming > 0
            && let Some(room) = crate::services::quotas::room(state, project_id).await?
            && incoming > room.left
        {
            return Ok(HookResponse { allowed: false, message: room.message() });
        }
    }
    let rules = forgust_db::protected_branches::list(&state.db, project_id).await?;
    let tag_rules = forgust_db::protected_branches::tags(&state.db, project_id).await?;
    let pushed: Vec<&str> = updates.iter().map(|u| u.name.as_str()).collect();
    let kept = crate::services::releases::KeptTags::among(state, project_id, &pushed).await?;
    let level = push_level(state, principal, project_id).await?;
    // the least role that may push all of them
    let mut needed = DEVELOPER;
    for u in updates {
        if INTERNAL_REF_PREFIXES.iter().any(|p| u.name.starts_with(p)) {
            return Ok(HookResponse { allowed: false, message: format!("{} is managed by Forgust and cannot be pushed to.", u.name) });
        }
        // only branches and tags: refs/replace/* would rewrite what Forgust reads
        // of protected branches, refs/notes and the rest have no rules at all
        if !u.name.starts_with("refs/heads/") && !u.name.starts_with("refs/tags/") {
            return Ok(HookResponse { allowed: false, message: format!("{}: only branches and tags can be pushed.", u.name) });
        }
        // a tag named like a branch (or the reverse) would shadow it wherever the bare name is used
        if u.is_create() && !u.is_delete() {
            let other = match u.name.strip_prefix("refs/heads/") {
                Some(b) => format!("refs/tags/{b}"),
                None => format!("refs/heads/{}", &u.name["refs/tags/".len()..]),
            };
            if state.storage.resolve(project_id, &other).await?.is_some() {
                return Ok(HookResponse {
                    allowed: false,
                    message: format!("{} cannot be created: {other} already uses that name.", u.name),
                });
            }
        }
        if let Some(tag) = u.name.strip_prefix("refs/tags/") {
            if let Some(message) = kept.refusal(&u.name, u.is_delete()) {
                return Ok(HookResponse { allowed: false, message });
            }
            if !tag_rules.iter().any(|r| r.matches(tag)) {
                continue;
            }
            if u.is_delete() {
                return Ok(HookResponse {
                    allowed: false,
                    message: format!("You cannot delete the protected tag {tag} by pushing; a Maintainer can delete it in Forgust."),
                });
            }
            if !u.is_create() {
                return Ok(HookResponse { allowed: false, message: format!("You cannot update the protected tag {tag}.") });
            }
            if matches!(principal, Principal::DeployKey { .. }) {
                if tag_rules.iter().any(|r| r.matches(tag) && r.allow_deploy_keys) {
                    continue;
                }
                let message =
                    format!("You are not allowed to create the protected tag {tag}: its rule does not let deploy keys create it.");
                return Ok(HookResponse { allowed: false, message });
            }
            if let Some(who) = forgust_db::protected_branches::tag_refusal(&tag_rules, tag, level) {
                let msg = match who {
                    None => format!("You are not allowed to create the protected tag {tag}: no one may."),
                    Some(role) => format!(
                        "You are not allowed to create the protected tag {tag}. It requires the {} role.",
                        forgust_db::access::name(role)
                    ),
                };
                return Ok(HookResponse { allowed: false, message: msg });
            }
            // asked for no role, it names the least one that may
            if let Some(Some(role)) = forgust_db::protected_branches::tag_refusal(&tag_rules, tag, 0) {
                needed = needed.max(role);
            }
            continue;
        }
        let Some(branch) = u.name.strip_prefix("refs/heads/") else { continue };
        let matching = forgust_db::protected_branches::matching(&rules, branch);
        if matching.is_empty() {
            // unprotected, the default branch still stays, as the API keeps it:
            // without it the project has no home page, clone default or MR target
            if u.is_delete() && project.as_ref().and_then(|p| p.default_branch.as_deref()) == Some(branch) {
                return Ok(HookResponse {
                    allowed: false,
                    message: format!("You cannot delete the default branch {branch}: make another branch the default first."),
                });
            }
            continue;
        }
        if u.is_delete() {
            return Ok(HookResponse { allowed: false, message: format!("You cannot delete the protected branch {branch}.") });
        }
        let least = forgust_db::protected_branches::least(matching.iter().map(|r| r.push_access_level));
        let may_push = match principal {
            Principal::User { user, .. } if !user.is_bot() || level > 0 => least.is_some_and(|l| level >= l),
            Principal::DeployKey { .. } => matching.iter().any(|r| r.allow_deploy_keys),
            _ => false,
        };
        if !may_push {
            let msg = match least {
                None => format!("You are not allowed to push code to protected branch {branch}: no one may push."),
                Some(role) => format!(
                    "You are not allowed to push code to protected branch {branch}. Pushing requires the {} role.",
                    forgust_db::access::name(role)
                ),
            };
            return Ok(HookResponse { allowed: false, message: msg });
        }
        if u.force && !matching.iter().any(|r| r.allow_force_push) {
            return Ok(HookResponse {
                allowed: false,
                message: format!("You are not allowed to force push code to the protected branch {branch}."),
            });
        }
        needed = needed.max(least.unwrap_or(DEVELOPER));
    }
    // then the project's push rules and LFS locks
    if let Some(message) = crate::services::push_rules::check(state, principal, project_id, quarantine, updates).await? {
        return Ok(HookResponse { allowed: false, message });
    }
    // below Developer, the check that let them push at all said it
    crate::auth::authz::past_rule(state, principal, project_id, "Push", |own| own < DEVELOPER || own >= needed).await;
    Ok(HookResponse { allowed: true, message: String::new() })
}

async fn pre_receive(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<HookRequest>) -> ApiResult<Json<HookResponse>> {
    check_secret(&state, &headers)?;
    let principal = decode_principal(&state, &req.principal).await?;
    let quarantine = req.quarantine.as_deref().map(Path::new);
    let resp = check_push(&state, &principal, req.project_id, &req.updates, quarantine).await?;
    if !resp.allowed {
        crate::services::audit(
            &state,
            &principal,
            "push_rejected",
            Some(("project", req.project_id)),
            json!({ "reason": resp.message, "refs": req.updates.iter().map(|u| &u.name).collect::<Vec<_>>() }),
            None,
        )
        .await;
        metrics::counter!("forgust_push_rejected_total").increment(1);
    }
    Ok(Json(resp))
}

async fn post_receive(State(state): State<AppState>, headers: HeaderMap, Json(req): Json<HookRequest>) -> ApiResult<Json<HookResponse>> {
    check_secret(&state, &headers)?;
    // what to say comes from the push alone: the job below runs after git is done
    let message = match merge_request_links(&state, req.project_id, &req.updates).await {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(project_id = req.project_id, error = %e, "push: no merge request links");
            String::new()
        }
    };
    let updates = req.updates.into_iter().map(|u| RefUpdate { old: u.old, new: u.new, name: u.name }).collect();
    let mut tx = state.db.begin().await?;
    // the push waits on this hook: don't make it wait on the disk flush too
    // (12 ms on a slow disk). A Postgres crash in the instant after loses this
    // job alone (its pipeline and webhooks); the refs are already in git and
    // the next push is handled as usual.
    sqlx::query("SET LOCAL synchronous_commit = off").execute(&mut *tx).await?;
    state.jobs.enqueue(&mut tx, PostReceive::pushed(req.project_id, updates, req.principal).request()).await?;
    tx.commit().await?;
    Ok(Json(HookResponse { allowed: true, message }))
}

/// After a push, for each branch it brought (not the default one, nor one it deleted): its open
/// merge request, or the page that opens one from it.
async fn merge_request_links(state: &AppState, project_id: i64, updates: &[HookUpdate]) -> anyhow::Result<String> {
    let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(String::new()) };
    let branches: Vec<String> = updates
        .iter()
        .filter(|u| !is_zero_oid(&u.new))
        .filter_map(|u| u.name.strip_prefix("refs/heads/"))
        .filter(|b| Some(*b) != p.default_branch.as_deref() && !format!("refs/heads/{b}").starts_with(forgust_storage::REBASE_PREFIX))
        .map(str::to_string)
        .collect();
    if branches.is_empty() {
        return Ok(String::new());
    }
    let open = forgust_db::merge_requests::open_per_source_branch(&state.db, project_id, &branches).await?;
    let mut out = String::from("\n");
    for b in &branches {
        match open.iter().find(|(branch, ..)| branch == b) {
            Some((_, iid, _)) => {
                out.push_str(&format!("View merge request !{iid} for {b}:\n  {}\n\n", state.cfg.mr_url(&p.full_path, *iid)))
            }
            None => {
                let new = format!("merge_requests/new?source={}", url::form_urlencoded::byte_serialize(b.as_bytes()).collect::<String>());
                out.push_str(&format!("To create a merge request for {b}, visit:\n  {}\n\n", state.cfg.project_page(&p.full_path, &new)));
            }
        }
    }
    Ok(out)
}
