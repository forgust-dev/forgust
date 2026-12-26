//! The page of a folder: the block of the Smart View it is, or lies in, what that one needs, what
//! needs it, and what fails in it now.

use std::collections::{HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use serde::Serialize;
use utoipa::ToSchema;

use super::broken::{self, BrokenBlock};
use super::repo::readable;
use super::smart_view::{MapBlock, MapKind, MapLinkKind, PathQuery, RepoMap, ShownMap, kept_if_on};
use crate::auth::Viewer;
use crate::error::ApiResult;
use crate::state::AppState;

/// The blocks each list names at most.
const NEAR: usize = 8;

/// The block of the Smart View a folder is, or lies in.
#[derive(Serialize, ToSchema, Default)]
pub struct FolderBlock {
    /// None at the repository's top, in a folder of no block, in one that holds several, and while
    /// the Smart View is off or has no map.
    pub block: Option<MapBlock>,
    /// What fails in it now, on the default branch.
    pub broken: Option<BrokenBlock>,
    /// What it needs: the packages it uses, and what the service that runs it depends on.
    pub needs: NearBlocks,
    /// What needs it, the same way.
    pub used_by: NearBlocks,
}

/// Blocks a page names.
#[derive(Serialize, ToSchema, Default)]
pub struct NearBlocks {
    /// The first ones, in the map's order.
    pub blocks: Vec<MapBlock>,
    /// How many more than listed.
    pub more: usize,
}

/// The block of the Smart View a folder is, or lies in, by the default branch's map: whatever the
/// branch browsed, as a file's.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/map/folder", params(("path" = String, Query, description = "A folder")), responses((status = 200, body = FolderBlock)), tag = "repository")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<PathQuery>,
) -> ApiResult<Json<FolderBlock>> {
    let p = readable(&state, &v, &id).await?;
    let Some(shown) = kept_if_on(&state, &p, None).await? else { return Ok(Json(FolderBlock::default())) };
    let Some(b) = of_folder(&shown, q.path.trim_matches('/')) else { return Ok(Json(FolderBlock::default())) };
    // beside the block, never in its place: what cannot be read of it (a commit gone, git busy)
    let broken = broken::of_block(&state, &v, &p, &shown, b).await.unwrap_or_else(|e| {
        tracing::warn!(project_id = p.id, error = ?e, "what fails in a folder's block not read");
        None
    });
    let (needs, used_by) = around(&shown.map, b);
    Ok(Json(FolderBlock { block: Some(b.clone()), broken, needs, used_by }))
}

/// The block a folder's page is about: the one it is a root of, else the one it lies in, unless it
/// holds others. Never the whole repository's: each of its folders would say the same.
fn of_folder<'a>(shown: &'a ShownMap, path: &str) -> Option<&'a MapBlock> {
    let b = shown.block_of(path).filter(|b| !is_whole(b))?;
    if b.roots.iter().any(|r| r.path == path) {
        return Some(b);
    }
    // an image's file is among those it builds
    let others = shown.map.blocks.iter().filter(|o| o.id != b.id && o.kind != MapKind::Docker);
    let below = |root: &str| root.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'));
    if others.flat_map(|o| &o.roots).any(|r| below(&r.path)) { None } else { Some(b) }
}

/// The whole repository's block.
fn is_whole(b: &MapBlock) -> bool {
    b.roots.iter().any(|r| r.path == ".")
}

/// The blocks these files are in, for a page about something else: an image's file in the block it is
/// made of. Never the whole repository's: each file would say the same.
pub(super) fn of_files<'a>(shown: &'a ShownMap, paths: &[&str]) -> Vec<Option<&'a MapBlock>> {
    let stands = stand_for(&shown.map);
    paths.iter().map(|p| of_file(shown, &stands, p).filter(|b| !is_whole(b))).collect()
}

/// The block a file is in, `stands` ([`stand_for`]) said in place of it.
pub(super) fn of_file<'a>(shown: &'a ShownMap, stands: &HashMap<&str, &str>, path: &str) -> Option<&'a MapBlock> {
    let id = shown.block_of(path)?.id.as_str();
    let id = stands.get(id).copied().unwrap_or(id);
    shown.map.blocks.iter().find(|b| b.id == id)
}

/// Those that stand for another here: an image for the block it is made of (the one it lies in when
/// it builds it, else the only one it builds), a service for the one its image is.
pub(super) fn stand_for(map: &RepoMap) -> HashMap<&str, &str> {
    let mut links: HashMap<(&str, MapLinkKind), Vec<&str>> = HashMap::new();
    for l in map.links.iter().filter(|l| matches!(l.kind, MapLinkKind::Builds | MapLinkKind::Runs)) {
        links.entry((&l.from, l.kind)).or_default().push(&l.to);
    }
    let ends = |b: &MapBlock, kind: MapLinkKind| links.get(&(b.id.as_str(), kind)).cloned().unwrap_or_default();
    let mut out: HashMap<&str, &str> = HashMap::new();
    for b in map.blocks.iter().filter(|b| b.kind == MapKind::Docker) {
        let builds = ends(b, MapLinkKind::Builds);
        match (b.parent.as_deref().filter(|p| builds.contains(p)), &builds[..]) {
            (Some(one), _) | (None, &[one]) => out.insert(&b.id, one),
            _ => None,
        };
    }
    for b in map.blocks.iter().filter(|b| b.kind == MapKind::Service) {
        if let [image] = ends(b, MapLinkKind::Runs)[..]
            && let Some(one) = out.get(image).copied()
        {
            out.insert(&b.id, one);
        }
    }
    out
}

/// What a block needs, and what needs it.
fn around<'a>(map: &'a RepoMap, b: &MapBlock) -> (NearBlocks, NearBlocks) {
    let stands = stand_for(map);
    let of = |id: &'a str| stands.get(id).copied().unwrap_or(id);
    let (mut needs, mut used_by) = (HashSet::new(), HashSet::new());
    for l in &map.links {
        // what builds or runs a block is how it ships, not what it needs
        if matches!(l.kind, MapLinkKind::Builds | MapLinkKind::Runs) {
            continue;
        }
        let (from, to) = (of(&l.from), of(&l.to));
        if from == b.id && to != b.id {
            needs.insert(to);
        } else if to == b.id && from != b.id {
            used_by.insert(from);
        }
    }
    let near = |ids: &HashSet<&str>| {
        let mut blocks: Vec<MapBlock> = map.blocks.iter().filter(|b| ids.contains(b.id.as_str())).cloned().collect();
        let more = blocks.len().saturating_sub(NEAR);
        blocks.truncate(NEAR);
        NearBlocks { blocks, more }
    };
    (near(&needs), near(&used_by))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::api::smart_view::MapLink;
    use crate::api::smart_view::tests::{a_block, a_map};

    fn link(from: &str, kind: MapLinkKind, to: &str) -> MapLink {
        MapLink { from: from.to_string(), to: to.to_string(), kind, inferred: false, via: String::new() }
    }

    fn of_kind(kind: MapKind, parent: Option<&str>, b: MapBlock) -> MapBlock {
        MapBlock { kind, parent: parent.map(str::to_string), ..b }
    }

    /// An API and its library, a worker, each with its image and the service that runs it; a database;
    /// one image more, that ships both.
    pub(in crate::api) fn shop() -> ShownMap {
        let image = |id, root, parent| of_kind(MapKind::Docker, parent, a_block(id, root, &[]));
        let service = |id| MapBlock { roots: Vec::new(), ..of_kind(MapKind::Service, None, a_block(id, "", &[])) };
        let mut shown = a_map(vec![
            a_block("core", "crates/core", &[]),
            a_block("api", "crates/api", &[]),
            of_kind(MapKind::Migrations, Some("api"), a_block("schema", "crates/api/migrations", &[])),
            of_kind(MapKind::Go, None, a_block("worker", "worker", &[])),
            image("image-api", "crates/api/Dockerfile", Some("api")),
            image("image-worker", "docker/worker.Dockerfile", None),
            image("image-all", "docker/all.Dockerfile", None),
            service("web"),
            service("jobs"),
            service("db"),
        ]);
        use MapLinkKind::*;
        shown.map.links = vec![
            link("api", Uses, "core"),
            link("image-api", Builds, "api"),
            link("image-api", Builds, "core"),
            link("image-worker", Builds, "worker"),
            link("image-all", Builds, "api"),
            link("image-all", Builds, "worker"),
            link("web", Runs, "image-api"),
            link("web", DependsOn, "db"),
            link("web", Connects, "jobs"),
            link("jobs", Runs, "image-worker"),
            link("jobs", DependsOn, "db"),
        ];
        shown
    }

    #[test]
    fn a_folder_is_the_block_it_is_or_lies_in() {
        let shown = shop();
        let of = |path: &str| of_folder(&shown, path).map(|b| b.id.as_str());
        assert_eq!((of("crates/api"), of("crates/api/migrations")), (Some("api"), Some("schema")));
        assert_eq!(of("worker/orders"), Some("worker"));
        // one that holds several, one of none, and the top
        assert_eq!((of("crates"), of("docker"), of("docs"), of("")), (None, None, None, None));
        // a block that holds another is told at its root, and below it where it is alone
        let deeper = a_map(vec![a_block("app", "app", &[]), a_block("sdk", "app/packages/sdk", &[])]);
        let of = |path: &str| of_folder(&deeper, path).map(|b| b.id.as_str());
        assert_eq!((of("app"), of("app/packages"), of("app/src"), of("app/packages/sdk")), (Some("app"), None, Some("app"), Some("sdk")));
        // the whole repository's says nothing of its folders
        assert!(of_folder(&a_map(vec![a_block("app", ".", &[])]), "src").is_none());
    }

    #[test]
    fn a_file_is_told_with_its_block_an_image_s_with_what_it_is_made_of() {
        let shown = shop();
        let paths = ["crates/api/src/main.rs", "crates/api/Dockerfile", "docker/worker.Dockerfile", "docker/all.Dockerfile", "compose.yml"];
        let ids: Vec<Option<&str>> = of_files(&shown, &paths).into_iter().map(|b| b.map(|b| b.id.as_str())).collect();
        assert_eq!(ids, [Some("api"), Some("api"), Some("worker"), Some("image-all"), None]);
        assert!(of_files(&a_map(vec![a_block("app", ".", &[])]), &["src/main.rs"])[0].is_none());
    }

    #[test]
    fn a_block_needs_what_its_service_does() {
        let shown = shop();
        let near = |id: &str| {
            let b = shown.map.blocks.iter().find(|b| b.id == id).unwrap();
            let (needs, used_by) = around(&shown.map, b);
            let ids = |n: NearBlocks| n.blocks.into_iter().map(|b| b.id).collect::<Vec<_>>().join(" ");
            (ids(needs), ids(used_by))
        };
        // by itself and by the service its image runs as, which the other service is named for
        assert_eq!(near("api"), ("core worker db".to_string(), String::new()));
        assert_eq!(near("worker"), ("db".to_string(), "api".to_string()));
        assert_eq!(near("core"), (String::new(), "api".to_string()));
        assert_eq!(near("db"), (String::new(), "api worker".to_string()));
    }
}
