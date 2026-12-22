//! Tokens and passwords kept in settings (mirrors, webhooks, Renovate, AI
//! review), which can be references to the secret storage (`secretref:mount/path#field`)
//! instead of the secret: read each time they are used (ADR-0033).

use std::time::Duration;

use forgust_db::projects::Project;

use crate::error::{ApiError, ApiResult};
use crate::secret_storage::{REFERENCE, SecretRef};
use crate::state::AppState;

/// Whose setting it is: who the secret storage is asked as.
#[derive(Clone, Copy)]
pub enum Owner<'a> {
    /// The admin area's: as Forgust, under `secret_storage.admin_path` only. An
    /// administrator chooses where these are sent, so could otherwise read
    /// whatever Forgust can, its database's password included.
    Instance,
    /// As the project, whose role in the secret storage decides.
    Project(&'a Project),
    /// They have no identity in the secret storage.
    Group,
}

/// Whether `path` is under the folder `under`.
fn is_under(path: &str, under: &str) -> bool {
    let under = under.trim_matches('/');
    !under.is_empty() && path.strip_prefix(under).is_some_and(|rest| rest.starts_with('/'))
}

async fn read(state: &AppState, owner: Owner<'_>, reference: &str) -> anyhow::Result<String> {
    let r = SecretRef::parse(reference).map_err(|e| anyhow::anyhow!("`{reference}`: {e}"))?;
    let Some(store) = state.secret_storage.as_deref() else {
        anyhow::bail!("this instance has no secret storage (`[secret_storage]` in its configuration)");
    };
    let cfg = store.config();
    let reading = async {
        anyhow::Ok(match owner {
            Owner::Instance if cfg.admin_path.trim_matches('/').is_empty() => {
                anyhow::bail!("the admin area can't use secrets of the secret storage here (`secret_storage.admin_path` is empty)")
            }
            Owner::Instance if !is_under(&r.path, &cfg.admin_path) => {
                anyhow::bail!("`{}` is not under `{}` (`secret_storage.admin_path`)", r.path, cfg.admin_path.trim_matches('/'))
            }
            Owner::Instance => store.read(&r).await?,
            Owner::Project(_) if cfg.project_role.is_empty() => {
                anyhow::bail!("projects can't use secrets of the secret storage here (`secret_storage.project_role` is empty)")
            }
            Owner::Project(p) => {
                let jwt = crate::ci::oidc::project_token(state, p, &cfg.ci_audience).await?;
                store.read_as_project(&jwt, &r).await?
            }
            Owner::Group => anyhow::bail!("a group's settings can't use secrets of the secret storage, only a project's"),
        })
    };
    let limit = Duration::from_secs(cfg.timeout_secs.max(1) * 2);
    let value = tokio::time::timeout(limit, reading).await.map_err(|_| anyhow::anyhow!("the secret storage gave no answer in time"))??;
    anyhow::ensure!(!value.trim().is_empty(), "`{r}` is empty in the secret storage");
    Ok(value)
}

/// The secret: `value`, or what it refers to.
pub async fn resolve(state: &AppState, owner: Owner<'_>, value: String) -> anyhow::Result<String> {
    match value.strip_prefix(REFERENCE) {
        Some(r) => read(state, owner, r).await.map_err(|e| anyhow::anyhow!("reading a secret from the secret storage: {e:#}")),
        None => Ok(value),
    }
}

/// The secret a setting holds, sealed.
pub async fn open(state: &AppState, owner: Owner<'_>, sealed: &str) -> anyhow::Result<String> {
    resolve(state, owner, state.secrets.decrypt_str(sealed)?).await
}

/// The same, told in the log of the job that needed it.
pub fn problem(e: anyhow::Error) -> anyhow::Error {
    crate::ci::workflows::JobProblem(format!("{e:#}")).into()
}

/// Seal a setting's secret; a reference is read once first, so a wrong one is
/// refused where it is entered.
pub async fn seal(state: &AppState, owner: Owner<'_>, value: &str) -> ApiResult<String> {
    let value = if value.trim_start().starts_with(REFERENCE) { value.trim() } else { value };
    check(state, owner, value).await?;
    state.secrets.encrypt(value.as_bytes()).map_err(ApiError::Internal)
}

pub async fn check(state: &AppState, owner: Owner<'_>, value: &str) -> ApiResult<()> {
    if let Some(r) = value.strip_prefix(REFERENCE) {
        read(state, owner, r).await.map_err(|e| ApiError::bad(format!("{e:#}")))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_admin_path_is_a_folder() {
        assert!(super::is_under("secret/forgust/admin/renovate", "secret/forgust/admin/"));
        for path in ["secret/forgust/admin", "secret/forgust/administrators/x", "secret/forgust/db"] {
            assert!(!super::is_under(path, "secret/forgust/admin"), "{path}");
        }
        assert!(!super::is_under("secret/forgust/db", ""));
    }
}
