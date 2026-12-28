//! The Smart View: a project's code as blocks (what is built, run or deployed apart: a
//! package, an image, a service, a database's schema, the CI, the docs), the links between
//! them and the people to ask. assay finds them (the forgust-assay crate) in a CI job Forgust
//! runs itself when the Smart View is on for the project (`services::smart_view`); what is
//! answered here is the latest map kept, with what only the server knows put in when it is
//! read: whose account a committer is, and who reviewed each block's changes.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use forgust_db::merge_requests::{self as mrdb, MergeRequest};
use forgust_db::people as pdb;
use forgust_db::projects::Project;
use futures::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::project_for;
use super::repo::readable;
use crate::auth::authz::{ProjectAction, project_role};
use crate::auth::{Admin, Principal, SignedIn, Viewer};
use crate::ci::security::SEVERITIES;
use crate::error::{ApiError, ApiResult};
use crate::services::smart_view as svc;
use crate::state::AppState;
use forgust_db::ci as cidb;
use forgust_db::security as sdb;
use forgust_db::smart_view as db;

/// The merged merge requests whose reviewers count, at most: the latest; their changes are read
/// a few at a time.
const MAX_REVIEWED: i64 = 300;
const DIFFS_AT_ONCE: usize = 8;
/// The reviewers shown per block.
const SHOWN_REVIEWERS: usize = 5;
/// Who a merge request is suggested to: at most two per block, and five in all.
const SUGGESTED_PER_BLOCK: usize = 2;
const MAX_SUGGESTED: usize = 5;
/// The blocks that read what a merge request removes, named with who to ask: a query each name.
const MAX_READERS: usize = 8;

/// The map of a commit: its blocks, the links between them, and who knows each.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct RepoMap {
    /// The commit mapped.
    pub commit: String,
    /// The branch it is the head of: the default one, or a merge request's source.
    #[serde(rename = "ref")]
    pub git_ref: String,
    pub blocks: Vec<MapBlock>,
    /// From the block that needs to the one needed.
    pub links: Vec<MapLink>,
    /// How many files are in no block (READMEs, a workspace's manifest…), and the first ones.
    pub unassigned: usize,
    pub unassigned_sample: Vec<String>,
    /// What could not be read: a manifest that does not parse, a block assay.toml names but
    /// that is not there…
    pub warnings: Vec<String>,
    /// Why assay.toml could not be read: nothing is mapped until it is fixed.
    pub config_error: Option<String>,
    /// The repository has an assay.toml at its top (corrections go there, else in a new one).
    pub config_file: bool,
    /// The days of history that tell who knows a block.
    pub days: u32,
    /// What the Smart View and the project's Overview show first: the default branch's map
    /// alone has them (a merge request's has none).
    #[serde(default)]
    pub parts: Option<MapParts>,
}

/// The main parts of a map, worked out by assay's rules (`forgust_assay::parts`): a handful of
/// parts in place of every block, the biggest first, each with the blocks folded into it (its
/// image, its services, its schema), what each needs, and what the code runs with and is
/// deployed with.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapParts {
    /// What the page says first: there is no code to show (`nothing`), the project has no code
    /// of its own but its tools (`tools`), it is a single part (`single`), or its biggest parts
    /// (`biggest`).
    pub says: PartsSay,
    /// The biggest first; the one named like the project is always among them.
    pub parts: Vec<MainPart>,
    /// How many smaller parts there are besides (under 1 % of the code, or past the ninth).
    pub smaller: usize,
    /// The biggest parts are followed by "Not counted: folders named for tests, examples, demos,
    /// docs or tools.": none of them is in such a folder.
    pub not_counted: bool,
    /// From the part that needs to the one needed, between parts shown.
    pub needs: Vec<PartNeed>,
    /// The databases, caches, queues, searches, file stores and mail catchers of the compose
    /// files.
    pub runs_with: Vec<RunsWith>,
    /// The kinds of deployment files: Helm, Kubernetes, Ansible, Terraform, Pulumi.
    pub deployed_with: Vec<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PartsSay {
    Nothing,
    Tools,
    Single,
    Biggest,
}

/// A main part: a block of code, with the blocks folded into it.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MainPart {
    /// The block that names it.
    pub id: String,
    /// Every block it stands for, its own first: what is broken in any of them is broken in it.
    pub blocks: Vec<String>,
    /// What it is written in, or the kind of deployment it is (a Terraform module).
    pub language: Option<String>,
}

/// One main part needs another: it declares it as a dependency (`uses`), a compose file starts
/// the other first (`depends_on`), or its environment holds the other's address (`connects`).
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct PartNeed {
    pub from: String,
    pub to: String,
    pub kind: MapLinkKind,
    /// The file that says so.
    pub via: String,
}

/// A product the code runs with, from its compose files.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct RunsWith {
    /// The service that runs it (the first, when several do).
    pub id: String,
    /// Every service that runs it.
    pub blocks: Vec<String>,
    /// The product ("PostgreSQL"), else its image's name, else its service's.
    pub name: String,
    /// What it is: Database, Cache, Queue, Search or Files; none for a mail catcher.
    pub what: Option<String>,
}

/// A part of the repository built, run or deployed apart.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapBlock {
    /// Stable while its name is: what assay.toml names it by.
    pub id: String,
    pub name: String,
    /// What it is for, in a line: its manifest's (a package's description, an image's
    /// `org.opencontainers.image.description` label), or assay.toml's.
    pub description: Option<String>,
    pub kind: MapKind,
    /// A guess from its manifest (its dependencies, a binary) or its image, which assay.toml
    /// corrects.
    pub role: Option<MapRole>,
    /// The folders or files whose files are its own.
    pub roots: Vec<MapPath>,
    /// The files (or a folder of them) that declare it.
    pub manifests: Vec<MapPath>,
    /// The block it is part of (a database's schema, in its crate).
    pub parent: Option<String>,
    /// The image a service runs.
    pub image: Option<String>,
    pub files: usize,
    /// Code first, then the most files.
    pub languages: Vec<MapLanguage>,
    /// Of code no manifest tells, the language it is told by, half of it or more: none when no
    /// language has that much, and for the other kinds.
    pub language: Option<String>,
    /// The CI jobs that build or test it: a workflow's is `ci/test`, its file's name then its key.
    pub jobs: Vec<String>,
    /// Its CODEOWNERS owners, then assay.toml's referents: `@user`, `@group` or an address.
    pub owners: Vec<String>,
    /// Who changed it lately, most commits first: people to ask, never a score.
    pub people: Vec<MapPerson>,
    /// Who reviewed its changes in the merge requests merged lately, most reviews first.
    pub reviewers: Vec<MapReviewer>,
    /// How many people made at least a fifth of its recent commits: 1, only one knows it; 0, none
    /// did, so six or more share it.
    pub bus_factor: Option<usize>,
    /// Declared by assay.toml rather than found.
    pub configured: bool,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MapKind {
    Rust,
    Node,
    Python,
    Go,
    Code,
    Docker,
    Service,
    Helm,
    Kubernetes,
    Ansible,
    Terraform,
    Pulumi,
    Migrations,
    Ci,
    Docs,
    Other,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MapRole {
    Web,
    Api,
    Cli,
    Library,
    Database,
    Cache,
    Queue,
    Search,
    Storage,
    Mail,
}

/// A path of the repository: `.` is its top.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapPath {
    pub path: String,
    /// A folder, not a file.
    pub dir: bool,
}

#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapLanguage {
    pub name: String,
    pub files: usize,
    /// `#rrggbb`, as the repository's language bar shows it; none for prose and data (JSON…).
    pub color: Option<String>,
}

#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapPerson {
    pub name: String,
    /// Their account, by their verified email.
    pub username: Option<String>,
    /// Their commits there, within the days of history read.
    pub commits: usize,
    /// The day of their latest one (`YYYY-MM-DD`).
    pub last: String,
}

/// Someone who reviewed a block's changes: approved, reviewed or commented a merge request that
/// changed it, not as its author.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapReviewer {
    pub username: String,
    pub name: String,
    /// The merge requests they reviewed there, within the days of history read.
    pub reviews: usize,
    /// The day of the latest (`YYYY-MM-DD`).
    pub last: String,
}

/// `from` needs `to`.
#[derive(Serialize, Deserialize, ToSchema, Clone)]
pub struct MapLink {
    pub from: String,
    pub to: String,
    pub kind: MapLinkKind,
    /// A guess (a service's environment names the other as a host, a chart or a manifest names
    /// an image by its name), not declared.
    pub inferred: bool,
    /// The file that says so.
    pub via: String,
}

#[derive(Serialize, Deserialize, ToSchema, Clone, Copy, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum MapLinkKind {
    Uses,
    Builds,
    Runs,
    DependsOn,
    Connects,
    Calls,
}

/// The Smart View of a project: its latest map, and what is going on with a newer one.
#[derive(Serialize, ToSchema)]
pub struct SmartView {
    /// On for the project, and on the instance: without it there is no map.
    pub enabled: bool,
    /// The instance lets its projects turn it on.
    pub available: bool,
    /// The latest map kept: the merge request's when one was asked and it has one, else the
    /// default branch's. None until a first job has run.
    pub map: Option<RepoMap>,
    /// A commit newer than the map's being mapped, or the last one that could not be.
    pub run: Option<MapRun>,
}

#[derive(Serialize, ToSchema)]
pub struct MapRun {
    pub commit: String,
    pub state: MapRunState,
    /// Why it could not be mapped.
    pub error: Option<String>,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MapRunState {
    Pending,
    Failed,
}

#[derive(Deserialize)]
pub struct MapQuery {
    /// A merge request's iid: its head's map, when it has one.
    pub merge_request: Option<i64>,
}

/// The main parts of the default branch, with the blocks they name: what a page shows of the
/// Smart View without its map.
#[derive(Serialize, ToSchema, Default)]
pub struct MainParts {
    /// None while the Smart View is off, or has no map yet.
    pub parts: Option<MapParts>,
    /// The blocks of the parts and of what the code runs with, each once, in the map's order.
    pub blocks: Vec<MapBlock>,
}

/// The main parts of the default branch's Smart View, with the blocks they name and none else:
/// the project's Overview shows them in place of the root's folders.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/parts", responses((status = 200, body = MainParts)), tag = "repository")]
pub async fn parts(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<MainParts>> {
    let p = readable(&state, &v, &id).await?;
    let Some(shown) = kept_if_on(&state, &p, None).await? else { return Ok(Json(MainParts::default())) };
    let Some(parts) = shown.map.parts.clone() else { return Ok(Json(MainParts::default())) };
    let named: HashSet<&str> = parts.parts.iter().map(|x| x.id.as_str()).chain(parts.runs_with.iter().map(|r| r.id.as_str())).collect();
    let blocks = shown.map.blocks.iter().filter(|b| named.contains(b.id.as_str())).cloned().collect();
    Ok(Json(MainParts { parts: Some(parts), blocks }))
}

/// The Smart View of the default branch, or of a merge request's head: the latest map the
/// server made of it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map", params(("merge_request" = Option<i64>, Query, description = "A merge request's iid: its head's map, when it has one")), responses((status = 200, body = SmartView)), tag = "repository")]
pub async fn map(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<MapQuery>,
) -> ApiResult<Json<SmartView>> {
    let p = readable(&state, &v, &id).await?;
    if !svc::is_on(&state, p.id).await? {
        let available = svc::config(&state).await.map_err(ApiError::Internal)?.enabled;
        return Ok(Json(SmartView { enabled: false, available, map: None, run: None }));
    }
    let mr_id = mr_id(&state, &p, q.merge_request).await?;
    let map = kept_or_default(&state, &p, mr_id).await?.map(|m| m.map.clone());
    // what goes on: with the merge request's own map once its head was taken to map
    let mut latest = None;
    if mr_id.is_some() {
        latest = db::latest(&state.db, p.id, mr_id).await?;
    }
    if latest.is_none() {
        latest = db::latest(&state.db, p.id, None).await?;
    }
    let run = match latest.filter(|r| r.state != "ready") {
        Some(r) => {
            let state = if r.state == "failed" { MapRunState::Failed } else { MapRunState::Pending };
            Some(MapRun { commit: r.sha, state, error: r.error })
        }
        None => None,
    };
    Ok(Json(SmartView { enabled: true, available: true, map, run }))
}

/// The latest map kept of the default branch (`merge_request_id` None) or of a merge request,
/// as the Smart View shows it ([`crate::state::SmartViewMaps`]): its report is read, and the
/// accounts and reviewers put in, once for those who ask at the same time.
async fn kept(state: &AppState, p: &Project, merge_request_id: Option<i64>) -> ApiResult<Option<Arc<ShownMap>>> {
    let Some(row) = db::latest_ready(&state.db, p.id, merge_request_id).await? else { return Ok(None) };
    Ok(Some(whole(state, p, &row).await?))
}

/// The map of this row, with its accounts and reviewers.
pub(super) async fn whole(state: &AppState, p: &Project, row: &db::Map) -> ApiResult<Arc<ShownMap>> {
    let read = async {
        let report = db::report(&state.db, row.id).await?.ok_or_else(|| anyhow::anyhow!("the map went while it was read"))?;
        let report: svc::report::Report = serde_json::from_value(report)?;
        let parts = match &report.map {
            Some(map) if row.merge_request_id.is_none() => main_parts(state, p, row, map).await,
            _ => None,
        };
        let mut shown = present(state, p, row, report, true).await;
        shown.map.parts = parts;
        anyhow::Ok(Arc::new(shown))
    };
    let shown = state.smart_view_maps.try_get_with((row.id, row.engine), read).await;
    shown.map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))
}

/// The main parts of the default branch's map, its npm manifests read at the commit mapped;
/// none when they cannot be read, the map itself shown all the same.
async fn main_parts(state: &AppState, p: &Project, row: &db::Map, map: &forgust_assay::RepoMap) -> Option<MapParts> {
    use forgust_assay::parts::{self, Says};
    let texts = match crate::services::install::texts_at(state, p.id, &row.sha, &parts::wanted(map)).await {
        Ok(texts) => texts,
        Err(e) => {
            tracing::warn!(project_id = p.id, error = %e, "smart view: the main parts' manifests could not be read");
            return None;
        }
    };
    let folded = parts::fold(map, &texts, Some(&p.path));
    let says = match folded.says() {
        Says::Nothing => PartsSay::Nothing,
        Says::Tools => PartsSay::Tools,
        Says::Single => PartsSay::Single,
        Says::Biggest => PartsSay::Biggest,
    };
    Some(MapParts {
        says,
        not_counted: says == PartsSay::Biggest && folded.says_not_counted(),
        smaller: folded.smaller.len(),
        parts: folded.parts.into_iter().map(|p| MainPart { id: p.id, blocks: p.blocks, language: p.language }).collect(),
        needs: folded.needs.into_iter().map(|n| PartNeed { from: n.from, to: n.to, kind: link_kind(n.kind), via: n.via }).collect(),
        runs_with: folded
            .runs
            .into_iter()
            .map(|r| RunsWith { id: r.id, blocks: r.blocks, name: r.name, what: Some(r.what).filter(|w| !w.is_empty()) })
            .collect(),
        deployed_with: folded.deploy,
    })
}

/// The merge request's map, or the default branch's until a job mapped its head.
pub(super) async fn kept_or_default(state: &AppState, p: &Project, merge_request_id: Option<i64>) -> ApiResult<Option<Arc<ShownMap>>> {
    match kept(state, p, merge_request_id).await? {
        None if merge_request_id.is_some() => kept(state, p, None).await,
        m => Ok(m),
    }
}

/// [`kept_or_default`] when the Smart View is on: what a file's and a merge request's blocks
/// are read from.
pub(super) async fn kept_if_on(state: &AppState, p: &Project, merge_request_id: Option<i64>) -> ApiResult<Option<Arc<ShownMap>>> {
    if !svc::is_on(state, p.id).await? {
        return Ok(None);
    }
    kept_or_default(state, p, merge_request_id).await
}

/// The map of this row for what asks nothing of its reviewers, of several at once: the one in
/// memory, else read without them (each merged merge request's changed files to read). Whether the
/// Smart View is on is the caller's to know.
pub(super) async fn light(state: &AppState, p: &Project, row: &db::Map) -> ApiResult<Option<Arc<ShownMap>>> {
    if let Some(shown) = state.smart_view_maps.get(&(row.id, row.engine)).await {
        return Ok(Some(shown));
    }
    let Some(report) = db::report(&state.db, row.id).await? else { return Ok(None) };
    let report = serde_json::from_value(report).map_err(|e| ApiError::Internal(e.into()))?;
    Ok(Some(Arc::new(present(state, p, row, report, false).await)))
}

/// A map as the Smart View shows it, and what tells a path's block as assay does.
pub struct ShownMap {
    pub map: RepoMap,
    /// Its blocks, by the path of each of their roots.
    by_root: HashMap<String, usize>,
    /// When its commit was taken to map: the branch's pipelines it reads are from before.
    taken: chrono::DateTime<chrono::Utc>,
    /// The engine that made it: maps of two engines are not compared.
    engine: i32,
    /// The files left out of every block (assay's defaults: `vendor/`, `fixtures/`…, then
    /// assay.toml's `exclude`): in none, whatever root holds them.
    left_out: forgust_assay::Patterns,
    /// A merge request's head: what it changes to the contracts and the databases since its base,
    /// as its job compared them.
    base: Option<svc::report::BaseChanges>,
}

impl ShownMap {
    fn new(map: RepoMap, row: &db::Map, left_out: forgust_assay::Patterns, base: Option<svc::report::BaseChanges>) -> Self {
        let mut by_root = HashMap::new();
        for (i, b) in map.blocks.iter().enumerate() {
            for r in &b.roots {
                by_root.entry(r.path.clone()).or_insert(i);
            }
        }
        Self { map, by_root, taken: row.created_at, engine: row.engine, left_out, base }
    }

    /// The block a file or a folder is in, if any: the one whose root holds it the deepest, as assay
    /// finds it.
    pub(super) fn block_of(&self, path: &str) -> Option<&MapBlock> {
        if self.left_out.matches(path) {
            return None;
        }
        forgust_assay::above(path).find_map(|at| self.by_root.get(at)).map(|i| &self.map.blocks[*i])
    }

    /// The block a CI job runs for when it runs for that one alone.
    pub(super) fn alone(&self, j: &cidb::LastJob) -> Option<&MapBlock> {
        let names = job_names(j);
        let mut its = self.map.blocks.iter().filter(|b| b.jobs.iter().any(|x| names.contains(x)));
        its.next().filter(|_| its.next().is_none())
    }
}

/// The names the blocks may give a CI job: as assay does by its workflow, and as its pipeline does,
/// which assay.toml may.
fn job_names(j: &cidb::LastJob) -> [String; 2] {
    [forgust_assay::workflow_job(&j.workflow_file, &j.key), j.name.clone()]
}

/// Who knows a block, by username, the first to ask first (one may be there twice): its owners (a
/// group's path among them), who reviewed it, who changed it.
pub(super) fn known_by(b: &MapBlock) -> impl Iterator<Item = &str> {
    let owners = b.owners.iter().filter_map(|o| o.strip_prefix('@'));
    owners.chain(b.reviewers.iter().map(|r| r.username.as_str())).chain(b.people.iter().filter_map(|x| x.username.as_deref()))
}

/// The blocks a merge request changes, with who knows them.
#[derive(Serialize, ToSchema, Clone, Default)]
pub struct MrBlocks {
    /// The commit of the map they are read from: its head once a job mapped it, else the
    /// default branch's (empty without a map: the Smart View is off, or no job has run yet).
    pub commit: String,
    /// The most changed first.
    pub blocks: Vec<MrBlock>,
    /// How many of its changed files are in no block.
    pub unassigned: usize,
    /// Who knows these blocks and could review it: its blocks' owners, then their reviewers, then
    /// who changed them; not its author nor a reviewer yet.
    pub suggested_reviewers: Vec<pdb::UserBrief>,
    /// What it changes to the map: none until a job mapped its head (or when it is the default
    /// branch's commit).
    pub changes: Option<MapChanges>,
    /// While it is open, why the assay.toml it brings to the default branch cannot be read:
    /// merged so, nothing is mapped there until the file is fixed.
    pub config_error: Option<String>,
    /// While it is open, the blocks that read a contract's file it takes something from (an
    /// operation, a type, the file itself), as `changes` names them, each once, the first
    /// contract's readers first: eight at most.
    pub readers: Vec<MrReader>,
    /// The blocks `changes` names by their id alone, described nowhere else here: the other end of
    /// a link, who reads a contract or runs migrations it does not change, a block renamed.
    pub others: Vec<MapBlock>,
}

/// A block that reads a contract's file a merge request takes something from.
#[derive(Serialize, ToSchema, Clone)]
pub struct MrReader {
    pub block: MapBlock,
    /// Who knows it and could review the merge request for it: its owners, then its reviewers,
    /// then who changed it; not the merge request's author nor a reviewer yet.
    pub suggested_reviewers: Vec<pdb::UserBrief>,
}

/// What a merge request changes to the map: its head's against the default branch's, only what
/// the files it changes tell (a manifest, the file a link is read in, assay.toml). What the
/// default branch changed since the merge request left it is not the merge request's. And what
/// it changes to the contracts and the databases, against its base.
#[derive(Serialize, ToSchema, Default, Clone)]
pub struct MapChanges {
    pub blocks_added: Vec<MapBlock>,
    pub blocks_removed: Vec<MapBlock>,
    /// A block whose kind or role changes: as it is at the head.
    pub blocks_changed: Vec<BlockChange>,
    /// A block found again under another id: once merged, as the history tells it.
    pub blocks_renamed: Vec<ChapterRename>,
    pub links_added: Vec<MapLink>,
    pub links_removed: Vec<MapLink>,
    /// The contracts it adds, removes or changes (an API's OpenAPI description): since its base,
    /// as its diff is read; once merged, as the history tells it.
    pub contracts: Vec<MapContractChange>,
    /// What it does to the databases, by the SQL migrations of each migrations folder: since its
    /// base, as its diff is read; once merged, as the history tells it.
    pub migrations: Vec<MapMigrationsChange>,
}

/// What a merge request does to a database by a folder's SQL migrations: what the migrations it
/// adds do, net (a table it creates and then changes is created so), and those already there it
/// changes or removes, which a database that ran them does not run again.
#[derive(Serialize, ToSchema, Clone)]
pub struct MapMigrationsChange {
    /// The migrations' folder.
    pub path: String,
    /// Added: the folder is new. Never removed: a folder gone is its block gone.
    pub how: MapContractHow,
    /// The block that runs them: the package their folder is in.
    pub readers: Vec<String>,
    /// What its new migrations do, in their order: at most 100, what takes something away kept
    /// first when cut.
    pub done: Vec<MapDbChange>,
    /// How many more than listed.
    pub more: usize,
    /// How many of their statements assay does not read (a `DO` block, a procedure called): what
    /// those do is not told.
    pub unread: usize,
    /// The migrations it adds, in the order they run.
    pub added: Vec<String>,
    /// The migrations already there it changes, beyond spaces, comments and capitals.
    pub edited: Vec<String>,
    /// The migrations already there it removes.
    pub removed: Vec<String>,
    pub more_edited: usize,
    pub more_removed: usize,
}

/// One thing migrations do to a database.
#[derive(Serialize, ToSchema, Clone)]
pub struct MapDbChange {
    pub what: MapDbWhat,
    /// The table or the view; the type of a value.
    pub name: String,
    /// The column; the value of a type renamed.
    pub column: Option<String>,
    /// A table's or a column's new name, a column's new type, a type's value added or its new
    /// name.
    pub to: Option<String>,
    /// Whether code reading the database as it was may break: what goes, is renamed or changes.
    pub takes_away: bool,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MapDbWhat {
    CreateTable,
    DropTable,
    /// Dropped, then created again under its name.
    RecreateTable,
    RenameTable,
    CreateView,
    DropView,
    /// Dropped, then created again under its name.
    ChangeView,
    AddColumn,
    DropColumn,
    RenameColumn,
    /// Its type (`to`), or how it is defined (MySQL's `MODIFY`, a column dropped and added again).
    ChangeColumn,
    /// Made `NOT NULL`.
    RequireColumn,
    AddValue,
    RenameValue,
    DeleteRows,
    UpdateRows,
    InsertRows,
}

fn migrations_change(c: forgust_assay::MigrationsChange) -> MapMigrationsChange {
    use forgust_assay::DbWhat as W;
    MapMigrationsChange {
        path: c.path,
        how: contract_how(c.how),
        readers: c.readers,
        done: c
            .done
            .into_iter()
            .map(|d| MapDbChange {
                takes_away: d.takes_away(),
                what: match d.what {
                    W::CreateTable => MapDbWhat::CreateTable,
                    W::DropTable => MapDbWhat::DropTable,
                    W::RecreateTable => MapDbWhat::RecreateTable,
                    W::RenameTable => MapDbWhat::RenameTable,
                    W::CreateView => MapDbWhat::CreateView,
                    W::DropView => MapDbWhat::DropView,
                    W::ChangeView => MapDbWhat::ChangeView,
                    W::AddColumn => MapDbWhat::AddColumn,
                    W::DropColumn => MapDbWhat::DropColumn,
                    W::RenameColumn => MapDbWhat::RenameColumn,
                    W::ChangeColumn => MapDbWhat::ChangeColumn,
                    W::RequireColumn => MapDbWhat::RequireColumn,
                    W::AddValue => MapDbWhat::AddValue,
                    W::RenameValue => MapDbWhat::RenameValue,
                    W::DeleteRows => MapDbWhat::DeleteRows,
                    W::UpdateRows => MapDbWhat::UpdateRows,
                    W::InsertRows => MapDbWhat::InsertRows,
                },
                name: d.name,
                column: d.column,
                to: d.to,
            })
            .collect(),
        more: c.more,
        unread: c.unread,
        added: c.added,
        edited: c.edited,
        removed: c.removed,
        more_edited: c.more_edited,
        more_removed: c.more_removed,
    }
}

/// What a merge request changes to a contract the repository keeps in a file, which blocks other
/// than the one serving it are written against: an API's OpenAPI description, a `.proto`, a
/// GraphQL schema.
#[derive(Serialize, ToSchema, Clone)]
pub struct MapContractChange {
    /// Its file.
    pub path: String,
    pub kind: MapContractKind,
    pub how: MapContractHow,
    /// The blocks that read it: whose manifest names its file (a package.json script that
    /// generates a client from it), or a generator's configuration (a build.rs, a codegen.yml).
    /// For one removed, those that read it before.
    pub readers: Vec<String>,
    /// Of one changed, the elements it removes, by kind (operations first): at most 100 of each.
    pub removed: Vec<MapContractElement>,
    pub added: Vec<MapContractElement>,
    /// How many more it removes than listed.
    pub more_removed: usize,
    pub more_added: usize,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MapContractKind {
    /// An OpenAPI description (Swagger, for its version 2).
    Openapi,
    /// A Protocol Buffers file (`.proto`): gRPC's services, and the messages they exchange. Its
    /// messages and enums are its types (`schema` elements).
    Proto,
    /// A GraphQL schema: its root types' fields are its operations (`query orders`).
    Graphql,
}

/// Added or removed whole (its file), or changed.
#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MapContractHow {
    Added,
    Removed,
    Changed,
}

/// A part of a contract its readers may count on.
#[derive(Serialize, ToSchema, Clone)]
pub struct MapContractElement {
    pub kind: MapContractElementKind,
    /// An operation's method and path (`GET /pets/{id}`), or its kind and name (`rpc
    /// Payments.Charge`, `query orders`); a schema's name (a type's: `Order.Line`, nested in
    /// `Order`), a field's, a value's; a `.proto`'s fields and values with their number (`amount =
    /// 2`).
    pub name: String,
    /// The schema (the type) of a field or a value.
    pub schema: Option<String>,
}

#[derive(Serialize, ToSchema, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MapContractElementKind {
    Operation,
    Schema,
    /// A property of a schema.
    Field,
    /// A value an enum schema allows.
    Value,
}

fn contract_change(c: forgust_assay::ContractChange) -> MapContractChange {
    let elements = |list: Vec<forgust_assay::Element>| {
        list.into_iter()
            .map(|e| MapContractElement {
                kind: match e.kind {
                    forgust_assay::ElementKind::Operation => MapContractElementKind::Operation,
                    forgust_assay::ElementKind::Schema => MapContractElementKind::Schema,
                    forgust_assay::ElementKind::Field => MapContractElementKind::Field,
                    forgust_assay::ElementKind::Value => MapContractElementKind::Value,
                },
                name: e.name,
                schema: e.schema,
            })
            .collect()
    };
    MapContractChange {
        path: c.path,
        kind: match c.kind {
            forgust_assay::ContractKind::Openapi => MapContractKind::Openapi,
            forgust_assay::ContractKind::Proto => MapContractKind::Proto,
            forgust_assay::ContractKind::Graphql => MapContractKind::Graphql,
        },
        how: contract_how(c.how),
        readers: c.readers,
        removed: elements(c.removed),
        added: elements(c.added),
        more_removed: c.more_removed,
        more_added: c.more_added,
    }
}

/// What a merge request's head changes to the contracts and the databases, as its map's job
/// compared them with its base: only while they are its diff's head and base. A base that moved
/// under the same head (the merge request retargeted) is compared again at its next push.
fn own_changes(map: &ShownMap, base_sha: &str, head_sha: &str) -> (Vec<MapContractChange>, Vec<MapMigrationsChange>) {
    match &map.base {
        Some(b) if b.commit == base_sha && map.map.commit == head_sha => {
            (b.contracts.iter().cloned().map(contract_change).collect(), b.migrations.iter().cloned().map(migrations_change).collect())
        }
        _ => (Vec::new(), Vec::new()),
    }
}

#[derive(Serialize, ToSchema, Clone)]
pub struct BlockChange {
    pub block: MapBlock,
    pub kind_before: MapKind,
    pub role_before: Option<MapRole>,
}

/// [`MapChanges`] from the default branch's map (`base`) to the head's, of a merge request
/// changing `changed`; none when either could not be made (its assay.toml does not read): its
/// blocks did not go for that.
fn map_changes(base: &ShownMap, head: &ShownMap, changed: &[String]) -> MapChanges {
    if base.map.config_error.is_some() || head.map.config_error.is_some() {
        return MapChanges::default();
    }
    let mut in_order: Vec<&str> = changed.iter().map(String::as_str).collect();
    in_order.sort_unstable();
    // it changes this file, or some of this folder's
    let touched = |path: &str| {
        let under = format!("{path}/");
        let first = in_order.partition_point(|c| *c < under.as_str());
        in_order.binary_search(&path).is_ok() || in_order.get(first).is_some_and(|c| c.starts_with(&under))
    };
    let config = touched(forgust_assay::CONFIG_FILE);
    // how many files it changes of each block no manifest tells
    let count = |map: &ShownMap| {
        let mut files: HashMap<String, usize> = HashMap::new();
        for b in changed.iter().filter_map(|c| map.block_of(c)).filter(|b| b.kind == MapKind::Code) {
            *files.entry(b.id.clone()).or_default() += 1;
        }
        files
    };
    // a block is the merge request's when it changes one of its manifests, or assay.toml says it;
    // one no manifest tells, when it brings it or takes it away whole
    let its_block = |files: &HashMap<String, usize>, b: &MapBlock| {
        b.manifests.iter().any(|m| touched(&m.path))
            || ((b.configured || b.manifests.is_empty()) && config)
            || files.get(&b.id).is_some_and(|n| *n >= b.files)
    };
    let its_link = |via: &str| touched(via);
    let key = |l: &MapLink| (l.from.clone(), l.to.clone(), l.kind);
    let (in_base, in_head) = (count(base), count(head));
    let (base, head) = (&base.map, &head.map);
    let before: HashMap<&str, &MapBlock> = base.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let after: HashSet<&str> = head.blocks.iter().map(|b| b.id.as_str()).collect();
    let mut out = MapChanges::default();
    for b in &head.blocks {
        match before.get(b.id.as_str()) {
            None if its_block(&in_head, b) => out.blocks_added.push(b.clone()),
            Some(before) if (before.kind != b.kind || before.role != b.role) && its_block(&in_head, b) => {
                out.blocks_changed.push(BlockChange { block: b.clone(), kind_before: before.kind, role_before: before.role })
            }
            _ => {}
        }
    }
    out.blocks_removed = base.blocks.iter().filter(|b| !after.contains(b.id.as_str()) && its_block(&in_base, b)).cloned().collect();
    let base_links: HashSet<_> = base.links.iter().map(key).collect();
    let head_links: HashSet<_> = head.links.iter().map(key).collect();
    out.links_added = head.links.iter().filter(|l| !base_links.contains(&key(l)) && its_link(&l.via)).cloned().collect();
    out.links_removed = base.links.iter().filter(|l| !head_links.contains(&key(l)) && its_link(&l.via)).cloned().collect();
    out
}

#[derive(Serialize, ToSchema, Clone)]
pub struct MrBlock {
    pub block: MapBlock,
    /// Its files the merge request changes.
    pub files: usize,
}

/// The blocks of the Smart View a merge request changes: of its head's map, or the default
/// branch's until a job mapped it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests/{iid}/blocks", responses((status = 200, body = MrBlocks)), tag = "merge_requests")]
pub async fn mr_blocks(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path((id, iid)): Path<(String, i64)>,
) -> ApiResult<Json<MrBlocks>> {
    let p = readable(&state, &v, &id).await?;
    let mr = mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?;
    let Some(map) = kept_if_on(&state, &p, Some(mr.id)).await? else { return Ok(Json(MrBlocks::default())) };
    let Some(diff) = mrdb::latest_diff(&state.db, mr.id).await? else { return Ok(Json(MrBlocks::default())) };
    let base = kept(&state, &p, None).await?;
    let mut out = changed_blocks(&state, &p, &mr, &diff, &map, base.as_deref()).await?;
    out.suggested_reviewers = suggest(&state, &p, &mr, &out.blocks).await?;
    for r in &mut out.readers {
        r.suggested_reviewers = suggest(&state, &p, &mr, &[MrBlock { block: r.block.clone(), files: 0 }]).await?;
    }
    Ok(Json(out))
}

/// What a merge request changes to the blocks, by its own `map` (else the default branch's: the same
/// commit as `base` then) and the default branch's: nobody suggested to review it yet.
pub(super) async fn changed_blocks(
    state: &AppState,
    p: &Project,
    mr: &MergeRequest,
    diff: &mrdb::MrDiff,
    map: &ShownMap,
    base: Option<&ShownMap>,
) -> ApiResult<MrBlocks> {
    let changed = state.storage.changed_paths(p.id, None, &diff.base_sha, &diff.head_sha).await?;
    let mut files: HashMap<&str, usize> = HashMap::new();
    let mut unassigned = 0;
    for path in &changed {
        match map.block_of(path) {
            Some(b) => *files.entry(b.id.as_str()).or_default() += 1,
            None => unassigned += 1,
        }
    }
    let mut blocks: Vec<MrBlock> =
        map.map.blocks.iter().filter_map(|b| files.get(b.id.as_str()).map(|n| MrBlock { block: b.clone(), files: *n })).collect();
    blocks.sort_by_key(|t| std::cmp::Reverse(t.files));
    // what its job compared the contracts and the migrations with is its own, whatever the
    // default branch has: no map yet, or one of the same commit (a merge request from it, into
    // production)
    let (contracts, migrations) = own_changes(map, &diff.base_sha, &diff.head_sha);
    // its own map against the default branch's, once both are there; merged, what the history
    // tells it changed (its own map goes, and the default branch's has its changes already)
    let changes = match base {
        Some(now) if mr.state == "merged" => merged_changes(state, p, mr, &now.map).await?,
        // two engines' (after an upgrade, until both are made again) do not cut the same: what
        // differs is not the merge request's
        Some(base) if base.map.commit != map.map.commit && base.engine == map.engine => {
            Some(MapChanges { contracts, migrations, ..map_changes(base, map, &changed) })
        }
        _ => (!contracts.is_empty() || !migrations.is_empty()).then(|| MapChanges { contracts, migrations, ..MapChanges::default() }),
    };
    // its own map's, for an assay.toml it changes: one it took as it is from its base is not its
    // doing, and the target keeps its own
    let config_error = map.map.config_error.clone().filter(|_| {
        mr.state == "opened"
            && p.default_branch.as_deref() == Some(mr.target_branch.as_str())
            && base.as_ref().is_none_or(|b| b.map.commit != map.map.commit)
            && changed.iter().any(|path| path == forgust_assay::CONFIG_FILE)
    });
    // a block by its id: a reader the head's map no longer has (its contract removed with it) as the
    // default branch's has it
    let known = |id: &str| map.map.blocks.iter().chain(base.iter().flat_map(|b| &b.map.blocks)).find(|b| b.id == id);
    let mut readers: Vec<MrReader> = Vec::new();
    let open = changes.as_ref().filter(|_| mr.state == "opened");
    for id in open.iter().flat_map(|c| &c.contracts).filter(|k| takes_away(k)).flat_map(|k| &k.readers) {
        if readers.len() == MAX_READERS {
            break;
        }
        if readers.iter().any(|r| &r.block.id == id) {
            continue;
        }
        let Some(block) = known(id).cloned() else { continue };
        readers.push(MrReader { block, suggested_reviewers: Vec::new() });
    }
    let others = changes.as_ref().map(|c| named(c, &blocks, &readers, known)).unwrap_or_default();
    Ok(MrBlocks {
        commit: map.map.commit.clone(),
        blocks,
        unassigned,
        suggested_reviewers: Vec::new(),
        changes,
        config_error,
        readers,
        others,
    })
}

/// The blocks `changes` names by their id alone, described nowhere else in its answer (`known`
/// finds them).
fn named<'a>(c: &MapChanges, blocks: &[MrBlock], readers: &[MrReader], known: impl Fn(&str) -> Option<&'a MapBlock>) -> Vec<MapBlock> {
    let changed = c.blocks_added.iter().chain(&c.blocks_removed).chain(c.blocks_changed.iter().map(|x| &x.block));
    let described = blocks.iter().map(|b| &b.block).chain(readers.iter().map(|r| &r.block)).chain(changed);
    let mut seen: HashSet<&str> = described.map(|b| b.id.as_str()).collect();
    let readers = c.contracts.iter().flat_map(|k| &k.readers).chain(c.migrations.iter().flat_map(|m| &m.readers));
    let ends = c.links_added.iter().chain(&c.links_removed).flat_map(|l| [&l.from, &l.to]);
    let renamed = c.blocks_renamed.iter().map(|r| &r.to.id);
    readers.chain(ends).chain(renamed).filter(|id| seen.insert(id)).filter_map(|id| known(id).cloned()).collect()
}

/// A contract change its readers may miss something from: its file gone, or an element.
fn takes_away(k: &MapContractChange) -> bool {
    k.how == MapContractHow::Removed || !k.removed.is_empty() || k.more_removed > 0
}

/// What a merged merge request changed to the map, as the default branch's history tells it: the
/// changes of the commits it merged, each block as the map has it now (else as the history knew
/// it). None when the history has none of it.
async fn merged_changes(state: &AppState, p: &Project, mr: &MergeRequest, now: &RepoMap) -> ApiResult<Option<MapChanges>> {
    if !db::history(&state.db, p.id).await?.is_some_and(|h| p.default_branch.as_deref() == Some(h.git_ref.as_str())) {
        return Ok(None);
    }
    let block = |b: forgust_assay::BlockRef| now.blocks.iter().find(|x| x.id == b.id).cloned().unwrap_or_else(|| bare(b));
    let mut out = MapChanges::default();
    let mut any = false;
    let mut contracts = Vec::new();
    let mut migrations = Vec::new();
    for c in db::chapters(&state.db, p.id).await?.into_iter().filter(|c| c.mr_iid == Some(mr.iid)) {
        // one a newer assay wrote, which this server does not read, tells nothing
        let Ok(ch) = serde_json::from_value::<forgust_assay::Changes>(c.changes) else { continue };
        any = true;
        out.blocks_added.extend(ch.blocks_added.into_iter().map(block));
        out.blocks_removed.extend(ch.blocks_removed.into_iter().map(block));
        out.blocks_renamed.extend(ch.blocks_renamed.into_iter().map(chapter_rename));
        // a kind told as such: the role the block has now is not the one it had
        out.blocks_changed.extend(ch.kinds_changed.into_iter().map(|k| BlockChange {
            kind_before: kind(k.from),
            role_before: None,
            block: MapBlock { role: None, ..block(bare_of(&k.id, k.to)) },
        }));
        out.links_added.extend(ch.links_added.into_iter().map(map_link));
        out.links_removed.extend(ch.links_removed.into_iter().map(map_link));
        contracts.extend(ch.contracts);
        migrations.extend(ch.migrations);
    }
    // its commits' as one: a contract once, what one added and the next removed none; a table one
    // created and the next changed, created so
    out.contracts = forgust_assay::net_contracts(contracts).into_iter().map(contract_change).collect();
    out.migrations = forgust_assay::net_migrations(migrations).into_iter().map(migrations_change).collect();
    Ok(any.then_some(out))
}

/// A block the map no longer has, as the history knew it.
fn bare(b: forgust_assay::BlockRef) -> MapBlock {
    MapBlock {
        id: b.id,
        name: b.name,
        description: None,
        kind: kind(b.kind),
        role: b.role.map(role),
        roots: Vec::new(),
        manifests: Vec::new(),
        parent: None,
        image: None,
        files: 0,
        languages: Vec::new(),
        language: None,
        jobs: Vec::new(),
        owners: Vec::new(),
        people: Vec::new(),
        reviewers: Vec::new(),
        bus_factor: None,
        configured: false,
    }
}

/// A block known by its id and kind alone, named by its id.
fn bare_of(id: &str, k: forgust_assay::Kind) -> forgust_assay::BlockRef {
    forgust_assay::BlockRef { id: id.to_string(), name: id.to_string(), kind: k, role: None }
}

/// Who could review a merge request changing `blocks` (the most changed first): each block's
/// declared owners, then who reviewed it, then who changed it, two a block and five in all. Not
/// its author nor a reviewer yet, and only who could be asked: active, Reporter here or up.
async fn suggest(state: &AppState, p: &Project, mr: &MergeRequest, blocks: &[MrBlock]) -> ApiResult<Vec<pdb::UserBrief>> {
    let asked: HashSet<i64> = pdb::mr_reviewers(&state.db, &[mr.id]).await?.into_iter().map(|(_, r)| r.user.id).collect();
    let mut seen: HashSet<String> = HashSet::new();
    let mut out = Vec::new();
    for t in blocks {
        let b = &t.block;
        let mut here = 0;
        for name in known_by(b) {
            if here == SUGGESTED_PER_BLOCK || out.len() == MAX_SUGGESTED {
                break;
            }
            if !seen.insert(name.to_lowercase()) {
                continue;
            }
            // a group, someone gone, a bot, or someone who cannot review here
            let Some(u) = forgust_db::users::find_by_username(&state.db, name).await? else { continue };
            if Some(u.id) == mr.author_id || asked.contains(&u.id) || !u.is_active() || u.user_type != "human" {
                continue;
            }
            if forgust_db::authz::project_level(&state.db, u.id, p.id).await?.unwrap_or(0) < forgust_db::access::REPORTER {
                continue;
            }
            out.push(pdb::UserBrief { id: u.id, username: u.username, name: u.name });
            here += 1;
        }
    }
    Ok(out)
}

/// The block a path is in.
#[derive(Serialize, ToSchema)]
pub struct PathBlock {
    pub block: Option<MapBlock>,
}

#[derive(Deserialize)]
pub struct PathQuery {
    #[serde(default)]
    pub path: String,
}

/// The block of the Smart View a file or folder is in, by the default branch's map: a map per
/// ref browsed would cost more than it tells. None when the Smart View is off, or has no map yet.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/block", params(("path" = Option<String>, Query, description = "A file or a folder; the top without one")), responses((status = 200, body = PathBlock)), tag = "repository")]
pub async fn path_block(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<PathBlock>> {
    let p = readable(&state, &v, &id).await?;
    let Some(map) = kept_if_on(&state, &p, None).await? else { return Ok(Json(PathBlock { block: None })) };
    let path = q.path.trim_matches('/');
    Ok(Json(PathBlock { block: map.block_of(if path.is_empty() { "." } else { path }).cloned() }))
}

/// What the CI says of each block of a map: how its jobs went, and by the files the reports name,
/// how much of its code the tests run and what the security scans found in it.
#[derive(Serialize, ToSchema, Default)]
pub struct MapCi {
    /// The commit of the map the blocks are read from (empty without a map).
    pub commit: String,
    /// The pipelines that last ran the blocks' jobs, the newest first. A job is in one of them:
    /// the newest of the map's commit that has it, else the newest of its branch before it where
    /// it went through. One that is in none has not run on the branch.
    pub pipelines: Vec<MapPipeline>,
    /// Each block's from the newest pipeline whose coverage reports name its files (of that
    /// commit first, else of its branch before it); none without such a pipeline.
    pub coverage: Option<MapCoverage>,
    /// Each block's tests from the newest pipeline whose test reports have tests in its files
    /// (of that commit first, else of its branch before it); none without such a pipeline.
    pub tests: Option<MapTests>,
    /// The default branch's open findings; none for who may not see findings (below Developer).
    pub findings: Option<MapFindings>,
}

/// A pipeline that last ran some of the blocks' jobs. Each workflow has its own, and a job runs
/// only when its `paths` change: so a block's jobs may have last run in several.
#[derive(Serialize, ToSchema)]
pub struct MapPipeline {
    pub iid: i64,
    /// Its workflow's name.
    pub workflow: String,
    /// Its commit: the map's, or an earlier one of its branch.
    pub commit: String,
    pub status: String,
    pub created_at: DateTime<Utc>,
    /// The blocks' jobs it was the last to run, in its order.
    pub jobs: Vec<MapJob>,
}

#[derive(Serialize, ToSchema)]
pub struct MapJob {
    /// As the blocks name it (one of a block's `jobs`): a `matrix` makes several jobs of one.
    pub job: String,
    pub id: i64,
    /// As its pipeline names it.
    pub name: String,
    pub status: String,
    pub allow_failure: bool,
    /// Seconds spent running (so far, while running).
    pub duration: Option<f64>,
}

/// What coverage reports say of each block, each from the newest pipeline whose reports name its
/// files: so a block whose tests run only when its files change keeps the coverage they gave.
#[derive(Serialize, ToSchema)]
pub struct MapCoverage {
    /// The blocks reports name files of, in the map's order.
    pub blocks: Vec<BlockCoverage>,
    /// The files reports name in no block, the same way; none when they name none.
    pub elsewhere: Option<CoverageElsewhere>,
}

#[derive(Serialize, ToSchema)]
pub struct BlockCoverage {
    pub block: String,
    /// The pipeline its coverage is read from.
    pub pipeline_iid: i64,
    /// The pipeline's commit: the map's, or an earlier one of its branch.
    pub commit: String,
    /// Its files that pipeline's reports name.
    pub files: usize,
    /// The lines of those files the reports tell (those its tests can run), and those they ran.
    pub lines: i64,
    pub covered: i64,
}

#[derive(Serialize, ToSchema)]
pub struct CoverageElsewhere {
    /// The newest pipeline whose reports name files in no block.
    pub pipeline_iid: i64,
    /// How many it names.
    pub files: usize,
}

/// What test reports say of each block, each from the newest pipeline whose reports have tests
/// in its files: so a block whose tests run only when its files change keeps their results. A
/// test is in the block of the file it is written in, as its report tells it.
#[derive(Serialize, ToSchema)]
pub struct MapTests {
    /// The blocks reports have tests in, in the map's order.
    pub blocks: Vec<BlockTests>,
    /// The newest pipeline's tests in no block: in a file out of them, or whose report does not
    /// tell their file; none when there are none.
    pub elsewhere: Option<TestsElsewhere>,
}

#[derive(Serialize, ToSchema)]
pub struct BlockTests {
    pub block: String,
    /// The pipeline its tests are read from.
    pub pipeline_iid: i64,
    /// The pipeline's commit: the map's, or an earlier one of its branch.
    pub commit: String,
    /// Its tests that pipeline's jobs ran (a test two jobs run counts twice, as in the pipeline's
    /// tests), those failing (failed or errored) and those skipped.
    pub total: i64,
    pub failed: i64,
    pub skipped: i64,
    /// The jobs that ran them.
    pub jobs: usize,
    /// The first failing ones, five at most, in the pipeline's order of jobs.
    pub failures: Vec<BlockFailure>,
}

#[derive(Serialize, ToSchema)]
pub struct BlockFailure {
    /// The job that ran it.
    pub job: String,
    pub classname: String,
    pub name: String,
    /// `failed` or `error`.
    pub status: String,
    pub message: String,
    pub output: String,
    /// Its file, or its Go package's or crate's folder.
    pub path: String,
}

#[derive(Serialize, ToSchema)]
pub struct TestsElsewhere {
    /// The newest pipeline with tests.
    pub pipeline_iid: i64,
    /// How many of its tests are in no block.
    pub tests: i64,
}

/// The default branch's open findings, by the block of the file each names.
#[derive(Serialize, ToSchema)]
pub struct MapFindings {
    /// The blocks with some, in the map's order.
    pub blocks: Vec<BlockFindings>,
    /// How many are in no block: in a file out of them, or in an image.
    pub elsewhere: i64,
}

#[derive(Serialize, ToSchema)]
pub struct BlockFindings {
    pub block: String,
    /// How many of each severity, the most severe first; none of those it has none of.
    pub severities: Vec<SeverityCount>,
    /// The most severe, three at most.
    pub first: Vec<MapFinding>,
}

#[derive(Serialize, ToSchema)]
pub struct SeverityCount {
    /// `critical`, `high`, `medium`, `low`, `info` or `unknown`.
    pub severity: String,
    pub count: i64,
}

#[derive(Serialize, ToSchema)]
pub struct MapFinding {
    pub id: i64,
    pub severity: String,
    pub title: String,
    pub file: String,
}

/// The pipelines with reports a map's blocks are read from, at most: the newest.
const REPORT_PIPELINES: i64 = 50;
/// The files their reports may name in all, at most: past it, the older pipelines are left out.
const REPORT_FILES: i64 = 100_000;
/// The failing tests a block names.
const FIRST_FAILURES: usize = 5;
/// The findings a block names.
const FIRST_FINDINGS: usize = 3;

/// What the CI says of each block of the Smart View's map (the default branch's, or a merge request's): how each of its jobs last went, the coverage and the tests of the newest pipeline whose reports name its files, and, for Developers and above, the default branch's open findings in them.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/ci", params(("merge_request" = Option<i64>, Query, description = "A merge request's iid: its head's map, when it has one")), responses((status = 200, body = MapCi)), tag = "repository")]
pub async fn map_ci(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<MapQuery>,
) -> ApiResult<Json<MapCi>> {
    let p = readable(&state, &v, &id).await?;
    let Some(shown) = kept_if_on(&state, &p, mr_id(&state, &p, q.merge_request).await?).await? else {
        return Ok(Json(MapCi::default()));
    };
    let (pipelines, coverage, tests, findings) = tokio::try_join!(
        last_pipelines(&state, &p, &shown),
        coverage_by_block(&state, &p, &shown),
        tests_by_block(&state, &p, &shown),
        open_findings(&state, &v, &p, &shown)
    )?;
    Ok(Json(MapCi { commit: shown.map.commit.clone(), pipelines, coverage, tests, findings }))
}

/// A merge request's id, by its iid when one is asked.
async fn mr_id(state: &AppState, p: &Project, iid: Option<i64>) -> ApiResult<Option<i64>> {
    Ok(match iid {
        Some(iid) => mrdb::find(&state.db, p.id, iid).await?.map(|mr| mr.id),
        None => None,
    })
}

/// The pipelines that last ran the blocks' jobs, each with those jobs.
async fn last_pipelines(state: &AppState, p: &Project, shown: &ShownMap) -> ApiResult<Vec<MapPipeline>> {
    let wanted: HashSet<&str> = shown.map.blocks.iter().flat_map(|b| &b.jobs).map(String::as_str).collect();
    let mut out: Vec<MapPipeline> = Vec::new();
    if wanted.is_empty() {
        return Ok(out);
    }
    for j in cidb::last_jobs(&state.db, p.id, &shown.map.commit, &shown.map.git_ref, shown.taken).await? {
        let [by_key, name] = job_names(&j);
        let names = [Some(by_key.as_str()), Some(name.as_str()).filter(|n| *n != by_key)];
        for job in names.into_iter().flatten().filter(|n| wanted.contains(n)) {
            if out.last().is_none_or(|l| l.iid != j.pipeline_iid) {
                out.push(MapPipeline {
                    iid: j.pipeline_iid,
                    workflow: j.workflow.clone(),
                    commit: j.sha.clone(),
                    status: j.pipeline_status.clone(),
                    created_at: j.pipeline_created_at,
                    jobs: Vec::new(),
                });
            }
            if let Some(last) = out.last_mut() {
                last.jobs.push(MapJob {
                    job: job.to_string(),
                    id: j.id,
                    name: j.name.clone(),
                    status: j.status.clone(),
                    allow_failure: j.allow_failure,
                    duration: super::ci::secs_between(j.started_at, j.finished_at),
                });
            }
        }
    }
    Ok(out)
}

/// The default branch's open findings in each block, for who may see them (Developers and above).
async fn open_findings(state: &AppState, v: &Principal, p: &Project, shown: &ShownMap) -> ApiResult<Option<MapFindings>> {
    if !super::security::sees_findings(&project_role(state, v, p).await?) {
        return Ok(None);
    }
    let (counts, first) = tokio::try_join!(sdb::open_counts(&state.db, p.id), sdb::open_first(&state.db, p.id, FIRST_FINDINGS as i64))?;
    Ok(Some(findings_by_block(shown, counts, first)))
}

/// Each block's coverage, from the newest pipeline whose reports name its files, and the files
/// they name in no block alike.
async fn coverage_by_block(state: &AppState, p: &Project, shown: &ShownMap) -> ApiResult<Option<MapCoverage>> {
    let mut sources = cidb::coverage_sources(&state.db, p.id, &shown.map.commit, &shown.map.git_ref, shown.taken, REPORT_PIPELINES).await?;
    if sources.is_empty() {
        return Ok(None);
    }
    sources.truncate(newest_kept(sources.iter().map(|s| s.files)));
    let ids: Vec<i64> = sources.iter().map(|s| s.id).collect();
    let placed = Placed::new(shown, cidb::coverage_first_named(&state.db, &ids).await?);
    let (pipelines, paths) = placed.read(&ids);
    let mut by: HashMap<Option<&str>, (usize, i64, i64)> = HashMap::new();
    for c in cidb::coverage_counts(&state.db, &pipelines, &paths).await? {
        let Some(b) = placed.block(&c.path) else { continue };
        let n = by.entry(b).or_default();
        n.0 += 1;
        n.1 += c.lines;
        n.2 += c.covered;
    }
    let source = |b: Option<&str>| placed.from.get(&b).and_then(|n| sources.get(*n));
    let blocks = shown
        .map
        .blocks
        .iter()
        .filter_map(|b| {
            let (files, lines, covered) = by.remove(&Some(b.id.as_str()))?;
            let src = source(Some(b.id.as_str()))?;
            Some(BlockCoverage { block: b.id.clone(), pipeline_iid: src.iid, commit: src.sha.clone(), files, lines, covered })
        })
        .collect();
    let elsewhere = by.remove(&None).and_then(|(files, ..)| Some(CoverageElsewhere { pipeline_iid: source(None)?.iid, files }));
    Ok(Some(MapCoverage { blocks, elsewhere }))
}

/// Each block's tests, from the newest pipeline whose reports have tests in its files, and the
/// newest pipeline's in no block.
async fn tests_by_block(state: &AppState, p: &Project, shown: &ShownMap) -> ApiResult<Option<MapTests>> {
    let mut sources = cidb::test_sources(&state.db, p.id, &shown.map.commit, &shown.map.git_ref, shown.taken, REPORT_PIPELINES).await?;
    if sources.is_empty() {
        return Ok(None);
    }
    sources.truncate(newest_kept(sources.iter().map(|s| s.files)));
    let ids: Vec<i64> = sources.iter().map(|s| s.id).collect();
    let mut placed = Placed::new(shown, cidb::test_first_named(&state.db, &ids).await?);
    // those in no block are the newest pipeline's, with its tests whose file is not told
    placed.from.insert(None, 0);
    let (pipelines, paths) = placed.read(&ids);
    #[derive(Default)]
    struct Sum {
        total: i64,
        failed: i64,
        skipped: i64,
        jobs: HashSet<i64>,
        failures: Vec<BlockFailure>,
    }
    let mut by: HashMap<Option<&str>, Sum> = HashMap::new();
    let mut failing: HashSet<(i64, String, &str)> = HashSet::new();
    for c in cidb::test_counts(&state.db, &pipelines, &paths).await? {
        let Some(b) = placed.block(&c.path) else { continue };
        let n = by.entry(b).or_default();
        n.total += c.total;
        n.failed += c.failed;
        n.skipped += c.skipped;
        n.jobs.insert(c.build_id);
        if c.failed > 0
            && let Some(id) = b
        {
            failing.insert((c.pipeline_id, c.path, id));
        }
    }
    if !failing.is_empty() {
        let (pipelines, (paths, blocks)): (Vec<i64>, (Vec<String>, Vec<String>)) =
            failing.into_iter().map(|(pl, path, id)| (pl, (path, id.to_string()))).unzip();
        for f in cidb::test_failures(&state.db, &pipelines, &paths, &blocks, FIRST_FAILURES as i64).await? {
            let Some(n) = placed.block(&f.path).and_then(|b| by.get_mut(&b)) else { continue };
            let Ok(c) = serde_json::from_value::<crate::ci::reports::TestCase>(f.case) else { continue };
            n.failures.push(BlockFailure {
                job: f.job,
                classname: c.classname,
                name: c.name,
                status: c.status,
                message: c.message,
                output: c.output,
                path: f.path,
            });
        }
    }
    let source = |b: Option<&str>| placed.from.get(&b).and_then(|n| sources.get(*n));
    let blocks = shown
        .map
        .blocks
        .iter()
        .filter_map(|b| {
            let n = by.remove(&Some(b.id.as_str()))?;
            let src = source(Some(b.id.as_str()))?;
            Some(BlockTests {
                block: b.id.clone(),
                pipeline_iid: src.iid,
                commit: src.sha.clone(),
                total: n.total,
                failed: n.failed,
                skipped: n.skipped,
                jobs: n.jobs.len(),
                failures: n.failures,
            })
        })
        .collect();
    // the newest pipeline's tests in a file out of every block, and those whose file is not told
    let elsewhere = sources.first().and_then(|newest| {
        let tests = by.remove(&None).map_or(0, |n| n.total) + newest.unplaced;
        (tests > 0).then_some(TestsElsewhere { pipeline_iid: newest.iid, tests })
    });
    Ok(Some(MapTests { blocks, elsewhere }))
}

/// How many of the newest pipelines a map's blocks are read from, given what the reports of
/// each name (`files`, the newest first): while they name few enough files in all, the newest
/// one whatever it names.
fn newest_kept(files: impl Iterator<Item = i64>) -> usize {
    let mut named = 0;
    files
        .take_while(|n| {
            named += n;
            named <= REPORT_FILES
        })
        .count()
        .max(1)
}

/// The files the reports of a map's pipelines name, by block.
struct Placed<'a> {
    /// Each file: its block (none: in no block), and the first pipeline naming it.
    files: HashMap<String, (Option<&'a str>, usize)>,
    /// Each block's pipeline: the first naming any of its files.
    from: HashMap<Option<&'a str>, usize>,
}

impl<'a> Placed<'a> {
    /// From each file named and the first pipeline naming it (by its place among them).
    fn new(shown: &'a ShownMap, first: Vec<(String, usize)>) -> Self {
        let files: HashMap<String, (Option<&str>, usize)> = first
            .into_iter()
            .map(|(path, n)| {
                let b = shown.block_of(&path).map(|b| b.id.as_str());
                (path, (b, n))
            })
            .collect();
        let mut from: HashMap<Option<&str>, usize> = HashMap::new();
        for (b, n) in files.values() {
            let at = from.entry(*b).or_insert(*n);
            *at = (*at).min(*n);
        }
        Placed { files, from }
    }

    /// The files a block is read from, side by side with its pipeline (of `ids`, by their
    /// places): only those its pipeline names.
    fn read(&self, ids: &[i64]) -> (Vec<i64>, Vec<String>) {
        self.files
            .iter()
            .filter(|(_, (b, n))| self.from.get(b) == Some(n))
            .filter_map(|(path, (_, n))| Some((*ids.get(*n)?, path.clone())))
            .unzip()
    }

    /// A named file's block: none when it is in no block.
    fn block(&self, path: &str) -> Option<Option<&'a str>> {
        self.files.get(path).map(|(b, _)| *b)
    }
}

/// The open findings, added up by the block of the file each names.
fn findings_by_block(shown: &ShownMap, counts: Vec<(Option<String>, String, i64)>, first: Vec<sdb::OpenFinding>) -> MapFindings {
    let mut by: HashMap<&str, ([i64; SEVERITIES.len()], Vec<MapFinding>)> = HashMap::new();
    let mut elsewhere = 0;
    for (file, severity, n) in counts {
        match file.as_deref().and_then(|f| shown.block_of(f)) {
            Some(b) => {
                let rank = SEVERITIES.iter().position(|s| *s == severity).unwrap_or(SEVERITIES.len() - 1);
                by.entry(b.id.as_str()).or_default().0[rank] += n;
            }
            None => elsewhere += n,
        }
    }
    // most severe first, whatever the file: a block's first are the first of its files'
    for f in first {
        if let Some(b) = shown.block_of(&f.file)
            && let Some((_, named)) = by.get_mut(b.id.as_str())
            && named.len() < FIRST_FINDINGS
        {
            named.push(MapFinding { id: f.id, severity: f.severity, title: f.title, file: f.file });
        }
    }
    let blocks = shown
        .map
        .blocks
        .iter()
        .filter_map(|b| {
            let (counts, first) = by.remove(b.id.as_str())?;
            let severities = SEVERITIES
                .iter()
                .zip(counts)
                .filter(|(_, n)| *n > 0)
                .map(|(s, count)| SeverityCount { severity: s.to_string(), count })
                .collect();
            Some(BlockFindings { block: b.id.clone(), severities, first })
        })
        .collect();
    MapFindings { blocks, elsewhere }
}

/// What the commits of the default branch changed to the map, as the map jobs read it. Empty
/// until one has (the Smart View off, or no job of the default branch since it came).
#[derive(Serialize, ToSchema)]
pub struct MapHistory {
    /// The last commit read.
    pub head: Option<String>,
    /// Where it starts when it does not go back to the first commit: what came before is not told.
    pub start: Option<HistoryStart>,
    /// The commits that changed the map, oldest first. A revert and what it undid are left out.
    pub chapters: Vec<MapChapter>,
}

#[derive(Serialize, ToSchema)]
pub struct HistoryStart {
    pub commit: String,
    pub at: DateTime<Utc>,
}

/// A commit that changed the map, and what it changed.
#[derive(Serialize, ToSchema)]
pub struct MapChapter {
    /// The commit that made the changes.
    pub commit: String,
    /// The default branch's merge commit that brought them, when it was made on the branch merged.
    pub merge_commit: Option<String>,
    /// When they reached the default branch.
    pub at: DateTime<Utc>,
    /// The first line of the commit's message.
    pub title: String,
    pub author: ChapterAuthor,
    /// The merge request merged as the commit (squashed) or as its merge.
    pub merge_request: Option<ChapterMergeRequest>,
    pub changes: ChapterChanges,
}

#[derive(Serialize, ToSchema)]
pub struct ChapterAuthor {
    pub name: String,
    /// Their account, by their verified email.
    pub username: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ChapterMergeRequest {
    pub iid: i64,
    pub title: String,
    /// The start of its description: why it was made. None without one.
    pub description: Option<String>,
    /// Its comments, not the system's.
    pub comments: i64,
}

/// What a commit changed to the map. A block found again under another id is renamed rather
/// than removed and added; a role is a guess whose changes are not told, a kind's are.
#[derive(Serialize, ToSchema)]
pub struct ChapterChanges {
    pub blocks_added: Vec<ChapterBlock>,
    pub blocks_removed: Vec<ChapterBlock>,
    pub blocks_renamed: Vec<ChapterRename>,
    pub kinds_changed: Vec<ChapterKind>,
    pub links_added: Vec<MapLink>,
    pub links_removed: Vec<MapLink>,
}

/// A block as it was then: enough to draw it.
#[derive(Serialize, ToSchema, Clone)]
pub struct ChapterBlock {
    pub id: String,
    pub name: String,
    pub kind: MapKind,
    pub role: Option<MapRole>,
}

#[derive(Serialize, ToSchema, Clone)]
pub struct ChapterRename {
    pub from: ChapterBlock,
    pub to: ChapterBlock,
}

#[derive(Serialize, ToSchema)]
pub struct ChapterKind {
    pub id: String,
    pub from: MapKind,
    pub to: MapKind,
}

/// The history of the Smart View's map: what each commit of the default branch changed to it,
/// with the merge request that brought it, and who made it.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/history", responses((status = 200, body = MapHistory)), tag = "repository")]
pub async fn history(State(state): State<AppState>, Viewer(v): Viewer, Path(id): Path<String>) -> ApiResult<Json<MapHistory>> {
    let p = readable(&state, &v, &id).await?;
    let none = || Json(MapHistory { head: None, start: None, chapters: Vec::new() });
    if !svc::is_on(&state, p.id).await? {
        return Ok(none());
    }
    // the default branch's as it is now: another one's starts again at its next map
    let Some(h) = db::history(&state.db, p.id).await?.filter(|h| p.default_branch.as_deref() == Some(h.git_ref.as_str())) else {
        return Ok(none());
    };
    let told = told(db::chapters(&state.db, p.id).await?, |c| (&c.title, &c.changes));
    let mut mr_ids: Vec<i64> = told.iter().filter_map(|(c, _)| c.mr_id).collect();
    mr_ids.sort_unstable();
    mr_ids.dedup();
    let comments: HashMap<i64, i64> = mrdb::user_notes_counts(&state.db, &mr_ids).await?.into_iter().collect();
    let mut emails: Vec<String> = told.iter().map(|(c, _)| c.author_email.to_lowercase()).collect();
    emails.sort();
    emails.dedup();
    let accounts: HashMap<String, String> = usernames(&state, &emails).await.into_iter().collect();
    let chapters = told
        .into_iter()
        .map(|(c, ch)| MapChapter {
            author: ChapterAuthor { username: accounts.get(&c.author_email.to_lowercase()).cloned(), name: c.author_name },
            merge_request: c.mr_iid.zip(c.mr_title).map(|(iid, title)| ChapterMergeRequest {
                iid,
                title,
                description: c.mr_description.as_deref().and_then(excerpt),
                comments: c.mr_id.and_then(|id| comments.get(&id).copied()).unwrap_or(0),
            }),
            commit: c.sha,
            merge_commit: c.merge_sha,
            at: c.at,
            title: c.title,
            changes: chapter_changes(ch),
        })
        .collect();
    Ok(Json(MapHistory {
        head: Some(h.head),
        start: h.start_sha.zip(h.start_at).map(|(commit, at)| HistoryStart { commit, at }),
        chapters,
    }))
}

/// The chapters the history tells, each with what it changed (`of`: its title and its changes). One a
/// newer assay wrote, which this server does not read, is left out; so are one that changed only
/// contracts, which the map does not draw (a merged merge request tells them), and what was reverted.
pub(super) fn told<T>(chapters: Vec<T>, of: impl Fn(&T) -> (&str, &serde_json::Value)) -> Vec<(T, forgust_assay::Changes)> {
    let read = chapters.into_iter().filter_map(|c| forgust_assay::Changes::deserialize(of(&c).1).ok().map(|ch| (c, ch)));
    fold_reverts(read.filter(|(_, ch)| ch.changes_the_map()).collect(), |c| of(c).0)
}

/// Leaves out each revert (a commit named so) and what it undid: a change that came and went
/// tells nothing of the map. The revert of a revert stays, as what made the change.
fn fold_reverts<T>(chapters: Vec<(T, forgust_assay::Changes)>, title: impl Fn(&T) -> &str) -> Vec<(T, forgust_assay::Changes)> {
    let mut gone = vec![false; chapters.len()];
    for j in 0..chapters.len() {
        if !title(&chapters[j].0).starts_with("Revert \"") {
            continue;
        }
        if let Some(i) = (0..j).rev().find(|&i| !gone[i] && chapters[j].1.undoes(&chapters[i].1)) {
            gone[i] = true;
            gone[j] = true;
        }
    }
    chapters.into_iter().zip(gone).filter(|(_, g)| !g).map(|(c, _)| c).collect()
}

/// The start of a merge request's description, under its title: its first paragraph that is not a
/// heading nor a template's comment, on one line, cut on a word past 240 characters.
fn excerpt(text: &str) -> Option<String> {
    const MAX: usize = 240;
    // a template's comments say nothing, even those over several paragraphs
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(i) = rest.find("<!--") {
        plain.push_str(&rest[..i]);
        rest = rest[i..].find("-->").map_or("", |j| &rest[i + j + 3..]);
    }
    plain.push_str(rest);
    // a paragraph ends at a blank line, even one of spaces, or of a `\r` (GitHub's, imported)
    let mut lines = plain.lines().map(str::trim);
    let first = loop {
        let paragraph: Vec<&str> = lines.by_ref().skip_while(|l| l.is_empty()).take_while(|l| !l.is_empty()).collect();
        match paragraph.first() {
            None => return None,
            Some(l) if l.starts_with('#') => continue,
            Some(_) => break paragraph,
        }
    };
    let line = first.iter().flat_map(|l| l.split_whitespace()).collect::<Vec<_>>().join(" ");
    if line.chars().count() <= MAX {
        return Some(line);
    }
    let cut: String = line.chars().take(MAX).collect();
    let cut = cut.rsplit_once(' ').map_or(cut.as_str(), |(words, _)| words);
    Some(format!("{}…", cut.trim_end_matches([',', ';', ':', '.'])))
}

fn chapter_block(b: forgust_assay::BlockRef) -> ChapterBlock {
    ChapterBlock { id: b.id, name: b.name, kind: kind(b.kind), role: b.role.map(role) }
}

fn chapter_rename(r: forgust_assay::Renamed) -> ChapterRename {
    ChapterRename { from: chapter_block(r.from), to: chapter_block(r.to) }
}

pub(super) fn chapter_changes(c: forgust_assay::Changes) -> ChapterChanges {
    let block = chapter_block;
    ChapterChanges {
        blocks_added: c.blocks_added.into_iter().map(block).collect(),
        blocks_removed: c.blocks_removed.into_iter().map(block).collect(),
        blocks_renamed: c.blocks_renamed.into_iter().map(chapter_rename).collect(),
        kinds_changed: c.kinds_changed.into_iter().map(|k| ChapterKind { id: k.id, from: kind(k.from), to: kind(k.to) }).collect(),
        links_added: c.links_added.into_iter().map(map_link).collect(),
        links_removed: c.links_removed.into_iter().map(map_link).collect(),
    }
}

fn map_link(l: forgust_assay::Link) -> MapLink {
    MapLink { from: l.from, to: l.to, kind: link_kind(l.kind), inferred: l.certainty == forgust_assay::Certainty::Inferred, via: l.via }
}

/// A report read from a job, as the Smart View shows it: with the accounts of its people and
/// who reviewed each block's changes.
async fn present(state: &AppState, p: &Project, row: &db::Map, report: svc::report::Report, reviewed: bool) -> ShownMap {
    // assay wrote them, and read them itself: one that would not read leaves none out
    let excludes = forgust_assay::Patterns::new(&report.exclude)
        .or_else(|_| forgust_assay::Patterns::new::<&str>([]))
        .expect("no pattern is a valid set");
    let mut out = RepoMap {
        commit: row.sha.clone(),
        git_ref: row.git_ref.clone(),
        blocks: Vec::new(),
        links: Vec::new(),
        unassigned: 0,
        unassigned_sample: Vec::new(),
        warnings: Vec::new(),
        config_error: report.error,
        config_file: report.config_file,
        days: report.days,
        parts: None,
    };
    let Some(map) = report.map else {
        out.config_error.get_or_insert_with(|| "no map".to_string());
        return ShownMap::new(out, row, excludes, report.base);
    };
    let accounts = accounts(state, &map).await;
    let mut reviewed = if reviewed {
        let left_out = opted_out(state, &report.excluded).await;
        reviewers(state, p, &map, &excludes, report.days, &left_out).await
    } else {
        HashMap::new()
    };
    let files: HashSet<&str> = report.files.iter().map(String::as_str).collect();
    out.blocks = map
        .blocks
        .into_iter()
        .map(|b| {
            let reviewers = reviewed.remove(&b.id).unwrap_or_default();
            block(b, &accounts, reviewers, &files)
        })
        .collect();
    out.links = map.links.into_iter().map(map_link).collect();
    out.unassigned = map.unassigned.files;
    out.unassigned_sample = map.unassigned.sample;
    out.warnings = map.warnings;
    ShownMap::new(out, row, excludes, report.base)
}

/// The accounts of the people found, by verified email (lowercased). Best effort.
async fn accounts(state: &AppState, map: &forgust_assay::RepoMap) -> HashMap<String, String> {
    let mut emails: Vec<String> = map.blocks.iter().flat_map(|b| b.people.iter().map(|p| p.email.to_lowercase())).collect();
    emails.sort();
    emails.dedup();
    usernames(state, &emails).await.into_iter().collect()
}

/// The accounts of who opted out (assay.toml's `[people] exclude`, by the addresses the job
/// found them under), left out of the reviewers as assay leaves them out of the people. Best
/// effort.
async fn opted_out(state: &AppState, emails: &[String]) -> HashSet<String> {
    usernames(state, emails).await.into_iter().map(|(_, u)| u.to_lowercase()).collect()
}

/// (verified email, username) of the accounts under `emails`; none when they cannot be read.
async fn usernames(state: &AppState, emails: &[String]) -> Vec<(String, String)> {
    if emails.is_empty() {
        return Vec::new();
    }
    pdb::usernames_by_email(&state.db, emails).await.unwrap_or_else(|e| {
        tracing::warn!(error = %e, "the map's people not linked to their accounts");
        Vec::new()
    })
}

/// A merged merge request's latest version, and who reviewed it: username, name, when.
struct Reviewed {
    base: String,
    head: String,
    by: Vec<(String, String, DateTime<Utc>)>,
}

/// Someone's reviews of a block: how many, and the latest.
struct Tally {
    name: String,
    reviews: usize,
    last: DateTime<Utc>,
}

/// Who reviewed each block's changes, by its id: who took part in the merge requests merged within
/// the days of history (the latest `MAX_REVIEWED`) that changed its files (not those `excludes`
/// leave out of every block), but who opted out
/// (`left_out`). Best effort: a merge request whose changes cannot be read is left out.
async fn reviewers(
    state: &AppState,
    p: &Project,
    map: &forgust_assay::RepoMap,
    excludes: &forgust_assay::Patterns,
    days: u32,
    left_out: &HashSet<String>,
) -> HashMap<String, Vec<MapReviewer>> {
    // whatever assay.toml's days: never a date chrono cannot hold
    let since =
        chrono::Duration::try_days(i64::from(days)).and_then(|d| Utc::now().checked_sub_signed(d)).unwrap_or(DateTime::<Utc>::MIN_UTC);
    let rows = match mrdb::reviewed_since(&state.db, p.id, since, MAX_REVIEWED).await {
        Ok(rows) => rows,
        Err(e) => {
            tracing::warn!(error = %e, "the map's reviewers not read");
            return HashMap::new();
        }
    };
    // each merge request's latest version, and who reviewed it when
    let mut mrs: BTreeMap<i64, Reviewed> = BTreeMap::new();
    for r in rows.into_iter().filter(|r| !left_out.contains(&r.username.to_lowercase())) {
        mrs.entry(r.mr_id)
            .or_insert_with(|| Reviewed { base: r.base_sha, head: r.head_sha, by: Vec::new() })
            .by
            .push((r.username, r.name, r.at));
    }
    // the paths each changed, a few at a time (each read owns its ends: a stream's closure that
    // borrowed them would not be Send for every lifetime)
    let storage = &state.storage;
    let reads: Vec<_> = mrs
        .iter()
        .map(|(id, mr)| {
            let (id, base, head) = (*id, mr.base.clone(), mr.head.clone());
            async move { (id, storage.changed_paths(p.id, None, &base, &head).await.unwrap_or_default()) }
        })
        .collect();
    let changed: Vec<(i64, Vec<String>)> = stream::iter(reads).buffer_unordered(DIFFS_AT_ONCE).collect().await;
    // block → username → their reviews there
    let mut per: HashMap<String, HashMap<String, Tally>> = HashMap::new();
    for (id, paths) in changed {
        let blocks: HashSet<&str> =
            paths.iter().filter(|path| !excludes.matches(path)).filter_map(|path| map.block_of(path)).map(|b| b.id.as_str()).collect();
        for (username, name, at) in &mrs[&id].by {
            for b in &blocks {
                let e = per.entry(b.to_string()).or_default().entry(username.clone()).or_insert(Tally {
                    name: name.clone(),
                    reviews: 0,
                    last: *at,
                });
                e.reviews += 1;
                e.last = e.last.max(*at);
            }
        }
    }
    per.into_iter()
        .map(|(b, people)| {
            let mut list: Vec<MapReviewer> = people
                .into_iter()
                .map(|(username, t)| MapReviewer {
                    username,
                    name: t.name,
                    reviews: t.reviews,
                    last: t.last.format("%Y-%m-%d").to_string(),
                })
                .collect();
            list.sort_by(|a, b| b.reviews.cmp(&a.reviews).then_with(|| b.last.cmp(&a.last)).then_with(|| a.username.cmp(&b.username)));
            list.truncate(SHOWN_REVIEWERS);
            (b, list)
        })
        .collect()
}

/// `files`: its roots and manifests that are files, as the job saw them.
fn block(b: forgust_assay::Block, accounts: &HashMap<String, String>, reviewers: Vec<MapReviewer>, files: &HashSet<&str>) -> MapBlock {
    let paths = |list: Vec<String>| list.into_iter().map(|path| MapPath { dir: !files.contains(path.as_str()), path }).collect();
    MapBlock {
        id: b.id,
        name: b.name,
        description: b.description,
        kind: kind(b.kind),
        role: b.role.map(role),
        roots: paths(b.roots),
        manifests: paths(b.manifests),
        parent: b.parent,
        image: b.image,
        files: b.files,
        languages: b
            .languages
            .into_iter()
            .map(|l| MapLanguage { color: crate::languages::color_of(&l.name).map(str::to_string), name: l.name, files: l.files })
            .collect(),
        language: b.language,
        jobs: b.jobs,
        owners: b.owners,
        people: b
            .people
            .into_iter()
            .map(|p| MapPerson { username: accounts.get(&p.email.to_lowercase()).cloned(), name: p.name, commits: p.commits, last: p.last })
            .collect(),
        reviewers,
        bus_factor: b.bus_factor,
        configured: b.source == forgust_assay::Source::Configured,
    }
}

fn contract_how(h: forgust_assay::ContractHow) -> MapContractHow {
    match h {
        forgust_assay::ContractHow::Added => MapContractHow::Added,
        forgust_assay::ContractHow::Removed => MapContractHow::Removed,
        forgust_assay::ContractHow::Changed => MapContractHow::Changed,
    }
}

fn kind(k: forgust_assay::Kind) -> MapKind {
    match k {
        forgust_assay::Kind::Rust => MapKind::Rust,
        forgust_assay::Kind::Node => MapKind::Node,
        forgust_assay::Kind::Python => MapKind::Python,
        forgust_assay::Kind::Go => MapKind::Go,
        forgust_assay::Kind::Code => MapKind::Code,
        forgust_assay::Kind::Docker => MapKind::Docker,
        forgust_assay::Kind::Service => MapKind::Service,
        forgust_assay::Kind::Helm => MapKind::Helm,
        forgust_assay::Kind::Kubernetes => MapKind::Kubernetes,
        forgust_assay::Kind::Ansible => MapKind::Ansible,
        forgust_assay::Kind::Terraform => MapKind::Terraform,
        forgust_assay::Kind::Pulumi => MapKind::Pulumi,
        forgust_assay::Kind::Migrations => MapKind::Migrations,
        forgust_assay::Kind::Ci => MapKind::Ci,
        forgust_assay::Kind::Docs => MapKind::Docs,
        forgust_assay::Kind::Other => MapKind::Other,
    }
}

fn role(r: forgust_assay::Role) -> MapRole {
    match r {
        forgust_assay::Role::Web => MapRole::Web,
        forgust_assay::Role::Api => MapRole::Api,
        forgust_assay::Role::Cli => MapRole::Cli,
        forgust_assay::Role::Library => MapRole::Library,
        forgust_assay::Role::Database => MapRole::Database,
        forgust_assay::Role::Cache => MapRole::Cache,
        forgust_assay::Role::Queue => MapRole::Queue,
        forgust_assay::Role::Search => MapRole::Search,
        forgust_assay::Role::Storage => MapRole::Storage,
        forgust_assay::Role::Mail => MapRole::Mail,
    }
}

fn link_kind(k: forgust_assay::LinkKind) -> MapLinkKind {
    match k {
        forgust_assay::LinkKind::Uses => MapLinkKind::Uses,
        forgust_assay::LinkKind::Builds => MapLinkKind::Builds,
        forgust_assay::LinkKind::Runs => MapLinkKind::Runs,
        forgust_assay::LinkKind::DependsOn => MapLinkKind::DependsOn,
        forgust_assay::LinkKind::Connects => MapLinkKind::Connects,
        forgust_assay::LinkKind::Calls => MapLinkKind::Calls,
    }
}

// ------------------------------------------------------------ settings

#[derive(Serialize, ToSchema)]
pub struct SmartViewSettings {
    /// The instance lets projects turn the Smart View on.
    pub available: bool,
    pub enabled: bool,
}

#[derive(Deserialize, ToSchema)]
pub struct SmartViewSettingsBody {
    pub enabled: bool,
}

async fn settings_of(state: &AppState, project_id: i64) -> ApiResult<SmartViewSettings> {
    let c = svc::config(state).await.map_err(ApiError::Internal)?;
    let enabled = db::get(&state.db, project_id).await?.is_some_and(|s| s.enabled);
    Ok(SmartViewSettings { available: c.enabled, enabled })
}

/// The Smart View of the project (Maintainers).
#[utoipa::path(get, path = "/api/v1/projects/{id}/smart_view", responses((status = 200, body = SmartViewSettings)), tag = "smart_view")]
pub async fn get(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
) -> ApiResult<Json<SmartViewSettings>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    Ok(Json(settings_of(&state, p.id).await?))
}

/// Turn the Smart View on or off for the project. On: a job of Forgust's maps the default
/// branch now, then each new commit of it and of open merge requests. Off: its maps go.
#[utoipa::path(put, path = "/api/v1/projects/{id}/smart_view", request_body = SmartViewSettingsBody, responses((status = 200, body = SmartViewSettings)), tag = "smart_view")]
pub async fn set(
    State(state): State<AppState>,
    SignedIn(_, principal): SignedIn,
    Path(id): Path<String>,
    Json(body): Json<SmartViewSettingsBody>,
) -> ApiResult<Json<SmartViewSettings>> {
    let p = project_for(&state, &principal, &id, ProjectAction::Admin).await?;
    svc::configure(&state, &principal, &p, body.enabled).await?;
    Ok(Json(settings_of(&state, p.id).await?))
}

// ------------------------------------------------------------ admin

#[derive(Serialize, Deserialize, ToSchema)]
pub struct AdminSmartView {
    /// Whether projects may turn the Smart View on.
    pub enabled: bool,
    /// How long one commit's map may take before its process is stopped.
    pub timeout_secs: u64,
    /// The most memory that process may take, in MiB.
    pub memory_mb: u64,
}

#[derive(Serialize, ToSchema)]
pub struct AdminSmartViewStatus {
    pub settings: AdminSmartView,
    pub enabled_projects: i64,
}

async fn admin_status(state: &AppState) -> ApiResult<AdminSmartViewStatus> {
    let c = svc::config_of(state, db::instance(&state.db).await?);
    Ok(AdminSmartViewStatus {
        settings: AdminSmartView { enabled: c.enabled, timeout_secs: c.timeout_secs, memory_mb: c.memory_mb },
        enabled_projects: db::enabled_count(&state.db).await?,
    })
}

/// The Smart View on this instance: the settings in effect (the config file, then changes made here).
#[utoipa::path(get, path = "/api/v1/admin/smart_view", responses((status = 200, body = AdminSmartViewStatus)), tag = "smart_view")]
pub async fn admin_get(State(state): State<AppState>, Admin(..): Admin) -> ApiResult<Json<AdminSmartViewStatus>> {
    Ok(Json(admin_status(&state).await?))
}

/// Change the Smart View on this instance: whether projects may use it, and the time and memory one commit's map may take (administrators only).
#[utoipa::path(put, path = "/api/v1/admin/smart_view", request_body = AdminSmartView, responses((status = 200, body = AdminSmartViewStatus)), tag = "smart_view")]
pub async fn admin_set(
    State(state): State<AppState>,
    Admin(_, principal): Admin,
    Json(s): Json<AdminSmartView>,
) -> ApiResult<Json<AdminSmartViewStatus>> {
    if !(60..=7_200).contains(&s.timeout_secs) {
        return Err(ApiError::bad("the timeout is 1 minute to 2 hours"));
    }
    if !(256..=65_536).contains(&s.memory_mb) {
        return Err(ApiError::bad("the memory is 256 MiB to 64 GiB"));
    }
    let overrides = svc::Overrides { enabled: s.enabled, timeout_secs: s.timeout_secs, memory_mb: s.memory_mb };
    let saved = serde_json::to_value(&overrides).map_err(|e| ApiError::Internal(e.into()))?;
    db::set_instance(&state.db, &saved).await?;
    crate::services::audit(&state, &principal, "smart_view_instance_updated", None, saved, None).await;
    Ok(Json(admin_status(&state).await?))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// A package in its folder, and the CI jobs that run for it.
    pub fn a_block(id: &str, root: &str, jobs: &[&str]) -> MapBlock {
        let jobs = jobs.iter().map(|j| j.to_string()).collect();
        MapBlock { roots: vec![MapPath { path: root.to_string(), dir: true }], jobs, ..block(id, MapKind::Rust, root) }
    }

    /// A map of these blocks, as the pages read it.
    pub fn a_map(blocks: Vec<MapBlock>) -> ShownMap {
        map(blocks, Vec::new())
    }

    fn block(id: &str, kind: MapKind, manifest: &str) -> MapBlock {
        MapBlock {
            id: id.to_string(),
            name: id.to_string(),
            description: None,
            kind,
            role: None,
            roots: Vec::new(),
            manifests: vec![MapPath { path: manifest.to_string(), dir: false }],
            parent: None,
            image: None,
            files: 1,
            languages: Vec::new(),
            language: None,
            jobs: Vec::new(),
            owners: Vec::new(),
            people: Vec::new(),
            reviewers: Vec::new(),
            bus_factor: None,
            configured: false,
        }
    }

    fn link(from: &str, to: &str, via: &str) -> MapLink {
        MapLink { from: from.to_string(), to: to.to_string(), kind: MapLinkKind::Uses, inferred: false, via: via.to_string() }
    }

    fn map(blocks: Vec<MapBlock>, links: Vec<MapLink>) -> ShownMap {
        let row = db::Map {
            id: 1,
            project_id: 1,
            merge_request_id: None,
            git_ref: "main".to_string(),
            sha: "a".repeat(40),
            state: "ready".to_string(),
            error: None,
            created_at: Utc::now(),
            engine: forgust_assay::ENGINE,
        };
        let map = RepoMap {
            commit: String::new(),
            git_ref: String::new(),
            blocks,
            links,
            unassigned: 0,
            unassigned_sample: Vec::new(),
            warnings: Vec::new(),
            config_error: None,
            config_file: true,
            days: 365,
            parts: None,
        };
        ShownMap::new(map, &row, forgust_assay::Patterns::new(["vendor/"]).unwrap(), None)
    }

    #[test]
    fn a_path_is_in_the_block_of_its_deepest_root() {
        let at = |root: &str| a_block(root, root, &[]);
        let whole = a_map(vec![at("."), at("web"), at("web/packages/sdk"), at("web/Dockerfile")]);
        let of = |path: &str| whole.block_of(path).map(|b| b.id.as_str());
        assert_eq!(
            [of("web/src/app.ts"), of("web/packages"), of("web/packages/sdk/a.ts")],
            [Some("web"), Some("web"), Some("web/packages/sdk")]
        );
        assert_eq!([of("web/Dockerfile"), of("website/a.ts"), of(".")], [Some("web/Dockerfile"), Some("."), Some(".")]);
        assert_eq!([of("web/vendor/a.js"), of("vendor")], [None, None], "left out of every block");
        let parts = a_map(vec![at("web")]);
        assert!(parts.block_of("README.md").is_none() && parts.block_of(".").is_none());
    }

    /// A description's start: its first paragraph of words, on a line, cut on a word.
    #[test]
    fn a_description_starts_with_its_first_paragraph() {
        assert_eq!(excerpt(""), None);
        assert_eq!(excerpt("## Why\n\nReads the stock\nfrom the table.\n\nMore."), Some("Reads the stock from the table.".into()));
        assert_eq!(excerpt("<!-- the template -->\n\nA fix."), Some("A fix.".into()));
        assert_eq!(excerpt("## Summary\r\n\r\nReads the stock.\r\n\r\nMore."), Some("Reads the stock.".into()), "GitHub's line ends");
        assert_eq!(excerpt("<!-- Say why.\n\nAnd how. -->\n\nA fix."), Some("A fix.".into()), "a comment over paragraphs");
        assert_eq!(excerpt("## Why\n \nReads the stock."), Some("Reads the stock.".into()), "a blank line of spaces");
        let long = excerpt(&"word ".repeat(80)).unwrap();
        assert!(long.ends_with("word…") && long.chars().count() <= 241, "{long}");
    }

    /// A revert and what it undid tell nothing of the map; the revert of a revert is what made the
    /// change, and what undoes a change without being a revert is a change of its own.
    #[test]
    fn a_revert_and_what_it_undid_are_left_out() {
        let web = |added: bool| {
            let b = vec![forgust_assay::BlockRef { id: "web".into(), name: "web".into(), kind: forgust_assay::Kind::Node, role: None }];
            if added {
                forgust_assay::Changes { blocks_added: b, ..Default::default() }
            } else {
                forgust_assay::Changes { blocks_removed: b, ..Default::default() }
            }
        };
        let chapters = vec![
            ("a web app", web(true)),
            ("Revert \"a web app\"", web(false)),
            ("Revert \"Revert \"a web app\"\"", web(true)),
            ("drop the web app", web(false)),
        ];
        let kept: Vec<&str> = fold_reverts(chapters, |t: &&str| *t).into_iter().map(|(t, _)| t).collect();
        assert_eq!(kept, ["Revert \"Revert \"a web app\"\"", "drop the web app"]);
    }

    #[test]
    fn what_a_merge_request_changes_to_the_map() {
        let base = map(
            vec![
                block("web", MapKind::Node, "web/package.json"),
                block("old", MapKind::Rust, "old/Cargo.toml"),
                block("main-only", MapKind::Go, "x/go.mod"),
            ],
            vec![link("web", "old", "web/package.json")],
        );
        // the default branch moved on (`main-only`, `new-on-main`): none of that is the merge request's
        let mut lib = block("billing", MapKind::Rust, "billing/Cargo.toml");
        lib.role = Some(MapRole::Library);
        let head = map(
            vec![block("web", MapKind::Node, "web/package.json"), lib, block("db", MapKind::Node, "db/package.json")],
            vec![link("web", "billing", "web/package.json"), link("web", "db", "web/package.json"), link("x", "y", "x/go.mod")],
        );
        let changed = ["web/package.json", "billing/Cargo.toml", "billing/src/lib.rs", "old/Cargo.toml"].map(str::to_string);
        let c = map_changes(&base, &head, &changed);
        let ids = |bs: &[MapBlock]| bs.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&c.blocks_added), ["billing"], "db's manifest is not changed by it");
        assert_eq!(ids(&c.blocks_removed), ["old"], "main-only went on the default branch");
        let links = |ls: &[MapLink]| ls.iter().map(|l| format!("{}>{}", l.from, l.to)).collect::<Vec<_>>();
        assert_eq!(links(&c.links_added), ["web>billing", "web>db"]);
        assert_eq!(links(&c.links_removed), ["web>old"]);
        assert!(c.blocks_changed.is_empty());

        // an assay.toml that does not read leaves no map: no block went, nor comes back, for that
        let mut broken = map(Vec::new(), Vec::new());
        broken.map.config_error = Some("assay.toml: unknown field `rules`".into());
        for (from, to) in [(&base, &broken), (&broken, &head)] {
            let c = map_changes(from, to, &changed);
            assert_eq!((c.blocks_removed.len(), c.links_removed.len(), c.blocks_added.len(), c.links_added.len()), (0, 0, 0, 0));
        }
    }

    /// Code no manifest tells is the merge request's when it brings all of it: one more file in a
    /// folder the default branch has, or did not have yet, is no new block.
    #[test]
    fn a_folder_of_code_is_new_when_all_of_it_is() {
        let folder = |id: &str, files: usize| {
            let mut b = block(id, MapKind::Code, "");
            (b.manifests, b.roots, b.files) = (Vec::new(), vec![MapPath { path: id.to_string(), dir: true }], files);
            b
        };
        let base = map(vec![folder("gone", 1), folder("left", 2)], Vec::new());
        let head = map(vec![folder("mobile", 2), folder("app", 3)], Vec::new());
        let changed =
            ["mobile/a.swift", "mobile/b.swift", "app/one.java", "app/vendor/a.java", "app/vendor/b.java", "gone/a.php", "left/a.rb"]
                .map(str::to_string);
        let c = map_changes(&base, &head, &changed);
        let ids = |bs: &[MapBlock]| bs.iter().map(|b| b.id.clone()).collect::<Vec<_>>();
        assert_eq!(ids(&c.blocks_added), ["mobile"], "app was there, smaller");
        assert_eq!(ids(&c.blocks_removed), ["gone"]);
    }
}
