//! Tokens and passwords kept in settings (mirrors, webhooks, Renovate, AI
//! review), which can be references to the secret storage (`secretref:mount/path#field`)
//! instead of the secret: read each time they are used (ADR-0033).

use anyhow::Context;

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
fn is_under(path: &str, under: &str) -> bool {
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
        Some(r) => read(state, owner, r).await.map_err(|e| anyhow::anyhow!("reading a secret from the secret storage: {e:#}")),
        None => Ok(value),
    }
}

/// The secret a setting holds, sealed.
pub async fn open(state: &AppState, owner: Owner, sealed: &str) -> anyhow::Result<String> {
    resolve(state, owner, state.secrets.decrypt_str(sealed)?).await
}

/// The same, told in the log of the job that needed it.
pub fn problem(e: anyhow::Error) -> anyhow::Error {
    crate::ci::workflows::JobProblem(format!("{e:#}")).into()
}

/// Seal a setting's secret; a reference is read once first, so a wrong one is
/// refused where it is entered.
pub async fn seal(state: &AppState, owner: Owner, value: &str) -> ApiResult<String> {
    let value = if value.trim_start().starts_with(REFERENCE) { value.trim() } else { value };
    check(state, owner, value).await?;
    state.secrets.encrypt(value.as_bytes()).map_err(ApiError::Internal)
}

pub async fn check(state: &AppState, owner: Owner, value: &str) -> ApiResult<()> {
    if let Some(r) = value.strip_prefix(REFERENCE) {
        read(state, owner, r).await.map_err(|e| ApiError::bad(format!("{e:#}")))?;
    }
    Ok(())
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
