//! The Install card of a public project's Overview.

use axum::Json;
use axum::extract::{Path, State};
use serde::Deserialize;
use serde_json::json;
use utoipa::ToSchema;

use super::project_for;
use crate::auth::authz::{ProjectAction, allows, project_role};
use crate::auth::{SignedIn, Viewer};
use crate::error::{ApiError, ApiResult};
use crate::events::Event;
use crate::services::{self, install::InstallCard};
use crate::state::AppState;

/// How to install the project's packages: the commands read from its default branch (Cargo,
/// npm, PyPI), each while its registry says the package is this project's (`verified`: its
/// repository or homepage is this project's address, the one it was imported from, or the one
/// its pull mirror follows), and those a Maintainer added or chose to show, unverified while
/// their registry says nothing against them (not asked, no answer yet, no address or another
/// one). Public projects only, while Admin > Settings has the card on; empty otherwise, and
/// while the commands are being read (an `install` event follows). A Maintainer also gets the
/// commands hidden from visitors (by them, or unverified and not shown), and those never shown
/// with why.
#[utoipa::path(get, path = "/api/v1/projects/{id}/install", responses((status = 200, body = InstallCard)), tag = "projects")]
pub async fn show(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<InstallCard>> {
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let role = project_role(&state, &v, &p).await?;
    Ok(Json(services::install::card(&state, &p, allows(&v, &role, ProjectAction::Admin, &p)).await?))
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

/// Hide one of the Install card's commands from visitors, or show it (Maintainers): shown, a
/// command its registry does not verify shows "not verified" on their word (not one its
/// registry has no such package, withdrew or deprecated). The choice is kept if the command
/// leaves the card and comes back.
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
    if forgust_db::install::set_shown(&state.db, p.id, &body.ecosystem, &body.name, user.id, !body.hidden).await? {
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

/// A package to add to the Install card by hand, or to take back.
#[derive(Deserialize, ToSchema)]
pub struct AddInstallPackage {
    /// `cargo`, `npm` or `pypi`.
    pub ecosystem: String,
    /// The package's name on its registry.
    pub name: String,
    /// `command` (a command to run, installed for the user) or `library` (added to a project).
    pub usage: String,
    /// True adds it, false takes it back.
    pub added: bool,
}

/// Add a package to the Install card by hand, one its README does not name, or take it back
/// (Maintainers, while the card is on; 10 at most). Its command shows, verified once its
/// registry says the package is this project's, else unverified on their word; never while the
/// registry has no such package, withdrew or deprecated it.
#[utoipa::path(put, path = "/api/v1/projects/{id}/install/added", request_body = AddInstallPackage, responses((status = 200, body = InstallCard)), tag = "projects")]
pub async fn add(
    State(state): State<AppState>,
    SignedIn(user, principal): SignedIn,
    Path(id): Path<String>,
    Json(body): Json<AddInstallPackage>,
) -> ApiResult<Json<InstallCard>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    if !services::install::on(&state, &p).await? {
        return Err(ApiError::bad("the Install card is only on a public project's Overview, while Admin > Settings has it on"));
    }
    let name = body.name.trim();
    if !services::install::addable(&body.ecosystem, name, &body.usage) {
        return Err(ApiError::bad(format!("`{name}` is not a {} package name", body.ecosystem)));
    }
    let mut tx = state.db.begin().await?;
    let changed = if body.added {
        if forgust_db::install::added_count(&mut *tx, p.id).await? >= services::install::MAX_ADDED {
            return Err(ApiError::bad(format!("a card takes {} packages added by hand at most", services::install::MAX_ADDED)));
        }
        let added = forgust_db::install::NewAdded { ecosystem: &body.ecosystem, name, usage: &body.usage, added_by: user.id };
        forgust_db::install::add(&mut tx, p.id, &added).await?
    } else {
        forgust_db::install::remove_added(&mut tx, p.id, &body.ecosystem, name, &body.usage).await?
    };
    tx.commit().await?;
    if changed {
        services::audit(
            &state,
            &principal,
            if body.added { "install_package_added" } else { "install_package_removed" },
            Some(("project", p.id)),
            json!({ "ecosystem": body.ecosystem, "name": name, "usage": body.usage }),
            None,
        )
        .await;
        state.events.publish(Event::Install { project_id: p.id });
        services::install::ask_now(&state, &p).await?;
    }
    Ok(Json(services::install::card(&state, &p, true).await?))
}
