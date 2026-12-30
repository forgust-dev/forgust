//! A project's open merge requests and issues by whose turn it is, and the board of its issues.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, Query, State};
use forgust_db::issues::{self as idb, OneIssue};
use forgust_db::merge_requests::{self as mrdb, PeopleFilter};
use forgust_db::people::UserBrief;
use forgust_db::projects::Project;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use super::issues::IssueDto;
use super::mr::MrListItem;
use super::project_for;
use crate::auth::authz::{ProjectAction, allows, project_role};
use crate::auth::{ClientIp, Principal, Viewer, heavy_read_allowed};
use crate::error::ApiResult;
use crate::services::issue_turns::{self, Closings, Column, IssueBranch, Until};
use crate::services::turns::{Group, Sorted, Turn};
use crate::state::AppState;

/// How many rows of each group come at first; `group=` has all of its own.
const FIRST_OF_GROUP: usize = 10;
/// The open merge requests, or issues, that are sorted: past that, the ones updated last.
const OPEN: i64 = 20_000;
/// How many cards a column of the board has at first, and at most.
const CARDS: usize = 20;
const CARDS_MAX: usize = 100;

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct TurnsQuery {
    /// Part of the title (or of a merge request's branch), or the number.
    #[serde(default)]
    search: String,
    /// A label's name.
    label: Option<String>,
    /// A milestone's title, `None` (none set) or `Any`.
    milestone: Option<String>,
    /// The rows of this group a page at a time, in place of its first ten.
    group: Option<Group>,
    /// Page of `group`, from 1.
    #[serde(default = "one")]
    page: i64,
    /// At most 100; 20 by default.
    #[serde(default = "per")]
    per_page: i64,
}

fn one() -> i64 {
    1
}
fn per() -> i64 {
    20
}

impl TurnsQuery {
    fn label(&self) -> Option<&str> {
        self.label.as_deref().map(str::trim).filter(|l| !l.is_empty())
    }

    /// The rows of a group that come: the page asked for, or its first ten. What left the group on screen from there (an
    /// issue taken, a review asked for) is so among the first of the one it went to.
    fn rows<'a>(&self, g: Group, all: &'a [i64]) -> &'a [i64] {
        if self.group != Some(g) {
            return &all[..all.len().min(FIRST_OF_GROUP)];
        }
        let (limit, offset) = super::page_window(self.page, self.per_page);
        let from = all.len().min(offset as usize);
        &all[from..all.len().min(from + limit as usize)]
    }
}

// ------------------------------------------------------------------ merge requests

/// An open merge request, and whose turn it is.
#[derive(Serialize, ToSchema)]
pub struct MrOfTurn {
    #[serde(flatten)]
    pub item: MrListItem,
    pub turn: Turn,
}

/// A group of merge requests: how many there are, and the ones asked for.
#[derive(Default, Serialize, ToSchema)]
pub struct MrsOfTurn {
    pub total: usize,
    pub merge_requests: Vec<MrOfTurn>,
}

/// A project's open merge requests, each in one group, the last updated first.
#[derive(Serialize, ToSchema)]
pub struct MrTurns {
    /// What waits for the viewer: a review they were asked for, one of theirs to correct or to merge.
    pub yours: MrsOfTurn,
    /// What waits for somebody else, or for something that ends by itself.
    pub others: MrsOfTurn,
    /// What nobody follows: opened by a bot, or by somebody who left, with no one assigned nor reviewing.
    pub nobody: MrsOfTurn,
    pub drafts: MrsOfTurn,
}

/// The open merge requests by whose turn it is: the ones that wait for the viewer, for others, for nobody, and the drafts (the first ten of each; `group` has all of one, page by page), each with what is left to do next.
#[utoipa::path(get, path = "/api/v1/projects/{id}/merge_requests_by_turn", params(TurnsQuery), responses((status = 200, body = MrTurns)), tag = "merge_requests")]
pub async fn merge_requests(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<TurnsQuery>,
) -> ApiResult<Json<MrTurns>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = project_for(&state, &v, &id, ProjectAction::ReadCode).await?;
    let milestone_id = crate::services::milestones::filter(&state, p.id, q.milestone.as_deref()).await?;
    let people = PeopleFilter { milestone_id, label: q.label(), ..PeopleFilter::default() };
    let open = mrdb::open_ones(&state.db, p.id, &q.search, people, None, OPEN).await?;
    let mut sorted = Sorted::of(&state, &v, &p, &open).await?;

    let groups = [Group::Yours, Group::Others, Group::Nobody, Group::Drafts].map(|g| {
        let all = sorted.group(g);
        (all.len(), q.rows(g, all).to_vec())
    });
    let ids: Vec<i64> = groups.iter().flat_map(|(_, ids)| ids).copied().collect();
    sorted.tell(&ids).await?;
    let list = mrdb::opened_by_ids(&state.db, &ids).await?;
    let mut rows: HashMap<i64, MrListItem> = super::mr::items(&state, list).await?.into_iter().map(|m| (m.merge_request.id, m)).collect();
    let [yours, others, nobody, drafts] = groups.map(|(total, ids)| MrsOfTurn {
        total,
        // merged or closed since they were sorted, it has neither
        merge_requests: ids.iter().filter_map(|id| Some(MrOfTurn { item: rows.remove(id)?, turn: sorted.turn(*id)?.clone() })).collect(),
    });
    Ok(Json(MrTurns { yours, others, nobody, drafts }))
}

// ------------------------------------------------------------------ issues

/// The open merge request that closes an issue, and whose turn it is.
#[derive(Serialize, ToSchema)]
pub struct ClosingMr {
    pub iid: i64,
    pub title: String,
    /// Who wrote it; null for one imported from elsewhere.
    pub author: Option<UserBrief>,
    pub draft: bool,
    pub turn: Turn,
}

#[derive(Serialize, ToSchema)]
pub struct IssueOfTurn {
    #[serde(flatten)]
    pub issue: IssueDto,
    /// The open merge request that closes it when it merges (for readers of the code): of several, one that is no draft.
    pub merge_request: Option<ClosingMr>,
    /// Without one, the branch named after it.
    pub branch: Option<IssueBranch>,
}

/// A group of issues: how many there are, and the ones asked for.
#[derive(Default, Serialize, ToSchema)]
pub struct IssuesOfTurn {
    pub total: usize,
    pub issues: Vec<IssueOfTurn>,
}

/// A project's open issues, each in one group, the last updated first.
#[derive(Serialize, ToSchema)]
pub struct IssueTurns {
    /// What waits for the viewer: the merge request that closes it does, or it is assigned to them and has none.
    pub yours: IssuesOfTurn,
    pub others: IssuesOfTurn,
    /// Neither assigned nor in a merge request.
    pub nobody: IssuesOfTurn,
    /// The viewer may assign one to themselves.
    pub can_take: bool,
    /// How many are open and closed, whatever is searched.
    pub opened: i64,
    pub closed: i64,
}

/// A project as its issues are read: who reads them, and what they may see.
struct Reading<'a> {
    state: &'a AppState,
    v: &'a Principal,
    p: &'a Project,
    /// They read the code, so its merge requests.
    code: bool,
    can_take: bool,
}

impl<'a> Reading<'a> {
    async fn of(state: &'a AppState, v: &'a Principal, p: &'a Project) -> ApiResult<Reading<'a>> {
        let role = project_role(state, v, p).await?;
        let can_take = issue_turns::may_take(state, v, p).await?;
        Ok(Reading { state, v, p, code: allows(v, &role, ProjectAction::ReadCode, p), can_take })
    }

    async fn closings(&self) -> ApiResult<Option<Closings<'a>>> {
        Ok(if self.code { Some(Closings::of(self.state, self.v, self.p).await?) } else { None })
    }

    /// The issues these filters let through, the last updated first; `among`: those alone, by number.
    async fn list(
        &self,
        state: &str,
        search: &str,
        label: Option<&str>,
        milestone: Option<&str>,
        among: Option<&[i64]>,
    ) -> ApiResult<Vec<OneIssue>> {
        let filter = idb::ListFilter {
            state,
            search: search.trim(),
            label: label.unwrap_or_default(),
            assignee_id: None,
            author_id: None,
            milestone_id: crate::services::milestones::filter(self.state, self.p.id, milestone).await?,
            confidential: None,
            viewer: self.v.search_viewer(),
            limit: OPEN,
            offset: 0,
        };
        Ok(idb::ones(&self.state.db, self.p.id, filter, among).await?)
    }

    /// The rows of these issues, by their ids.
    async fn rows(&self, ids: &[i64], closings: &mut Option<Closings<'_>>) -> ApiResult<HashMap<i64, IssueOfTurn>> {
        let issues = super::issues::with_labels(self.state, idb::by_ids(&self.state.db, ids).await?).await?;
        let iids: Vec<i64> = issues.iter().filter(|i| i.issue.state == "opened").map(|i| i.issue.iid).collect();
        let mut told = match closings {
            Some(c) => c.told(&iids).await?,
            None => HashMap::new(),
        };
        // somebody works on it, and has no merge request yet
        let alone: Vec<i64> = issues
            .iter()
            .filter(|i| self.code && !i.assignees.is_empty() && i.issue.state == "opened" && !told.contains_key(&i.issue.iid))
            .map(|i| i.issue.iid)
            .collect();
        let mut branches = issue_turns::branches(self.state, self.p, &alone).await.unwrap_or_else(|e| {
            tracing::warn!(project_id = self.p.id, error = ?e, "the issues' branches not read");
            HashMap::new()
        });
        Ok(issues
            .into_iter()
            .map(|issue| {
                let iid = issue.issue.iid;
                let merge_request =
                    told.remove(&iid).map(|(c, turn)| ClosingMr { iid: c.iid, title: c.title, author: c.author, draft: c.draft, turn });
                (issue.issue.id, IssueOfTurn { merge_request, branch: branches.remove(&iid), issue })
            })
            .collect())
    }
}

/// The open issues by whose turn it is: the ones that wait for the viewer, for others, and those nobody is on yet (the first ten of each; `group` has all of one, page by page), each with the merge request that closes it and what that one waits for.
#[utoipa::path(get, path = "/api/v1/projects/{id}/issues_by_turn", params(TurnsQuery), responses((status = 200, body = IssueTurns)), tag = "issues")]
pub async fn issues(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<TurnsQuery>,
) -> ApiResult<Json<IssueTurns>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let reading = Reading::of(&state, &v, &p).await?;
    let (all, mut closings) =
        tokio::try_join!(reading.list("opened", &q.search, q.label(), q.milestone.as_deref(), None), reading.closings())?;
    let me = v.direct_user().map(|u| u.id);
    let mut groups: HashMap<Group, Vec<i64>> = HashMap::new();
    for i in &all {
        let closing = closings.as_ref().and_then(|c| c.of_issue(i.iid));
        groups.entry(issue_turns::group(&i.assignees, closing, me)).or_default().push(i.id);
    }
    let shown = [Group::Yours, Group::Others, Group::Nobody].map(|g| {
        let all = groups.get(&g).map(Vec::as_slice).unwrap_or_default();
        (all.len(), q.rows(g, all).to_vec())
    });
    let ids: Vec<i64> = shown.iter().flat_map(|(_, ids)| ids).copied().collect();
    let mut rows = reading.rows(&ids, &mut closings).await?;
    let [yours, others, nobody] =
        shown.map(|(total, ids)| IssuesOfTurn { total, issues: ids.iter().filter_map(|id| rows.remove(id)).collect() });
    let (opened, closed) = idb::counts(&state.db, p.id, v.search_viewer()).await?;
    Ok(Json(IssueTurns { yours, others, nobody, can_take: reading.can_take, opened, closed }))
}

// ------------------------------------------------------------------ the board

#[derive(Deserialize, utoipa::IntoParams)]
#[into_params(parameter_in = Query)]
pub struct BoardQuery {
    /// Part of the title, or the number.
    #[serde(default)]
    search: String,
    /// A label's name.
    label: Option<String>,
    /// A milestone's title, `None` (none set) or `Any`.
    milestone: Option<String>,
    /// How many issues of each column come: 20 by default, at most 100.
    #[serde(default = "cards")]
    cards: usize,
}

fn cards() -> usize {
    CARDS
}

/// An issue whose merge request is merged, on its way to production.
#[derive(Serialize, ToSchema)]
pub struct MergedIssue {
    #[serde(flatten)]
    pub issue: IssueDto,
    /// The merge request that closed it, and who wrote that one.
    pub merged_by: i64,
    pub merged_by_title: String,
    pub merged_by_author: Option<UserBrief>,
    /// The environment closest to production that has it, if any does.
    pub environment: Option<String>,
}

#[derive(Serialize, ToSchema)]
pub struct MergedIssues {
    pub until: Until,
    pub total: usize,
    pub issues: Vec<MergedIssue>,
}

/// A project's issues by how far each got.
#[derive(Serialize, ToSchema)]
pub struct IssueBoard {
    /// Neither assigned nor in a merge request.
    pub nobody: IssuesOfTurn,
    /// Assigned, or in a draft.
    pub in_progress: IssuesOfTurn,
    /// In a merge request; none for one who may not read the code.
    pub in_review: Option<IssuesOfTurn>,
    /// Closed by a merge request that production, or without one the last release, does not have yet; none in a project
    /// with neither, or for one who may not read the code.
    pub merged: Option<MergedIssues>,
    pub can_take: bool,
    /// How many are open and closed, whatever is searched.
    pub opened: i64,
    pub closed: i64,
}

/// The issues by how far each got, worked out from who is on them and from their merge requests: nobody moves one by hand.
#[utoipa::path(get, path = "/api/v1/projects/{id}/issues_board", params(BoardQuery), responses((status = 200, body = IssueBoard)), tag = "issues")]
pub async fn board(
    State(state): State<AppState>,
    Viewer(v): Viewer,
    ip: ClientIp,
    Path(id): Path<String>,
    Query(q): Query<BoardQuery>,
) -> ApiResult<Json<IssueBoard>> {
    heavy_read_allowed(&state, &v, ip)?;
    let p = project_for(&state, &v, &id, ProjectAction::Read).await?;
    let reading = Reading::of(&state, &v, &p).await?;
    let cards = q.cards.clamp(1, CARDS_MAX);
    let label = q.label.as_deref().map(str::trim).filter(|l| !l.is_empty());
    let landed = async {
        if !reading.code {
            return Ok(None);
        }
        // the board without its last column rather than none
        Ok(issue_turns::landed(&state, &p).await.unwrap_or_else(|e| {
            tracing::warn!(project_id = p.id, error = ?e, "what production does not have yet not read");
            None
        }))
    };
    let (all, mut closings, landed) =
        tokio::try_join!(reading.list("opened", &q.search, label, q.milestone.as_deref(), None), reading.closings(), landed)?;

    let mut columns: HashMap<Column, Vec<i64>> = HashMap::new();
    for i in &all {
        let closing = closings.as_ref().and_then(|c| c.of_issue(i.iid));
        columns.entry(issue_turns::column(&i.assignees, closing)).or_default().push(i.id);
    }
    // the closed ones, in the order their merge requests were merged
    let merged = match landed {
        None => None,
        Some((until, landed)) => {
            let mut by: HashMap<i64, usize> = HashMap::new();
            for (n, l) in landed.iter().enumerate() {
                for iid in &l.closed {
                    by.entry(*iid).or_insert(n);
                }
            }
            let iids: Vec<i64> = by.keys().copied().collect();
            let mut ids: Vec<(usize, i64, i64)> = match iids.is_empty() {
                true => Vec::new(),
                false => reading.list("closed", &q.search, label, q.milestone.as_deref(), Some(&iids)).await?,
            }
            .into_iter()
            .filter_map(|i| Some((*by.get(&i.iid)?, i.iid, i.id)))
            .collect();
            ids.sort_unstable();
            Some((until, landed, ids))
        }
    };

    let shown = [Column::Nobody, Column::InProgress, Column::InReview].map(|c| {
        let all = columns.remove(&c).unwrap_or_default();
        (all.len(), all.into_iter().take(cards).collect::<Vec<_>>())
    });
    let last = merged.iter().flat_map(|(_, _, ids)| ids.iter().take(cards).map(|(_, _, id)| *id));
    let ids: Vec<i64> = shown.iter().flat_map(|(_, ids)| ids).copied().chain(last).collect();
    let mut rows = reading.rows(&ids, &mut closings).await?;
    let [nobody, in_progress, in_review] =
        shown.map(|(total, ids)| IssuesOfTurn { total, issues: ids.iter().filter_map(|id| rows.remove(id)).collect() });
    let merged = merged.map(|(until, landed, ids)| MergedIssues {
        until,
        total: ids.len(),
        issues: ids
            .iter()
            .take(cards)
            .filter_map(|(n, _, id)| {
                let (l, row) = (&landed[*n], rows.remove(id)?);
                Some(MergedIssue {
                    issue: row.issue,
                    merged_by: l.iid,
                    merged_by_title: l.title.clone(),
                    merged_by_author: l.author.clone(),
                    environment: l.environment.clone(),
                })
            })
            .collect(),
    });
    let (opened, closed) = idb::counts(&state.db, p.id, v.search_viewer()).await?;
    let in_review = reading.code.then_some(in_review);
    Ok(Json(IssueBoard { nobody, in_progress, in_review, merged, can_take: reading.can_take, opened, closed }))
}
