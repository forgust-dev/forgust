//! The merge requests' list: what each open one changes to the blocks of the Smart View, as its own
//! page tells it.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::merge_requests::{self as mrdb, MergeRequest, MrDiff};
use forgust_db::projects::Project;
use forgust_db::smart_view::{self as db, Map};
use futures::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::repo::readable;
use super::smart_view::{MapBlock, MrBlocks, RepoMap, ShownMap, changed_blocks, light, whole};
use crate::auth::Viewer;
use crate::error::{ApiError, ApiResult};
use crate::services::smart_view as svc;
use crate::state::AppState;

/// The merge requests asked about at once, a page of the list, and how many are read together.
const ASKED: usize = 100;
const AT_ONCE: usize = 8;

/// What an open merge request changes to the blocks of the Smart View.
#[derive(Serialize, ToSchema)]
pub struct MrLine {
    pub iid: i64,
    /// Who approved it, by username: what may break is checked once somebody who knows it did.
    pub approved_by: Vec<String>,
    /// As its own page tells them, but for who could review it.
    pub blocks: MrBlocks,
    /// The blocks its changes only name: who reads a contract or runs a migration it does not
    /// change too.
    pub others: Vec<MapBlock>,
}

/// What is kept of one ([`crate::state::SmartViewLines`]).
pub struct Told {
    blocks: MrBlocks,
    others: Vec<MapBlock>,
    /// Its length as JSON, about the room it takes in memory.
    pub size: u32,
}

impl Told {
    /// Whether there is a line to write of it: the blocks it changes, or the map it breaks.
    fn says_something(&self) -> bool {
        let b = &self.blocks;
        !b.blocks.is_empty() || b.changes.is_some() || b.config_error.is_some()
    }
}

#[derive(Deserialize)]
pub struct LinesQuery {
    iids: String,
}

/// What these merge requests change to the blocks of the Smart View, for their lines in the list:
/// the open ones that change some. Empty when it is off, or has no map yet.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests_blocks", params(("iids" = String, Query, description = "`3,7,12`: a hundred at most")), responses((status = 200, body = [MrLine])), tag = "merge_requests")]
pub async fn show(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    Path(id): Path<String>,
    Query(q): Query<LinesQuery>,
) -> ApiResult<Json<Vec<MrLine>>> {
    let p = readable(&state, &v, &id).await?;
    let iids: Vec<i64> = q.iids.split(',').filter_map(|x| x.trim().parse().ok()).take(ASKED).collect();
    if iids.is_empty() || !svc::is_on(&state, p.id).await? {
        return Ok(Json(Vec::new()));
    }
    let mrs = mrdb::opened_by_iids(&state.db, p.id, &iids).await?;
    let ids: Vec<i64> = mrs.iter().map(|m| m.id).collect();
    let (diffs, maps, approvers) = tokio::try_join!(
        mrdb::latest_diffs(&state.db, &ids),
        db::latest_ready_of(&state.db, p.id, &ids),
        mrdb::approvers(&state.db, &ids)
    )?;
    let diffs: HashMap<i64, MrDiff> = diffs.into_iter().collect();
    let maps: HashMap<Option<i64>, Map> = maps.into_iter().map(|m| (m.merge_request_id, m)).collect();
    let mut approved_by: HashMap<i64, Vec<String>> = HashMap::new();
    for (mr, username) in approvers {
        approved_by.entry(mr).or_default().push(username);
    }
    let (state, p) = (&state, &p);
    let reads: Vec<_> = mrs
        .iter()
        .filter_map(|m| Some((m, diffs.get(&m.id)?)))
        .map(|(m, diff)| {
            let (own, base) = (maps.get(&Some(m.id)), maps.get(&None));
            async move { (m, told(state, p, m, diff, own, base).await) }
        })
        .collect();
    let read: Vec<_> = stream::iter(reads).buffered(AT_ONCE).collect().await;
    let mut lines = Vec::new();
    for (m, told) in read {
        let told = match told {
            Ok(Some(t)) if t.says_something() => t,
            Ok(_) => continue,
            // one that cannot be read (its base gone) is one line less: its own page says why
            Err(e) => {
                tracing::warn!(project = p.id, mr = m.iid, error = ?e, "the blocks it changes could not be read");
                continue;
            }
        };
        lines.push(MrLine {
            iid: m.iid,
            approved_by: approved_by.remove(&m.id).unwrap_or_default(),
            blocks: told.blocks.clone(),
            others: told.others.clone(),
        });
    }
    Ok(Json(lines))
}

/// What one changes, by its `own` map (the default branch's until a job mapped its head): the one in
/// memory, else read, once for those who ask at the same time. None without a map.
async fn told(
    state: &AppState,
    p: &Project,
    mr: &MergeRequest,
    diff: &MrDiff,
    own: Option<&Map>,
    base: Option<&Map>,
) -> ApiResult<Option<Arc<Told>>> {
    if own.is_none() && base.is_none() {
        return Ok(None);
    }
    let key = (diff.id, [own, base].map(|m| m.map(|m| (m.id, m.engine))));
    let read = async {
        let base = match base {
            Some(row) => Some(whole(state, p, row).await?),
            None => None,
        };
        let own = match own {
            Some(row) => light(state, p, row).await?,
            None => None,
        };
        let map = own.as_deref().or(base.as_deref()).ok_or_else(|| anyhow::anyhow!("its map went while it was read"))?;
        let mut blocks = changed_blocks(state, p, mr, diff, map, base.as_deref()).await?;
        let mut others = named(&blocks, map, base.as_deref());
        // who reviewed a block's changes is read with the default branch's map alone
        if let Some(base) = &base {
            let its = blocks.blocks.iter_mut().map(|b| &mut b.block).chain(blocks.readers.iter_mut().map(|r| &mut r.block));
            its.chain(&mut others).for_each(|b| reviewed(b, &base.map));
        }
        let size = serde_json::to_vec(&(&blocks, &others))?.len();
        anyhow::Ok(Arc::new(Told { blocks, others, size: u32::try_from(size).unwrap_or(u32::MAX) }))
    };
    let told = state.smart_view_lines.try_get_with(key, read).await;
    told.map(Some).map_err(|e| ApiError::Internal(anyhow::anyhow!("{e:#}")))
}

fn reviewed(b: &mut MapBlock, base: &RepoMap) {
    if let Some(known) = base.blocks.iter().find(|x| x.id == b.id) {
        b.reviewers = known.reviewers.clone();
    }
}

/// The blocks that read a contract or run a migration it changes, described nowhere else in its
/// answer.
fn named(of: &MrBlocks, map: &ShownMap, base: Option<&ShownMap>) -> Vec<MapBlock> {
    let Some(c) = &of.changes else { return Vec::new() };
    let mut seen: HashSet<&str> =
        of.blocks.iter().map(|b| &b.block).chain(of.readers.iter().map(|r| &r.block)).map(|b| b.id.as_str()).collect();
    let ids = c.contracts.iter().flat_map(|k| &k.readers).chain(c.migrations.iter().flat_map(|m| &m.readers));
    let at = |id: &str| map.map.blocks.iter().chain(base.iter().flat_map(|b| &b.map.blocks)).find(|b| b.id == id).cloned();
    ids.filter(|id| seen.insert(id)).filter_map(|id| at(id)).collect()
}
