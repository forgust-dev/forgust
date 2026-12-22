//! Temporary credentials the secret storage made for a job (a database account, a cloud
//! key): they live as long as the job's session there, which is renewed while
//! the job runs and revoked once it ended (ADR-0033).

use graphile_worker::{IntoTaskHandlerResult, TaskHandler, WorkerContext};
use serde::{Deserialize, Serialize};

use crate::jobs::JobRequest;
use crate::secret_storage::{JobSession, SecretStorage};
use crate::state::AppState;

/// Keep a job's session: from now on it ends with the job.
pub async fn keep(state: &AppState, build_id: i64, session: JobSession) -> anyhow::Result<()> {
    let sealed = state.secrets.encrypt(session.token().as_bytes())?;
    let (renew, lasts) = (session.renew_in.as_secs_f64(), session.lasts.as_secs_f64());
    forgust_db::ci_job_leases::add(&state.db, build_id, &sealed, &session.leases, renew, lasts).await?;
    session.handed_over();
    Ok(())
}

/// Renew what running jobs were lent, revoke what ended ones were.
pub async fn sweep(state: &AppState) -> anyhow::Result<()> {
    use futures::StreamExt;
    let due = forgust_db::ci_job_leases::due(&state.db, 500).await?;
    let store = state.secret_storage.as_deref();
    futures::stream::iter(due)
        .for_each_concurrent(8, |lease| async move {
            let (job, held) = (lease.build_id, lease.held);
            if let Err(e) = tend(state, store, lease).await {
                let what = if held { "not renewed" } else { "not revoked" };
                tracing::warn!(job, error = format!("{e:#}"), "a job's temporary credentials {what}: trying again");
            }
        })
        .await;
    Ok(())
}

async fn tend(state: &AppState, store: Option<&SecretStorage>, lease: forgust_db::ci_job_leases::JobLease) -> anyhow::Result<()> {
    if lease.over {
        return Ok(forgust_db::ci_job_leases::delete(&state.db, lease.id).await?);
    }
    let Some(store) = store else { anyhow::bail!("this server has no [secret_storage]") };
    let token = state.secrets.decrypt_str(&lease.token_enc)?;
    if lease.held {
        let r = store.renew_job(&token, lease.leases).await?;
        forgust_db::ci_job_leases::renewed(&state.db, lease.id, &r.leases, r.renew_in.as_secs_f64(), r.lasts.as_secs_f64()).await?;
    } else {
        store.revoke_job(&token).await?;
        forgust_db::ci_job_leases::delete(&state.db, lease.id).await?;
    }
    Ok(())
}

/// Every minute, and as soon as a job that was lent something ends.
#[derive(Debug, Serialize)]
pub struct JobLeases;
crate::jobs::payload_free!(JobLeases);

impl JobLeases {
    pub fn request() -> JobRequest {
        JobRequest { task: Self::IDENTIFIER, payload: serde_json::json!({}), job_key: Some(Self::IDENTIFIER.into()), ..Default::default() }
    }
}

impl TaskHandler for JobLeases {
    const IDENTIFIER: &'static str = "job_leases";

    async fn run(self, ctx: WorkerContext) -> impl IntoTaskHandlerResult {
        let state = ctx.get_ext::<AppState>().ok_or("no app state")?;
        sweep(state).await.map_err(|e| format!("{e:#}"))
    }
}
