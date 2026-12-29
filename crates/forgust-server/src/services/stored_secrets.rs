//! Tokens and passwords kept in settings (mirrors, webhooks, Renovate, AI
//! review), which can be references to the secret storage (`secretref:mount/path#field`)
//! instead of the secret: read each time they are used (ADR-0033).

use anyhow::Context;

use crate::ci::workflows::JobProblem;
use crate::error::{ApiError, ApiResult};
use crate::secret_storage::{REFERENCE, SecretRef};
use crate::state::AppState;

/// Whose setting it is: who the secret storage is asked as.
#[derive(Clone, Copy)]
pub enum Owner {
    /// The admin area's: as Forgust, under `secret_storage.admin_path` only. An
    /// administrator chooses where these are sent, so could otherwise read
    /// whatever Forgust can, its database's password included.
    Instance,
    /// As the project, whose role in the secret storage decides.
    Project(i64),
    /// They have no identity in the secret storage.
    Group,
}

/// Whether `path` is under the folder `under`.
pub(crate) fn is_under(path: &str, under: &str) -> bool {
    path.strip_prefix(under).is_some_and(|rest| rest.starts_with('/'))
}

async fn read(state: &AppState, owner: Owner, reference: &str) -> anyhow::Result<String> {
    let r = SecretRef::parse(reference).map_err(|e| anyhow::anyhow!("`{reference}`: {e}"))?;
    let Some(store) = state.secret_storage.as_deref() else {
        anyhow::bail!(crate::ci::secrets::Problem::NoSecretStorage);
    };
    let cfg = store.config();
    let reading = async {
        anyhow::Ok(match owner {
            Owner::Instance => {
                let folder = cfg
                    .admin_folder()
                    .context("the admin area can't use secrets of the secret storage here (`secret_storage.admin_path` is empty)")?;
                anyhow::ensure!(is_under(&r.path, folder), "`{}` is not under `{folder}` (`secret_storage.admin_path`)", r.path);
                store.read(&r).await?
            }
            Owner::Project(id) => {
                let role = cfg
                    .project_role()
                    .context("projects can't use secrets of the secret storage here (`secret_storage.project_role` is empty)")?;
                let project = forgust_db::projects::find(&state.db, id).await?.context("the project is gone")?;
                let jwt = crate::ci::oidc::project_token(state, &project, &cfg.ci_audience).await?;
                store.read_as_project(role, &jwt, &r).await?
            }
            Owner::Group => anyhow::bail!("a group's settings can't use secrets of the secret storage, only a project's"),
        })
    };
    let value: String = store.in_time(reading).await?;
    anyhow::ensure!(!value.trim().is_empty(), "`{r}` is empty in the secret storage");
    Ok(value)
}

/// The secret: `value`, or what it refers to.
pub async fn resolve(state: &AppState, owner: Owner, value: String) -> anyhow::Result<String> {
    match value.strip_prefix(REFERENCE) {
        // a job that needs it says so in its log
        Some(r) => read(state, owner, r).await.map_err(|e| JobProblem(format!("reading a secret from the secret storage: {e:#}")).into()),
        None => Ok(value),
    }
}

/// The secret a setting holds, sealed.
pub async fn open(state: &AppState, owner: Owner, sealed: &str) -> anyhow::Result<String> {
    resolve(state, owner, state.secrets.decrypt_str(sealed)?).await
}

/// Seal a setting's secret; a reference is read once first, so a wrong one is
/// refused where it is entered.
pub async fn seal(state: &AppState, owner: Owner, value: &str) -> ApiResult<String> {
    seal_if(state, owner, value, |_| Ok(())).await
}

/// [`seal`], if the secret itself (what a reference leads to) is `valid`.
pub async fn seal_if(state: &AppState, owner: Owner, value: &str, valid: impl FnOnce(&str) -> ApiResult<()>) -> ApiResult<String> {
    let value = if value.trim_start().starts_with(REFERENCE) { value.trim() } else { value };
    valid(&check(state, owner, value).await?)?;
    state.secrets.encrypt(value.as_bytes()).map_err(ApiError::Internal)
}

/// The secret `value` is or refers to; a reference that can't be read is refused.
pub async fn check(state: &AppState, owner: Owner, value: &str) -> ApiResult<String> {
    match value.strip_prefix(REFERENCE) {
        Some(r) => read(state, owner, r).await.map_err(|e| ApiError::bad(format!("{e:#}"))),
        None => Ok(value.to_string()),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_admin_path_is_a_folder() {
        assert!(super::is_under("secret/forgust/admin/renovate", "secret/forgust/admin"));
        for path in ["secret/forgust/admin", "secret/forgust/administrators/x", "secret/forgust/db"] {
            assert!(!super::is_under(path, "secret/forgust/admin"), "{path}");
        }
    }
}
