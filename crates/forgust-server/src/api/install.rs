//! The Install card of a public project's Overview.

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;

use super::project_for;
use crate::auth::authz::{ProjectAction, project_role};
use crate::auth::{SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::events::Event;
use crate::services::{self, install::InstallCard};
use crate::state::AppState;

/// How to install the project's packages: the commands read from its default branch (Cargo,
/// npm, PyPI), each while its registry says the package is this project's (its repository or
/// homepage is this project's address, the one it was imported from, or the one its pull
/// mirror follows). Public projects only, while Admin > Settings has the card on; empty
/// otherwise, and while the commands are being read or their registries asked (an `install`
/// event follows). A Maintainer also gets the commands they hid.
#[utoipa::path(get, path = "/api/v1/projects/{id}/install", responses((status = 200, body = InstallCard)), tag = "projects")]
pub async fn show(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<InstallCard>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let role = project_role(&state, &v, &p).await?;
    let maintainer = v.direct_user().is_some() && role.level >= forgust_db::access::MAINTAINER && !p.archived();
    Ok(Json(services::install::card(&state, &p, maintainer).await?))
}

/// A command of the Install card to hide from visitors, or to show again.
#[derive(Deserialize, ToSchema)]
pub struct HideInstallLine {
    /// `cargo`, `npm` or `pypi`.
    pub ecosystem: String,
    /// The package's name.
    pub name: String,
    pub hidden: bool,
}

/// Hide one of the Install card's commands from visitors, or show it again (Maintainers). A
/// hidden command stays listed for Maintainers, and hidden if it leaves the card and comes back.
#[utoipa::path(put, path = "/api/v1/projects/{id}/install/hidden", request_body = HideInstallLine, responses((status = 200, body = InstallCard)), tag = "projects")]
pub async fn hide(
    State(state): State<AppState>,
    SignedIn(user, principal): SignedIn,
    Path(id): Path<String>,
    Json(body): Json<HideInstallLine>,
) -> ApiResult<Json<InstallCard>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    let lines = forgust_db::install::lines(&state.db, p.id).await?;
    if !lines.iter().any(|l| l.ecosystem == body.ecosystem && l.name == body.name) {
        return Err(ApiError::bad(format!("{} is not a command of the project's Install card", body.name)));
    }
    if forgust_db::install::set_hidden(&state.db, p.id, &body.ecosystem, &body.name, user.id, body.hidden).await? {
        services::audit(
            &state,
            &principal,
            if body.hidden { "install_line_hidden" } else { "install_line_shown" },
            Some(("project", p.id)),
            json!({ "ecosystem": body.ecosystem, "name": body.name }),
            None,
        )
        .await;
        state.events.publish(Event::Install { project_id: p.id });
    }
    Ok(Json(services::install::card(&state, &p, true).await?))
}
