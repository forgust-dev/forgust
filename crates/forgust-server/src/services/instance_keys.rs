//! Private keys of the instance's own, kept sealed in the database.

use crate::state::AppState;

/// The key `name`: made (by `make`) on first use.
pub async fn load(state: &AppState, name: &str, make: impl FnOnce() -> anyhow::Result<Vec<u8>>) -> anyhow::Result<Vec<u8>> {
    let enc = match forgust_db::ci::instance_key(&state.db, name).await? {
        Some(enc) => enc,
        None => {
            let enc = state.secrets.encrypt(&make()?)?;
            // two processes at once: whoever wrote first wins
            forgust_db::ci::put_instance_key(&state.db, name, &enc).await?
        }
    };
    state.secrets.decrypt(&enc)
}
