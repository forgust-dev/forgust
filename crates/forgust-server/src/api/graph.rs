//! The commits page: where a branch stands (its own line of commits, each with the merge request it
//! came by, what is released and deployed), and what is coming into it (the open merge requests and
//! the branches being worked on).

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use axum::Json;
use axum::extract::{Path, Query, State};
use chrono::{DateTime, Utc};
use forgust_db::environments::Running;
use forgust_db::merge_requests::{self as mrdb, MergeRequest};
use forgust_db::projects::Project;
use forgust_storage::{CommitInfo, Person, RefInfo, TrunkFilter};
use futures::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::folder_block::{of_file, stand_for};
use super::repo::{RefsQuery, TAGS, commit_of, page_refs, readable, tagged};
use super::smart_view::{ChapterChanges, MapBlock, MapKind, RepoMap, ShownMap, chapter_changes, kept_if_on, told as told_by_history};
use crate::auth::{ClientIp, Principal, Viewer, heavy_read_allowed};
use crate::error::{ApiError, ApiResult};
use crate::services::bot::labels::{is_breaking, title_type};
use crate::services::graph::{AT_ONCE, Ahead, Branch, Change, LINE, Line, MANY, Named, is_update, kept, squashed_beside};
use crate::services::mr::{MergeStatus, conflicts_between, merge_status};
use crate::services::reach::{self, ReachNext, Standing};
use crate::services::versions::{Tagged, Versions};
use crate::state::{AppState, ResponseCache};

const PER_PAGE: usize = 40;
/// The open merge requests shown first, and the most there are with those on them and those asked for.
const SHOWN: i64 = 5;
const LANES: usize = 12;
/// The branches without a merge request, and the days since their last commit.
const BRANCHES: usize = 3;
const RECENT_DAYS: i64 = 7;
/// The open merge requests compared two by two, and the pairs of them; those a single one is compared with.
const COMPARED: i64 = 20;
const PAIRS: usize = 60;
const OTHERS: i64 = 100;
/// The longest words looked for.
const WORDS: usize = 200;
/// The changes told of what a deployment or a release brings.
const TOLD: usize = 10;

// ------------------------------------------------------------------ the branch

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct GraphQuery {
    /// Branch, tag or commit; the default branch without one.
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    /// The commit to go on from: the `next` of the page before.
    from: Option<String>,
    /// Only what changes this block of the Smart View, by its id.
    block: Option<String>,
    /// Only the commits whose message has these words, a merge request (`!12`), or a commit by the start of its SHA.
    q: Option<String>,
    /// The commit the branch was at when it was last looked at: `unseen` tells those that came since.
    seen: Option<String>,
    /// Branch, tag or commit it is compared with: only the commits that one does not have. `against` then
    /// says how the two stand, in place of `ahead` and `environments`.
    not: Option<String>,
}

/// A page of a branch's own line of commits, newest first: a merge is one commit.
#[derive(Serialize, ToSchema)]
pub struct Graph {
    /// The commit the branch is at.
    pub head: String,
    /// Whether it is a branch (else a tag or a commit): what can be coming into it is told by `graph/open`.
    pub branch: bool,
    /// What `q` found when it names one thing (a merge request, a commit): the commits it is on the
    /// line, not those that say it. None: it is words, or nothing.
    pub named: Option<Named>,
    pub commits: Vec<GraphCommit>,
    /// `from` of the next page; none once the whole line was read. With `q` or `block`, a page that
    /// is not full and has one is a search that ran out of time there.
    pub next: Option<String>,
    /// The merge requests these commits came by.
    pub merge_requests: Vec<GraphMergeRequest>,
    /// The releases whose tag is on one of these commits.
    pub releases: Vec<GraphRelease>,
    /// The environments whose last successful deployment is of one of these commits.
    pub environments: Vec<GraphEnvironment>,
    /// What production, or without one the last release, does not have yet; none without either.
    pub ahead: Option<GraphAhead>,
    /// With `not`: how it stands beside that one.
    pub against: Option<GraphAgainst>,
}

#[derive(Serialize, ToSchema)]
pub struct GraphCommit {
    pub id: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub author: Person,
    pub committer: Person,
    /// The merge request it came by; all the commits a rebase put on the branch name theirs.
    pub merge_request: Option<i64>,
    /// Its message says that what uses it must change (a `!` before the title's colon, `BREAKING CHANGE:`).
    pub breaking: bool,
    /// Of a merge: how many commits it brought, other merges left out (1,000 at most).
    pub brought: Option<usize>,
    /// Whether production has it; none without one.
    pub in_production: Option<bool>,
    /// With `seen`: whether it came since; none when that commit is gone.
    pub unseen: Option<bool>,
}

impl GraphCommit {
    fn new(c: CommitInfo) -> GraphCommit {
        let breaking = is_breaking(&c.subject, &c.body);
        GraphCommit {
            id: c.id,
            parents: c.parents,
            subject: c.subject,
            author: c.author,
            committer: c.committer,
            merge_request: None,
            breaking,
            brought: None,
            in_production: None,
            unseen: None,
        }
    }
}

/// A merged merge request, as the history names it.
#[derive(Serialize, ToSchema)]
pub struct GraphMergeRequest {
    pub iid: i64,
    pub title: String,
    pub author_username: Option<String>,
    pub author_name: Option<String>,
    pub source_branch: String,
    pub merged_at: Option<DateTime<Utc>>,
    /// Its title says that what uses it must change.
    pub breaking: bool,
    /// A bot's (Renovate, Dependabot), that updates dependencies.
    pub update: bool,
    /// Of one that was squashed: how many commits it had, more than one. The branch does not have them,
    /// `merge_requests/{iid}/commits` does. None when they are on the branch, one by one or by a merge.
    pub commits_count: Option<i32>,
}

#[derive(Serialize, ToSchema)]
pub struct GraphRelease {
    pub tag: String,
    pub name: String,
    pub released_at: DateTime<Utc>,
    pub commit: String,
}

/// An environment, and its last deployment that went through.
#[derive(Clone, Serialize, ToSchema)]
pub struct GraphEnvironment {
    pub id: i64,
    pub name: String,
    /// production, staging, testing, development or other
    pub tier: String,
    pub commit: String,
    pub deployed_at: DateTime<Utc>,
}

impl From<Running> for GraphEnvironment {
    fn from(e: Running) -> Self {
        Self { id: e.id, name: e.name, tier: e.tier, commit: e.sha, deployed_at: e.deployed_at }
    }
}

/// What production, or the last release, does not have of a branch.
#[derive(Serialize, ToSchema)]
pub struct GraphAhead {
    /// The production environment, the furthest behind of several.
    pub environment: Option<GraphEnvironment>,
    /// The last release the branch has: without a production, what the rest is about.
    pub release: Option<GraphRelease>,
    /// When it was deployed, or released.
    pub since: DateTime<Utc>,
    /// The commits of the branch it does not have (20,000 at most).
    pub commits: usize,
    /// How many breaking changes are among them: a merge request is one.
    pub breaking: usize,
    /// With `block`: how many of them change it.
    pub in_block: Option<usize>,
}

/// How a branch, a tag or a commit stands beside the one it is compared with.
#[derive(Serialize, ToSchema)]
pub struct GraphAgainst {
    /// The commit that one is at.
    pub commit: String,
    /// Whether it is a branch (else a tag or a commit).
    pub branch: bool,
    /// The commits it does not have (20,000 at most), those of all the pages.
    pub commits: usize,
    /// How many breaking changes are among them: a merge request is one.
    pub breaking: usize,
    /// The commits of its own line this one does not have (20,000 at most): what the same comparison
    /// the other way round has.
    pub behind: usize,
    /// The newest commit of this one's line that both have; none when they share nothing.
    pub base: Option<String>,
    /// When that commit was made.
    pub base_at: Option<DateTime<Utc>>,
    /// The open merge request of this branch into that one.
    pub merge_request: Option<i64>,
}

/// A branch's own line of commits, 40 a page, each with the merge request it came by, what was
/// released and deployed of them, and how far production is behind. By words, by block of the
/// Smart View. With `not`, what another one does not have, and how the two stand.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph", params(GraphQuery), responses((status = 200, body = Graph)), tag = "repository")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<GraphQuery>,
) -> ApiResult<Json<Graph>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (name, head) = commit_of(&state, &p, q.git_ref.as_deref()).await?;
    let branch = Branch { state: &state, project: p.id, name: &name, head: &head };
    let from = match q.from.as_deref() {
        Some(f) if forgust_storage::is_valid_oid(f) => state.storage.resolve(p.id, f).await?.ok_or(ApiError::NotFound)?,
        Some(_) => return Err(ApiError::bad("from: a commit's whole SHA")),
        None => head.clone(),
    };
    let block = q.block.as_deref().filter(|b| !b.is_empty());
    let paths = match block {
        Some(b) => paths_of(&*kept_if_on(&state, &p, None).await?.ok_or(ApiError::NotFound)?, b).ok_or(ApiError::NotFound)?,
        None => TrunkFilter::default(),
    };
    let not = match q.not.as_deref().filter(|n| !n.is_empty()) {
        Some(n) => Some(commit_of(&state, &p, Some(n)).await?),
        None => None,
    };
    let words = q.q.as_deref().map(words).filter(|w| !w.is_empty());
    let line = async {
        let line = match words {
            Some(w) => match branch.named(&w, &paths).await? {
                Some((found, line)) => return Ok((line, Some(found))),
                None => branch.found(&from, &TrunkFilter { words: Some(w), ..paths.clone() }, PER_PAGE).await?,
            },
            None if !paths.is_empty() => branch.found(&from, &paths, PER_PAGE).await?,
            None => branch.line(&from, PER_PAGE).await?,
        };
        Ok((line, None))
    };
    // beside the commits, never in their place
    let ahead = async {
        if not.is_some() {
            return Ok(None);
        }
        let ahead = branch.ahead().await.unwrap_or_else(|e| {
            tracing::warn!(project_id = p.id, error = ?e, "what production has of a branch not read");
            None
        });
        let in_block = match &ahead {
            Some(a) if block.is_some() => branch.ahead_in(a, &paths).await.ok(),
            _ => None,
        };
        Ok(ahead.map(|a| (a, in_block)))
    };
    let unseen = async {
        let seen = q.seen.as_deref().filter(|s| forgust_storage::is_valid_oid(s))?;
        // it may be gone (the branch rewritten): nothing is said then
        Some(branch.without(Some(seen), &TrunkFilter::default()).await.ok()?.into_iter().collect::<HashSet<String>>())
    };
    let is_branch = async |name: &str| ApiResult::Ok(crate::services::edits::qualify(&state, p.id, name).await?.starts_with("refs/heads/"));
    let against = async {
        let Some((other, commit)) = &not else { return Ok(None) };
        let (stands, branch) = tokio::try_join!(branch.against(commit), is_branch(other))?;
        Ok(Some((other, commit, stands, branch)))
    };
    let ((mut line, named), ahead, branch_here, unseen, against) =
        tokio::try_join!(line, ahead, is_branch(&name), async { Ok(unseen.await) }, against)?;
    let against = match against {
        Some((other, commit, stands, branch)) => {
            line.within(&stands.commits);
            let merge_request = if branch_here && branch { mrdb::open_exists(&state.db, p.id, &name, other).await? } else { None };
            Some(GraphAgainst {
                commit: commit.clone(),
                branch,
                commits: stands.commits.len(),
                breaking: stands.breaking,
                behind: stands.behind,
                base_at: stands.base.as_ref().and_then(made_at),
                base: stands.base.map(|c| c.id),
                merge_request,
            })
        }
        None => None,
    };
    let mut squashed = branch.squashed(&line).await;
    let Line { mut commits, by, merged, next } = line;
    let ids: Vec<String> = commits.iter().map(|c| c.id.clone()).collect();
    let merges = commits.iter().filter(|c| c.parents.len() > 1).map(|c| (c.id.clone(), c.parents.clone())).collect();
    let (releases, running, brought, ()) = tokio::join!(
        releases_on(&state, &p, &ids),
        async {
            // a comparison says what differs, not where it runs
            if not.is_some() { Ok(Vec::new()) } else { forgust_db::environments::running(&state.db, p.id, &ids).await }
        },
        branch.brought(merges),
        crate::services::people::link_commits(&state, &mut commits)
    );
    let missing: Option<HashSet<&String>> =
        ahead.as_ref().filter(|(a, _)| a.environment.is_some()).map(|(a, _)| a.commits.iter().collect());
    let mut out = Vec::with_capacity(commits.len());
    for (c, by) in commits.into_iter().zip(by) {
        let (brought, in_production) = (brought.get(&c.id).copied(), missing.as_ref().map(|m| !m.contains(&c.id)));
        let unseen = unseen.as_ref().map(|u| u.contains(&c.id));
        squashed.extend(by.filter(|m| brought == Some(1) && squashed_beside(&merged[*m], &c)));
        out.push(GraphCommit { merge_request: by.map(|m| merged[m].iid), brought, in_production, unseen, ..GraphCommit::new(c) });
    }
    let here: HashSet<&String> = ids.iter().collect();
    Ok(Json(Graph {
        head,
        branch: branch_here,
        named,
        commits: out,
        next,
        merge_requests: merged
            .into_iter()
            .enumerate()
            .map(|(i, m)| GraphMergeRequest {
                breaking: is_breaking(&m.title, ""),
                update: is_update(&m.source_branch),
                commits_count: squashed.contains(&i).then_some(m.commits_count),
                iid: m.iid,
                title: m.title,
                author_username: m.author_username,
                author_name: m.author_name,
                source_branch: m.source_branch,
                merged_at: m.merged_at,
            })
            .collect(),
        releases: releases?,
        environments: running?.into_iter().filter(|e| here.contains(&e.sha)).map(Into::into).collect(),
        ahead: ahead.map(|(a, in_block)| told(a, in_block)),
        against,
    }))
}

fn told(a: Ahead, in_block: Option<usize>) -> GraphAhead {
    GraphAhead {
        environment: a.environment.map(Into::into),
        release: a.release.map(|(r, commit)| GraphRelease { tag: r.tag_name, name: r.name, released_at: r.released_at, commit }),
        since: a.since,
        commits: a.commits.len(),
        breaking: a.breaking,
        in_block,
    }
}

/// What one types, as git takes it: on one line, not too long.
fn words(q: &str) -> String {
    let clean: String = q.chars().map(|c| if c.is_control() { ' ' } else { c }).take(WORDS).collect();
    clean.trim().to_string()
}

/// The releases whose tag is on one of these commits.
async fn releases_on(state: &AppState, p: &Project, commits: &[String]) -> ApiResult<Vec<GraphRelease>> {
    // tags move: git is asked each time, but where nothing was released
    if forgust_db::releases::count(&state.db, p.id).await? == 0 {
        return Ok(Vec::new());
    }
    let tags: HashMap<String, String> = state.storage.tags_on(p.id, commits).await?.into_iter().collect();
    if tags.is_empty() {
        return Ok(Vec::new());
    }
    let releases = forgust_db::releases::for_tags(&state.db, p.id, &tags.keys().cloned().collect::<Vec<_>>()).await?;
    let on = |r: forgust_db::releases::Release| {
        Some(GraphRelease { commit: tags.get(&r.tag_name)?.clone(), tag: r.tag_name, name: r.name, released_at: r.released_at })
    };
    Ok(releases.into_iter().filter_map(on).collect())
}

// ------------------------------------------------------------------ its blocks

/// The files and folders of a block of the Smart View, without those of the blocks inside it; what
/// stands for it (the file of its image) with them, as a commit's row counts it. None: no such block,
/// or one without files of its own (a service).
fn paths_of(shown: &ShownMap, block: &str) -> Option<TrunkFilter> {
    let b = shown.map.blocks.iter().find(|b| b.id == block && !b.roots.is_empty())?;
    let stands = stand_for(&shown.map);
    let (its, others): (Vec<&MapBlock>, Vec<&MapBlock>) =
        shown.map.blocks.iter().partition(|o| o.id == b.id || stands.get(o.id.as_str()) == Some(&b.id.as_str()));
    let whole = b.roots.iter().any(|r| r.path == ".");
    let roots = |of: &[&MapBlock]| of.iter().flat_map(|o| &o.roots).map(|r| r.path.clone()).collect::<Vec<String>>();
    let only = if whole { Vec::new() } else { roots(&its) };
    let inside = |path: &str| whole || only.iter().any(|o| path.strip_prefix(o.as_str()).is_some_and(|rest| rest.starts_with('/')));
    let except = roots(&others).into_iter().filter(|path| path != "." && inside(path)).collect();
    Some(TrunkFilter { only, except, words: None })
}

#[derive(Deserialize)]
pub struct BlocksQuery {
    #[serde(default)]
    commits: String,
}

/// The blocks of the Smart View a branch's commits change.
#[derive(Serialize, ToSchema, Default)]
pub struct GraphBlocks {
    /// Those the history can be read for (`block`), by name: a project of one block has none.
    pub all: Vec<BlockChoice>,
    /// Those the commits asked about change.
    pub changed: Vec<ChangedBlock>,
    /// What those commits changed to the map itself, oldest first: a block or a link that came, went or
    /// was renamed. A merge has one for each commit it brought that did.
    pub map_changes: Vec<GraphMapChange>,
}

#[derive(Serialize, ToSchema)]
pub struct BlockChoice {
    pub id: String,
    pub name: String,
    pub kind: MapKind,
    /// Of code no manifest tells, its language.
    pub language: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct ChangedBlock {
    pub block: MapBlock,
    pub commits: Vec<BlockCommit>,
}

#[derive(Serialize, ToSchema)]
pub struct BlockCommit {
    pub sha: String,
    /// How many files of the block it changes.
    pub files: usize,
}

/// What a commit changed to the map, as the default branch's history tells it (`map/history`).
#[derive(Serialize, ToSchema)]
pub struct GraphMapChange {
    /// The commit asked about: this one, or the merge that brought it.
    pub commit: String,
    /// The commit that changed the map: `commit` of its chapter in that history.
    pub chapter: String,
    pub changes: ChapterChanges,
    /// What the blocks those changes name by their id are called: as the map has them now, else as the
    /// history last knew them.
    pub names: BTreeMap<String, String>,
}

/// The blocks of the Smart View these commits change (a merge as one change), what they changed to its
/// map, and the blocks there are to choose from. By the default branch's map; nothing while the Smart
/// View is off or has no map.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/blocks", params(("commits" = Option<String>, Query, description = "Whole SHAs, `,` between them: 200 at most")), responses((status = 200, body = GraphBlocks)), tag = "repository")]
pub async fn blocks(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<BlocksQuery>,
) -> ApiResult<Json<GraphBlocks>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let Some(shown) = kept_if_on(&state, &p, None).await? else { return Ok(Json(GraphBlocks::default())) };
    let choice = |b: &MapBlock| BlockChoice { id: b.id.clone(), name: called(b), kind: b.kind, language: b.language.clone() };
    let mut all: Vec<BlockChoice> = shown.map.blocks.iter().filter(|b| !b.roots.is_empty()).map(choice).collect();
    let commits: Vec<String> = q.commits.split(',').filter(|c| forgust_storage::is_valid_oid(c)).take(200).map(str::to_string).collect();
    let map_changes = map_changes(&state, &p, &shown.map, &commits);
    // one block alone: every commit changes it, which says nothing; what changed the map still does
    if all.len() < 2 {
        return Ok(Json(GraphBlocks { map_changes: map_changes.await?, ..GraphBlocks::default() }));
    }
    all.sort_by_key(|b| b.name.to_lowercase());
    let key = ResponseCache::key(p.id, "files-changed", &[&commits.join(",")]);
    let files = kept(&state, key, async { Ok(state.storage.files_changed(p.id, &commits).await?) });
    let (files, map_changes): (Vec<(String, Vec<String>)>, _) = tokio::try_join!(files, map_changes)?;
    let stands = stand_for(&shown.map);
    let mut changed: Vec<ChangedBlock> = Vec::new();
    let mut places: HashMap<&str, usize> = HashMap::new();
    for (sha, paths) in &files {
        let mut counts: Vec<(&MapBlock, usize)> = Vec::new();
        for b in paths.iter().filter_map(|path| of_file(&shown, &stands, path)) {
            match counts.iter_mut().find(|(x, _)| x.id == b.id) {
                Some((_, n)) => *n += 1,
                None => counts.push((b, 1)),
            }
        }
        for (b, files) in counts {
            let at = *places.entry(b.id.as_str()).or_insert_with(|| {
                changed.push(ChangedBlock { block: b.clone(), commits: Vec::new() });
                changed.len() - 1
            });
            changed[at].commits.push(BlockCommit { sha: sha.clone(), files });
        }
    }
    Ok(Json(GraphBlocks { all, changed, map_changes }))
}

/// A block's name; one whose name is only its path is called by its id, as on its own page.
fn called(b: &MapBlock) -> String {
    if b.roots.first().is_some_and(|r| r.path == b.name) { b.id.clone() } else { b.name.clone() }
}

/// What these commits changed to the map, as the default branch's history tells it: a chapter is a
/// commit's by its own sha, or by the merge that brought it.
async fn map_changes(state: &AppState, p: &Project, now: &RepoMap, commits: &[String]) -> ApiResult<Vec<GraphMapChange>> {
    let Some(main) = p.default_branch.as_deref().filter(|_| !commits.is_empty()) else { return Ok(Vec::new()) };
    let chapters = forgust_db::smart_view::chapters_with(&state.db, p.id, main, commits).await?;
    let told = told_by_history(chapters, |c| (&c.title, &c.changes));
    let mut names: HashMap<String, String> = HashMap::new();
    for (_, ch) in &told {
        let renamed = ch.blocks_renamed.iter().flat_map(|r| [&r.from, &r.to]);
        for b in ch.blocks_added.iter().chain(&ch.blocks_removed).chain(renamed) {
            names.insert(b.id.clone(), if b.name.contains('/') { b.id.clone() } else { b.name.clone() });
        }
    }
    names.extend(now.blocks.iter().map(|b| (b.id.clone(), called(b))));
    let of = |(c, ch): (forgust_db::smart_view::ChapterAlone, forgust_assay::Changes)| {
        let commit = [Some(&c.sha), c.merge_sha.as_ref()].into_iter().flatten().find(|sha| commits.contains(sha))?.clone();
        let links = ch.links_added.iter().chain(&ch.links_removed).flat_map(|l| [&l.from, &l.to]);
        let ids = links.chain(ch.blocks_added.iter().map(|b| &b.id)).chain(ch.kinds_changed.iter().map(|k| &k.id));
        let names = ids.filter_map(|id| Some((id.clone(), names.get(id)?.clone()))).collect();
        Some(GraphMapChange { commit, chapter: c.sha, names, changes: chapter_changes(ch) })
    };
    Ok(told.into_iter().filter_map(of).collect())
}

// ------------------------------------------------------------------ what it brings

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ChangesQuery {
    /// Branch, tag or commit that is deployed or released; the default branch without one.
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    /// Branch, tag or commit it takes the place of.
    not: String,
}

/// What a deployment or a release brings, change by change.
#[derive(Serialize, ToSchema)]
pub struct GraphChanges {
    /// The commits `ref` has and `not` does not (20,000 at most), a merge being one.
    pub commits: usize,
    /// Those `not` has and `ref` does not. With `commits` at 0, it goes back: `changes` and `updates` are what goes away.
    pub behind: usize,
    /// How many changes they make, a merge request being one however many its commits, a thousand commits read:
    /// those of `changes` and of `updates`, and the rest.
    pub total: usize,
    /// How many of them are breaking, updates of dependencies too.
    pub breaking: usize,
    /// The first ones to look at, ten at most: what breaks, then the features, the fixes and the rest, the newest first in each.
    pub changes: Vec<GraphChange>,
    /// The merge requests that update dependencies and break nothing, by number, the newest first: `changes` leaves them out.
    pub updates: Vec<i64>,
}

/// A merge request, or a commit pushed without one.
#[derive(Serialize, ToSchema)]
pub struct GraphChange {
    pub title: String,
    pub merge_request: Option<i64>,
    /// The newest commit it put on the branch.
    pub commit: String,
    pub breaking: bool,
}

impl From<Change> for GraphChange {
    fn from(c: Change) -> Self {
        Self { title: c.title, merge_request: c.merge_request, commit: c.commit, breaking: c.breaking }
    }
}

/// The first two of these changes, for a row that says the rest once it is opened: the updates of dependencies only where
/// there is nothing else.
pub fn first_two(told: Vec<Change>) -> Vec<GraphChange> {
    let (updates, others): (Vec<_>, Vec<_>) = told.into_iter().partition(|c| c.update && !c.breaking);
    others.into_iter().chain(updates).take(2).map(GraphChange::from).collect()
}

/// What changes where a branch, a tag or a commit takes the place of another one: what a deployment
/// or a release brings, or takes back.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/changes", params(ChangesQuery), responses((status = 200, body = GraphChanges)), tag = "repository")]
pub async fn changes(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<ChangesQuery>,
) -> ApiResult<Json<GraphChanges>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let ((name, head), (_, not)) = tokio::try_join!(commit_of(&state, &p, q.git_ref.as_deref()), commit_of(&state, &p, Some(&q.not)))?;
    let found = Branch { state: &state, project: p.id, name: &name, head: &head }.changes(&not).await?;
    let (total, breaking) = (found.told.len(), found.told.iter().filter(|c| c.breaking).count());
    let (updates, told): (Vec<_>, Vec<_>) = found.told.into_iter().partition(|c| c.update && !c.breaking);
    Ok(Json(GraphChanges {
        commits: found.commits,
        behind: found.behind,
        total,
        breaking,
        changes: told.into_iter().take(TOLD).map(GraphChange::from).collect(),
        updates: updates.into_iter().filter_map(|c| c.merge_request).collect(),
    }))
}

// ------------------------------------------------------------------ version after version

/// What a version brought.
#[derive(Serialize, ToSchema)]
pub struct GraphVersion {
    /// The tag; for what no version has yet, the default branch.
    pub name: String,
    /// The version it comes after, by its number. None for the first tag of the project, which has all there was.
    pub since: Option<String>,
    /// The commits it has and `since` has not (20,000 at most), a merge being one: as comparing the two counts them.
    pub commits: usize,
    /// What they change, by what their titles say (`feat: …`), a merge request being one change however many its commits,
    /// a thousand commits read: the features, the fixes (what makes it faster too), and the others.
    pub features: usize,
    pub fixes: usize,
    pub others: usize,
    /// How many of these changes are breaking.
    pub breaking: usize,
}

#[derive(Serialize, ToSchema)]
pub struct GraphVersions {
    /// The tags of this page that are versions, in its order; none for one that has nothing the version before has not.
    pub versions: Vec<GraphVersion>,
    /// What the default branch has and the last version (the `latest` tag) has not, nothing perhaps. Told with the first
    /// tags, not with a search; none for a repository of several packages, each with its own versions.
    pub next: Option<GraphVersion>,
}

/// What each version brought: of the tags `repository/tags` answers to the same question, a hundred at most.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/versions", params(RefsQuery), responses((status = 200, body = GraphVersions)), tag = "repository")]
pub async fn versions(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<RefsQuery>,
) -> ApiResult<Json<GraphVersions>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let refs = state.storage.refs(p.id, TAGS).await?;
    let tags = tagged(&refs);
    let versions = Versions::of(&tags);
    let oldest = tags.iter().min_by_key(|t| t.at).map(|t| t.commit.as_str());
    let (page, _) = page_refs(refs, TAGS, &q, true);
    let (branch, tip) = commit_of(&state, &p, None).await.unwrap_or_default();
    let brought = async |name: &str, commit: &str, since: Option<&Tagged>| {
        let here = Branch { state: &state, project: p.id, name: &branch, head: commit };
        let mut v = GraphVersion { name: name.to_string(), since: None, commits: 0, features: 0, fixes: 0, others: 0, breaking: 0 };
        let Some(before) = since else {
            v.commits = here.without(None, &TrunkFilter::default()).await?.len();
            return Ok::<_, ApiError>((v.commits < LINE).then_some(v));
        };
        let found = here.changes(&before.commit).await?;
        for c in &found.told {
            match title_type(&c.title).as_deref() {
                Some("feat") => v.features += 1,
                Some("fix" | "perf") => v.fixes += 1,
                _ => v.others += 1,
            }
            v.breaking += usize::from(c.breaking);
        }
        Ok(Some(GraphVersion { since: Some(before.name.clone()), commits: found.commits, ..v }))
    };
    let of_tag = async |r: RefInfo| {
        let (name, commit) = (r.name.strip_prefix(TAGS)?, r.commit?.id);
        let since = versions.before(name);
        if since.is_none() && (versions.get(name).is_none() || oldest != Some(commit.as_str())) {
            return None;
        }
        // one whose commits git no longer has costs its row, not the page; one that goes back, or stays
        // where it was, brought nothing
        brought(name, &commit, since).await.ok().flatten().filter(|v| v.commits > 0)
    };
    let next = async {
        let last = versions.newest().filter(|_| q.is_the_top() && !tip.is_empty())?;
        brought(&branch, &tip, Some(last)).await.ok().flatten()
    };
    let told = stream::iter(page.into_iter().map(of_tag)).buffered(AT_ONCE).filter_map(async |v| v).collect();
    let (versions, next) = tokio::join!(told, next);
    Ok(Json(GraphVersions { versions, next }))
}

// ------------------------------------------------------------------ what is coming

#[derive(Deserialize)]
pub struct OpenQuery {
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    #[serde(default)]
    also: String,
}

/// What is coming into a branch.
#[derive(Serialize, ToSchema)]
pub struct GraphOpen {
    /// The commit the branch is at.
    pub head: String,
    /// How many are open: those into it, and the ones stacked on those below.
    pub total: i64,
    /// Those of them updated last (five), those asked for (`also`), and the ones stacked on them.
    pub merge_requests: Vec<ComingMergeRequest>,
    /// The branches pushed lately without a merge request.
    pub branches: Vec<ComingBranch>,
}

/// An open merge request, as the tree draws it.
#[derive(Serialize, ToSchema)]
pub struct ComingMergeRequest {
    pub iid: i64,
    pub title: String,
    pub draft: bool,
    pub author_username: Option<String>,
    pub author_name: Option<String>,
    pub source_branch: String,
    pub target_branch: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub breaking: bool,
    /// The open merge request it is on, never in a circle: its line leaves that one's.
    pub on: Option<i64>,
    /// The commit of the branch its line leaves, else the one the merge request it is on leaves.
    pub base: Option<String>,
    /// When that commit was made: its place among commits it is not one of (`q`, `block`).
    pub base_at: Option<DateTime<Utc>>,
    /// How many commits of the branch it does not have.
    pub behind: usize,
    /// Its own commits, newest first: neither merges nor those of the one it is on (1,000 at most).
    pub commits: Vec<GraphCommit>,
    /// How many people approved it.
    pub approvals: usize,
    /// What its merge waits for; none when it could not be told.
    pub status: Option<MergeStatus>,
}

/// A branch somebody works on, without a merge request yet.
#[derive(Serialize, ToSchema)]
pub struct ComingBranch {
    pub name: String,
    /// The commit of the branch asked about that it left.
    pub base: Option<String>,
    /// When that commit was made.
    pub base_at: Option<DateTime<Utc>>,
    /// Its own commits, newest first, merges left out.
    pub commits: Vec<GraphCommit>,
}

/// What is coming into a branch: the open merge requests updated last, the ones stacked on them,
/// with where each leaves the branch, its own commits and what its merge waits for; and the
/// branches pushed in the last week without a merge request.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/open", params(("ref" = Option<String>, Query, description = "A branch; the default one without it"), ("also" = Option<String>, Query, description = "Merge requests to add, by number: `7,12`, ten at most")), responses((status = 200, body = GraphOpen)), tag = "repository")]
pub async fn open(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<OpenQuery>,
) -> ApiResult<Json<GraphOpen>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let (name, head) = branch_of(&state, &p, q.git_ref).await?;
    let branch = Branch { state: &state, project: p.id, name: &name, head: &head };
    let into = [name.clone()];
    let also: Vec<i64> = q.also.split(',').filter_map(|x| x.trim().parse().ok()).take(10).collect();
    let (mut mrs, total, asked, rules) = tokio::try_join!(
        mrdb::open_into(&state.db, p.id, &into, SHOWN),
        mrdb::count_open_into(&state.db, p.id, &name),
        mrdb::opened_by_iids(&state.db, p.id, &also),
        forgust_db::protected_branches::list(&state.db, p.id)
    )?;
    let known = |mrs: &[MergeRequest], m: &MergeRequest| mrs.iter().any(|x| x.id == m.id);
    for m in asked {
        if m.target_branch == name && !known(&mrs, &m) {
            mrs.push(m);
        }
    }
    // the layers of a stack, each on the branch of the one below; not what goes into a branch kept for
    // good (`develop`), which lands there whenever it is ready, nor this one on its way into another
    let is_kept = forgust_db::protected_branches::any_matching(&rules);
    let mut under = 0;
    while under < mrs.len() && mrs.len() < LANES {
        let below = mrs[under..].iter().filter(|m| m.stack_id.is_some() || !is_kept(&m.source_branch));
        let sources: Vec<String> = below.map(|m| m.source_branch.clone()).collect();
        under = mrs.len();
        for m in mrdb::open_into(&state.db, p.id, &sources, LANES as i64).await? {
            if mrs.len() < LANES && m.source_branch != name && !known(&mrs, &m) {
                mrs.push(m);
            }
        }
    }
    let total = total + mrs.iter().filter(|m| m.target_branch != name).count() as i64;
    let (merge_requests, branches) = tokio::join!(coming(&branch, &v, &p, mrs), working(&branch, &p, is_kept));
    // beside the merge requests, never in their place
    let branches = branches.unwrap_or_else(|e| {
        tracing::warn!(project_id = p.id, error = ?e, "the branches without a merge request not read");
        Vec::new()
    });
    Ok(Json(GraphOpen { merge_requests: merge_requests?, branches, head: head.clone(), total }))
}

/// A branch of the project (never a tag or a commit: nothing comes into them), and where it is.
async fn branch_of(state: &AppState, p: &Project, name: Option<String>) -> ApiResult<(String, String)> {
    let name = name.filter(|n| !n.is_empty()).or_else(|| p.default_branch.clone()).ok_or(ApiError::NotFound)?;
    if !forgust_storage::validate_rev(&name) {
        return Err(ApiError::NotFound);
    }
    let head = state.storage.resolve(p.id, &format!("refs/heads/{name}")).await?.ok_or(ApiError::NotFound)?;
    Ok((name, head))
}

fn made_at(c: &CommitInfo) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp(c.committer.time, 0)
}

/// The commits `tip` has that the branch does not, newest first.
async fn own_commits(branch: &Branch<'_>, tip: &str) -> ApiResult<Vec<CommitInfo>> {
    let key = ResponseCache::key(branch.project, "between", &[branch.head, tip]);
    kept(branch.state, key, async { Ok(branch.state.storage.log_between(branch.project, branch.head, tip, MANY).await?) }).await
}

async fn coming(branch: &Branch<'_>, v: &Principal, p: &Project, mrs: Vec<MergeRequest>) -> ApiResult<Vec<ComingMergeRequest>> {
    let state = branch.state;
    let ids: Vec<i64> = mrs.iter().map(|m| m.id).collect();
    let versions: HashMap<i64, mrdb::MrDiff> = mrdb::latest_diffs(&state.db, &ids).await?.into_iter().collect();
    let mut approvals: HashMap<i64, usize> = HashMap::new();
    for (id, _) in mrdb::approvers(&state.db, &ids).await? {
        *approvals.entry(id).or_default() += 1;
    }
    let names: HashMap<i64, String> = mrdb::author_names(&state.db, &ids).await?.into_iter().collect();
    // where each is, and all it has that the branch does not: nothing for one whose commits are gone
    let reads: Vec<_> = mrs
        .iter()
        .map(|m| {
            let version = versions.get(&m.id).map(|d| d.head_sha.clone());
            async move {
                let tip = state.storage.resolve(p.id, &format!("refs/heads/{}", m.source_branch)).await.ok().flatten().or(version);
                let commits = match &tip {
                    Some(tip) => own_commits(branch, tip).await.unwrap_or_default(),
                    None => Vec::new(),
                };
                (tip, commits)
            }
        })
        .collect();
    let read: Vec<(Option<String>, Vec<CommitInfo>)> = stream::iter(reads).buffered(AT_ONCE).collect().await;
    // the one each is on: its head is among its commits, else it is meant to go into that one's branch
    let below = |i: usize| {
        let head_of = |c: &CommitInfo| (0..mrs.len()).find(|j| *j != i && read[*j].0.as_ref() == Some(&c.id));
        let into = || mrs.iter().position(|x| x.id != mrs[i].id && x.source_branch == mrs[i].target_branch);
        read[i].1.iter().skip(1).find_map(head_of).or_else(into)
    };
    let below = straight((0..mrs.len()).map(below).collect());
    let mut out = Vec::with_capacity(mrs.len());
    for (i, m) in mrs.iter().enumerate() {
        let ((tip, commits), on) = (&read[i], below[i]);
        let theirs: HashSet<&str> = on.iter().flat_map(|j| &read[*j].1).map(|c| c.id.as_str()).collect();
        // its layer's commits start above what the one below was then, whatever became of it since
        let start = m.stack_base_sha.as_ref().filter(|_| on.is_some()).and_then(|b| commits.iter().position(|c| c.id == *b));
        let own: Vec<CommitInfo> = commits[..start.unwrap_or(commits.len())]
            .iter()
            .filter(|c| c.parents.len() < 2 && !theirs.contains(c.id.as_str()))
            .cloned()
            .collect();
        let oldest = own.last().map(|c| c.id.clone()).or_else(|| tip.clone());
        out.push((m, on.map(|j| mrs[j].iid), own, oldest, tip.clone()));
    }
    let reads: Vec<_> = out
        .into_iter()
        .map(|(m, on, mut own, oldest, tip)| {
            let approvals = approvals.get(&m.id).copied().unwrap_or(0);
            let author_name = names.get(&m.id).cloned();
            async move {
                let beside = async |c: Option<String>| match c {
                    Some(c) => branch.beside(&c).await.unwrap_or((0, None)),
                    None => (0, None),
                };
                let (status, (behind, _), (_, base), ()) = tokio::join!(
                    merge_status(state, v, p, m),
                    beside(tip),
                    beside(oldest),
                    crate::services::people::link_commits(state, &mut own)
                );
                let status = status
                    .inspect_err(|e| tracing::warn!(project_id = p.id, mr = m.iid, error = ?e, "what its merge waits for not read"))
                    .ok();
                ComingMergeRequest {
                    iid: m.iid,
                    title: m.title.clone(),
                    draft: m.draft,
                    author_username: m.author_username.clone(),
                    author_name,
                    source_branch: m.source_branch.clone(),
                    target_branch: m.target_branch.clone(),
                    created_at: m.created_at,
                    updated_at: m.updated_at,
                    breaking: is_breaking(&m.title, "") || own.iter().any(|c| is_breaking(&c.subject, &c.body)),
                    on,
                    base_at: base.as_ref().and_then(made_at),
                    base: base.map(|c| c.id),
                    behind,
                    commits: own.into_iter().map(GraphCommit::new).collect(),
                    approvals,
                    status,
                }
            }
        })
        .collect();
    Ok(stream::iter(reads).buffered(AT_ONCE).collect().await)
}

/// What each is on, without the circles two branches make when each is to go into the other: those are
/// on nothing.
fn straight(on: Vec<Option<usize>>) -> Vec<Option<usize>> {
    let back = |i: usize| std::iter::successors(on[i], |j| on[*j]).take(on.len()).any(|j| j == i);
    (0..on.len()).map(|i| on[i].filter(|_| !back(i))).collect()
}

/// The branches pushed lately without a merge request, the newest first: a push is not dated, its
/// last commit is.
async fn working(branch: &Branch<'_>, p: &Project, is_kept: impl Fn(&str) -> bool) -> ApiResult<Vec<ComingBranch>> {
    let state = branch.state;
    let since = Utc::now().timestamp() - RECENT_DAYS * 24 * 3600;
    let refs = state.storage.refs(p.id, "refs/heads/").await?;
    let recent: Vec<(String, String)> = refs
        .into_iter()
        .take_while(|r| r.commit.as_ref().is_some_and(|c| c.committed_at > since))
        .filter_map(|r| Some((r.name.strip_prefix("refs/heads/")?.to_string(), r.target)))
        .filter(|(name, sha)| name != branch.name && sha != branch.head && p.default_branch.as_deref() != Some(name))
        .take(50)
        .collect();
    let names: Vec<String> = recent.iter().map(|(name, _)| name.clone()).collect();
    let theirs = mrdb::from_branches(&state.db, p.id, &names).await?;
    // not one with a merge request, open or that took it as it is, nor one kept for good (a release's)
    let told = |name: &str, sha: &str| theirs.iter().any(|(b, open, head)| b == name && (*open || head.as_deref() == Some(sha)));
    let alone: Vec<(String, String)> = recent.into_iter().filter(|(name, sha)| !told(name, sha) && !is_kept(name)).collect();
    // none for one that is all in the branch, or whose commits are gone
    let read = async |(name, sha): (String, String)| {
        let mut own = own_commits(branch, &sha).await.ok()?;
        own.retain(|c| c.parents.len() < 2);
        let (_, base) = branch.beside(&own.last()?.id).await.ok()?;
        crate::services::people::link_commits(state, &mut own).await;
        let commits = own.into_iter().map(GraphCommit::new).collect();
        Some(ComingBranch { name, base_at: base.as_ref().and_then(made_at), base: base.map(|c| c.id), commits })
    };
    let read = stream::iter(alone.into_iter().map(read)).buffered(AT_ONCE);
    Ok(read.filter_map(async |b| b).take(BRANCHES).collect().await)
}

// ------------------------------------------------------------------ what clashes

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ConflictsQuery {
    /// A branch; the default one without it.
    #[serde(rename = "ref")]
    git_ref: Option<String>,
    /// Those of this merge request alone, into the branch it goes to, among the 100 updated last. Not with a
    /// bot's that updates dependencies: it rebases its own.
    merge_request: Option<i64>,
}

/// Two open merge requests of which only one can merge as it is.
#[derive(Serialize, ToSchema)]
pub struct GraphConflict {
    pub iids: [i64; 2],
    /// The files where they conflict.
    pub files: Vec<String>,
}

/// The open merge requests into a branch that conflict with one another, though each merges alone:
/// among the 20 updated last, two that change a same file and are not stacked.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/conflicts", params(ConflictsQuery), responses((status = 200, body = [GraphConflict])), tag = "repository")]
pub async fn conflicts(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<ConflictsQuery>,
) -> ApiResult<Json<Vec<GraphConflict>>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let one = match q.merge_request {
        Some(iid) => Some(mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?),
        None => None,
    };
    if one.as_ref().is_some_and(|m| m.state != "opened") {
        return Ok(Json(Vec::new()));
    }
    let (name, head) = branch_of(&state, &p, one.as_ref().map(|m| m.target_branch.clone()).or(q.git_ref)).await?;
    let branch = Branch { state: &state, project: p.id, name: &name, head: &head };
    let mut mrs = mrdb::open_tips(&state.db, p.id, &name, if one.is_some() { OTHERS } else { COMPARED }).await?;
    let asked = |iid: i64| one.as_ref().is_none_or(|m| m.iid == iid);
    if let Some(m) = &one {
        mrs.retain(|x| x.iid == m.iid || !is_update(&x.source_branch));
        if !mrs.iter().any(|x| x.iid == m.iid)
            && let Some(d) = mrdb::latest_diff(&state.db, m.id).await?
        {
            mrs.push(mrdb::OpenTip { iid: m.iid, source_branch: m.source_branch.clone(), base_sha: d.base_sha, head_sha: d.head_sha });
        }
    }
    // the files each changes; one whose commits are gone conflicts with nothing
    let files = async |m: &mrdb::OpenTip| {
        let key = ResponseCache::key(p.id, "paths-between", &[&m.base_sha, &m.head_sha]);
        let read = async { Ok(state.storage.changed_paths(p.id, None, &m.base_sha, &m.head_sha).await?) };
        let paths: Vec<String> = kept(&state, key, read).await.ok()?;
        Some((m.iid, m.head_sha.clone(), paths.into_iter().collect::<HashSet<_>>()))
    };
    let changed: Vec<_> = stream::iter(mrs.iter().map(files)).buffered(AT_ONCE).filter_map(async |c| c).collect().await;
    let meet: Vec<(usize, usize)> = (0..changed.len())
        .flat_map(|i| (i + 1..changed.len()).map(move |j| (i, j)))
        .filter(|(i, j)| (asked(changed[*i].0) || asked(changed[*j].0)) && !changed[*i].2.is_disjoint(&changed[*j].2))
        .collect();
    // each alone, of those that change a same file: its commits, unless it conflicts with the branch already
    let alone = async |i: usize| {
        let tip = &changed[i].1;
        let read = async {
            if !conflicts_between(&state, p.id, &head, tip).await?.is_empty() {
                return Ok(None);
            }
            Ok::<_, ApiError>(Some(own_commits(&branch, tip).await?.into_iter().map(|c| c.id).collect::<HashSet<_>>()))
        };
        Some((i, read.await.ok().flatten()?))
    };
    let near: BTreeSet<usize> = meet.iter().flat_map(|(i, j)| [*i, *j]).collect();
    let alone: HashMap<usize, HashSet<String>> =
        stream::iter(near.into_iter().map(alone)).buffered(AT_ONCE).filter_map(async |a| a).collect().await;
    let mut pairs = Vec::new();
    for (i, j) in meet {
        let (a, b) = if changed[i].0 < changed[j].0 { (i, j) } else { (j, i) };
        // stacked, the one under lands first
        if let (Some(x), Some(y)) = (alone.get(&a), alone.get(&b))
            && !x.contains(&changed[b].1)
            && !y.contains(&changed[a].1)
        {
            pairs.push(([changed[a].0, changed[b].0], changed[a].1.clone(), changed[b].1.clone()));
        }
    }
    pairs.truncate(PAIRS);
    let (state, project) = (&state, p.id);
    let together = pairs.into_iter().map(|(iids, a, b)| async move {
        let files = conflicts_between(state, project, &a, &b).await.unwrap_or_default();
        (!files.is_empty()).then_some(GraphConflict { iids, files })
    });
    Ok(Json(stream::iter(together).buffered(AT_ONCE).filter_map(async |c| c).collect().await))
}

// ------------------------------------------------------------------ how far a change got

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct ReachQuery {
    /// A commit; the one a merge request was merged as is also where its backports are.
    commit: Option<String>,
    /// Or a merge request, by the commit it was merged as.
    merge_request: Option<i64>,
}

/// How far a change got.
#[derive(Serialize, ToSchema)]
pub struct GraphReach {
    /// The default branch, the commit of its own line that brought it (itself, or the merge that did), and
    /// when. No commit when that branch does not have it (a backport, a hotfix): then only what has it is
    /// told, never where it is not yet.
    pub branch: String,
    pub commit: Option<String>,
    pub at: Option<DateTime<Utc>>,
    /// The first release that has it.
    pub release: Option<ReachRelease>,
    /// Whether the project releases: without one that has it, the next one will.
    pub releases: bool,
    /// Production, and where the default branch or a tag was deployed: production first, then the closest to it.
    pub environments: Vec<ReachEnvironment>,
}

#[derive(Serialize, ToSchema)]
pub struct ReachRelease {
    pub tag: String,
    pub name: String,
    pub released_at: DateTime<Utc>,
}

/// How a change stands in an environment.
#[derive(Serialize, ToSchema)]
pub struct ReachEnvironment {
    pub id: i64,
    pub name: String,
    pub tier: String,
    /// Whether what runs there has it.
    pub here: bool,
    /// Since when it has it, without a break; none when that is further back than its last thousand deployments.
    pub since: Option<DateTime<Utc>>,
    /// When something that does not have it took its place there. None where it never was.
    pub until: Option<DateTime<Utc>>,
    /// Where it is not: what became of the newest deployment there, when that one would bring it.
    pub next: Option<ReachNext>,
}

/// How far a change got: the first release that has it, and the environments that run it, since when.
/// Nothing for a merge request that is not merged, and for what neither the default branch nor any of
/// these has.
#[utoipa::path(get, path = "/api/v1/projects/{id}/repository/graph/reach", params(ReachQuery), responses((status = 200, body = Option<GraphReach>)), tag = "repository")]
pub async fn reach(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<ReachQuery>,
) -> ApiResult<Json<Option<GraphReach>>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = readable(&state, &v, &id).await?;
    let mr = match q.merge_request {
        Some(iid) => Some(mrdb::find(&state.db, p.id, iid).await?.ok_or(ApiError::NotFound)?),
        None => None,
    };
    let commit = match (&mr, &q.commit) {
        (Some(m), _) => m.merge_commit_sha.clone(),
        (None, Some(c)) => Some(state.storage.resolve(p.id, c).await?.ok_or(ApiError::NotFound)?),
        (None, None) => return Err(ApiError::BadRequest("a commit or a merge request is needed".into())),
    };
    let Some(commit) = commit else { return Ok(Json(None)) };
    let (name, head) = commit_of(&state, &p, None).await?;
    let here = Branch { state: &state, project: p.id, name: &name, head: &head }.holds(&commit).await?;
    // a fast-forward puts there a commit made before: the merge says when
    let merged = mr.as_ref().filter(|m| here.is_some() && m.target_branch == name).and_then(|m| m.merged_at);
    let at = match (&here, merged) {
        (Some(c), None) => state.storage.commit(p.id, c).await?.as_ref().and_then(made_at),
        _ => merged,
    };
    // it is where its backports are too (of what a rebase put there, the last commit alone is known as its merge request's)
    let by: Vec<String> = [&commit].into_iter().chain(&here).cloned().collect();
    let mut commits = forgust_db::bot::backported_as(&state.db, p.id, &by).await?;
    commits.push(commit);
    let mut far = reach::reach(&state, &p, &commits).await?;
    if here.is_none() {
        far.environments.retain(|e| matches!(e.standing, Standing::Here(_)));
        far.releases = far.release.is_some();
        if far.environments.is_empty() && !far.releases {
            return Ok(Json(None));
        }
    }
    let environments = far.environments.into_iter().map(|reach::Place { environment: e, standing, next }| {
        let (here, since, until) = match standing {
            Standing::Here(since) => (true, since, None),
            Standing::Until(until) => (false, None, Some(until)),
            Standing::NotYet => (false, None, None),
        };
        ReachEnvironment { id: e.id, name: e.name, tier: e.tier, here, since, until, next }
    });
    Ok(Json(Some(GraphReach {
        environments: environments.collect(),
        release: far.release.map(|r| ReachRelease { tag: r.tag_name, name: r.name, released_at: r.released_at }),
        releases: far.releases,
        branch: name,
        commit: here,
        at,
    })))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::folder_block::tests::shop;

    #[test]
    fn a_block_is_read_with_what_stands_for_it() {
        let shown = shop();
        let paths = |block: &str| paths_of(&shown, block).map(|f| (f.only.join(" "), f.except.join(" ")));
        let of = |only: &str, except: &str| Some((only.to_string(), except.to_string()));
        // its image's file is in its folder; the tables are another block's
        assert_eq!(paths("api"), of("crates/api crates/api/Dockerfile", "crates/api/migrations"));
        // the image's is elsewhere
        assert_eq!(paths("worker"), of("worker docker/worker.Dockerfile", ""));
        assert_eq!(paths("image-all"), of("docker/all.Dockerfile", ""));
        assert_eq!((paths("db"), paths("nowhere")), (None, None));
    }

    #[test]
    fn two_that_go_into_each_other_are_on_nothing() {
        // the first is on the second, and back; the third is on the first; the fourth is alone, the last on it
        assert_eq!(straight(vec![Some(1), Some(0), Some(0), None, Some(3)]), [None, None, Some(0), None, Some(3)]);
        assert_eq!(straight(vec![Some(1), Some(2), Some(0)]), [None; 3]);
    }

    #[test]
    fn what_one_types_is_one_line() {
        assert_eq!(words("  sign\nwebhooks\0 "), "sign webhooks");
        assert_eq!(words(&"é".repeat(300)).chars().count(), 200);
    }
}
