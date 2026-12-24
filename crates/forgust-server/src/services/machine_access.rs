//! What machines reach projects with (deploy tokens, deploy keys, access tokens):
//! an email before one expires, while there is time to rotate it.

use crate::state::AppState;

/// How long before it expires the people who answer for it are told.
const WARN_DAYS: i32 = 7;

/// Marked as told and the emails queued in one transaction: what fails is told by the next run.
pub async fn warn_expiring(state: &AppState) -> anyhow::Result<()> {
    if !state.cfg.email.enabled() {
        return Ok(());
    }
    let mut tx = state.db.begin().await?;
    for x in forgust_db::tokens::take_expiring(&mut *tx, WARN_DAYS).await? {
        let path = match (x.project_id, x.namespace_id) {
            (Some(id), _) => forgust_db::projects::find(&mut *tx, id).await?.map(|p| p.full_path),
            (_, Some(id)) => forgust_db::namespaces::find(&mut *tx, id).await?.map(|n| n.full_path),
            _ => None,
        };
        let Some(path) = path else { continue };
        let on = x.expires_at.format("%Y-%m-%d %H:%M UTC");
        let subject = format!("{path}: the access \u{201c}{}\u{201d} expires soon", x.name);
        let body = format!(
            "The machine access \u{201c}{}\u{201d} of {path} expires on {on}. Whatever still uses it then stops working.\n\n\
             Renew it, or let it expire if nothing needs it any more:\n\n{}\n",
            x.name,
            state.cfg.web_url(&format!("{path}/-/settings/machine_access")),
        );
        for email in forgust_db::tokens::answerable(&mut *tx, &x).await? {
            super::notify::send_in(state, &mut tx, &email, &subject, &body).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}
