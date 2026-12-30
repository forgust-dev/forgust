//! Whose turn it is on a project's issues, by the merge request that closes each, and how far each
//! got on its way to production, for their board: nobody moves a card by hand.

use std::collections::{HashMap, HashSet};

use forgust_db::access::REPORTER;
use forgust_db::merge_requests::{self as mrdb, OpenOne, PeopleFilter, Referencing};
use forgust_db::people::UserBrief;
use forgust_db::projects::Project;
use forgust_storage::TrunkFilter;
use serde::Serialize;
use utoipa::ToSchema;

use super::graph::{Ahead, Branch};
use super::turns::{Group, Sorted, Turn};
use super::{reach, refs};
use crate::auth::Principal;
use crate::error::ApiResult;
use crate::state::AppState;

/// The merge requests read: past that, the ones updated last.
const OPEN: i64 = 5000;

/// Who has a merge request in hand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Who {
    /// It waits for the viewer, or it is the draft they are writing.
    Viewer,
    Another,
    /// A bot opened it, and nobody follows it.
    Nobody,
}

/// An open merge request that closes an issue once it is merged.
#[derive(Debug, Clone)]
pub struct Closing {
    pub id: i64,
    pub iid: i64,
    pub title: String,
    pub author: Option<UserBrief>,
    pub draft: bool,
    who: Who,
}

/// The viewer may assign an issue to themselves. It takes the role itself: an administrator's rights are not enough
/// (`services::people::check`).
pub async fn may_take(state: &AppState, principal: &Principal, p: &Project) -> ApiResult<bool> {
    Ok(match principal.direct_user() {
        Some(u) if !p.archived() => forgust_db::authz::project_level(&state.db, u.id, p.id).await?.is_some_and(|level| level >= REPORTER),
        _ => false,
    })
}

/// Where a list shows an open issue. It is the viewer's when the merge request that closes it waits for
/// them, or when it is assigned to them and nobody else has it in one.
pub fn group(assignees: &[i64], closing: Option<&Closing>, me: Option<i64>) -> Group {
    match closing.map(|c| c.who) {
        Some(Who::Viewer) => Group::Yours,
        Some(Who::Another) => Group::Others,
        _ if me.is_some_and(|me| assignees.contains(&me)) => Group::Yours,
        None if assignees.is_empty() => Group::Nobody,
        _ => Group::Others,
    }
}

/// Where the board shows an open issue, the same for everybody.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Column {
    /// Neither assigned nor in a merge request.
    Nobody,
    /// Assigned, or in a draft.
    InProgress,
    /// In a merge request that is no draft.
    InReview,
}

pub fn column(assignees: &[i64], closing: Option<&Closing>) -> Column {
    match closing {
        Some(c) if !c.draft => Column::InReview,
        None if assignees.is_empty() => Column::Nobody,
        _ => Column::InProgress,
    }
}

/// The open merge requests that close issues, and the one each issue shows.
pub struct Closings<'a> {
    sorted: Sorted<'a>,
    all: Vec<Closing>,
    /// By the issue's number.
    of: HashMap<i64, usize>,
}

impl Closings<'_> {
    /// Those of a project, for one who may read its code.
    pub async fn of<'a>(state: &'a AppState, principal: &'a Principal, p: &'a Project) -> ApiResult<Closings<'a>> {
        let closes: HashMap<i64, (Vec<i64>, Referencing)> = mrdb::closing_ones(&state.db, p.id, None)
            .await?
            .into_iter()
            .map(|m| (m.id, (refs::closes(p, &m.lands_on, &m.description), m)))
            .filter(|(_, (issues, _))| !issues.is_empty())
            .collect();
        let ids: Vec<i64> = closes.keys().copied().collect();
        let open = match ids.is_empty() {
            true => Vec::new(),
            false => mrdb::open_ones(&state.db, p.id, "", PeopleFilter::default(), Some(&ids), OPEN).await?,
        };
        let sorted = Sorted::of(state, principal, p, &open).await?;
        let me = principal.direct_user().map(|u| u.id);
        let who = |m: &OpenOne| {
            let around = sorted.people(m.id);
            match sorted.place(m) {
                Group::Yours => Who::Viewer,
                Group::Drafts if around.is_some_and(|a| a.on_it.iter().any(|p| Some(p.id) == me)) => Who::Viewer,
                _ if around.is_none_or(|a| a.nobody()) => Who::Nobody,
                _ => Who::Another,
            }
        };
        let all: Vec<Closing> = open
            .iter()
            .filter_map(|m| {
                let (_, one) = closes.get(&m.id)?;
                Some(Closing { id: m.id, iid: m.iid, title: one.title.clone(), author: one.author(), draft: m.draft, who: who(m) })
            })
            .collect();
        let of = shown(&all, |c| closes.get(&c.id).map(|(issues, _)| issues.as_slice()).unwrap_or_default());
        Ok(Closings { sorted, all, of })
    }

    /// The one that closes this issue.
    pub fn of_issue(&self, iid: i64) -> Option<&Closing> {
        self.of.get(&iid).and_then(|i| self.all.get(*i))
    }

    /// The ones that close these issues, each with whose turn it is on it.
    pub async fn told(&mut self, issues: &[i64]) -> ApiResult<HashMap<i64, (Closing, Turn)>> {
        let theirs: Vec<(i64, Closing)> = issues.iter().filter_map(|iid| Some((*iid, self.of_issue(*iid)?.clone()))).collect();
        self.sorted.tell(&theirs.iter().map(|(_, c)| c.id).collect::<Vec<_>>()).await?;
        // merged or closed meanwhile, there is nothing to tell of it
        Ok(theirs.into_iter().filter_map(|(iid, c)| self.sorted.turn(c.id).cloned().map(|t| (iid, (c, t)))).collect())
    }
}

/// Of the merge requests that close each issue (the last updated first), the one it shows: one that is no
/// draft, then one that waits for the viewer.
fn shown<'c>(all: &'c [Closing], closes: impl Fn(&'c Closing) -> &'c [i64]) -> HashMap<i64, usize> {
    let mut of: HashMap<i64, usize> = HashMap::new();
    let rank = |i: usize| (all[i].draft, all[i].who != Who::Viewer, i);
    for (i, c) in all.iter().enumerate() {
        for iid in closes(c) {
            let best = of.entry(*iid).or_insert(i);
            if rank(i) < rank(*best) {
                *best = i;
            }
        }
    }
    of
}

/// A branch named after an issue (`12-remember-the-cart`).
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct IssueBranch {
    pub name: String,
    /// It has commits of its own, so something to open a merge request for.
    pub ahead: bool,
}

/// The branches named after these issues, each issue's the last changed.
pub async fn branches(state: &AppState, p: &Project, issues: &[i64]) -> ApiResult<HashMap<i64, IssueBranch>> {
    if issues.is_empty() {
        return Ok(HashMap::new());
    }
    let mut of: HashMap<i64, String> = HashMap::new();
    for r in state.storage.refs(p.id, "refs/heads/[0-9]*-*").await? {
        let Some(name) = r.name.strip_prefix("refs/heads/") else { continue };
        if let Some(iid) = name.split('-').next().and_then(|n| n.parse::<i64>().ok()).filter(|iid| issues.contains(iid)) {
            of.entry(iid).or_insert_with(|| name.to_string());
        }
    }
    let names: Vec<String> = of.values().cloned().collect();
    let ahead: HashSet<String> = match (p.default_branch.as_deref(), names.is_empty()) {
        (Some(main), false) => state
            .storage
            .ahead_behind(p.id, main, &names)
            .await?
            .into_iter()
            .filter(|(_, ahead, _)| *ahead > 0)
            .map(|(name, ..)| name)
            .collect(),
        _ => HashSet::new(),
    };
    Ok(of.into_iter().map(|(iid, name)| (iid, IssueBranch { ahead: ahead.contains(&name), name })).collect())
}

/// Where a merged change is on its way to: the board shows it until then.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Until {
    /// Until it runs in production.
    Production,
    /// The project has no production: until a release has it.
    Release,
}

impl Until {
    fn of(ahead: &Ahead) -> Self {
        if ahead.environment.is_some() { Self::Production } else { Self::Release }
    }
}

/// Where what is merged into the default branch is on its way to; none for a project with neither a production nor
/// a release.
pub async fn until(state: &AppState, p: &Project) -> ApiResult<Option<Until>> {
    let Some(name) = p.default_branch.as_deref() else { return Ok(None) };
    let Some(head) = state.storage.resolve(p.id, &format!("refs/heads/{name}")).await? else { return Ok(None) };
    Ok(Branch { state, project: p.id, name, head: &head }.ahead().await?.as_ref().map(Until::of))
}

/// A merged merge request that production, or the last release, does not have yet.
pub struct Landed {
    pub iid: i64,
    pub title: String,
    pub author: Option<UserBrief>,
    /// The issues it closed.
    pub closed: Vec<i64>,
    /// The environment closest to production that has it.
    pub environment: Option<String>,
}

/// What was merged into the default branch and has still to reach production, the last merged first. None for a
/// project with neither a production nor a release: nothing would ever leave the board.
pub async fn landed(state: &AppState, p: &Project) -> ApiResult<Option<(Until, Vec<Landed>)>> {
    let Some(name) = p.default_branch.as_deref() else { return Ok(None) };
    let Some(head) = state.storage.resolve(p.id, &format!("refs/heads/{name}")).await? else { return Ok(None) };
    let branch = Branch { state, project: p.id, name, head: &head };
    let Some(ahead) = branch.ahead().await? else { return Ok(None) };
    let until = Until::of(&ahead);
    // by the merge request, the newest commit it put on the branch
    let merged: HashMap<i64, String> = match ahead.commits.is_empty() {
        true => HashMap::new(),
        false => branch.changes(&ahead.commit).await?.told.into_iter().filter_map(|c| Some((c.merge_request?, c.commit))).collect(),
    };
    let iids: Vec<i64> = merged.keys().copied().collect();
    let closing: Vec<_> = match iids.is_empty() {
        true => Vec::new(),
        false => mrdb::closing_ones(&state.db, p.id, Some(&iids)).await?,
    }
    .into_iter()
    .map(|m| (refs::closes(p, &m.lands_on, &m.description), m))
    .filter(|(closed, _)| !closed.is_empty())
    .collect();
    if closing.is_empty() {
        return Ok(Some((until, Vec::new())));
    }
    // what each of the other environments does not have, the closest to production first
    let mut conn = state.db.acquire().await?;
    let mut others = forgust_db::environments::list(&mut conn, p.id, Some("available")).await?;
    drop(conn);
    others.retain(|e| e.environment.tier != "production" && reach::follows(&e.environment, e.live.as_ref(), Some(name)));
    others.sort_by_key(|e| reach::closeness(&e.environment.tier));
    let mut lacks: Vec<(String, HashSet<String>)> = Vec::new();
    for e in others {
        // a commit git no longer has says nothing
        if let Some(d) = e.live
            && let Ok(missing) = branch.without(Some(&d.sha), &TrunkFilter::default()).await
        {
            lacks.push((e.environment.name, missing.into_iter().collect()));
        }
    }
    let has = |commit: &String| lacks.iter().find(|(_, missing)| !missing.contains(commit)).map(|(name, _)| name.clone());
    let landed = closing
        .into_iter()
        .map(|(closed, m)| Landed { environment: merged.get(&m.iid).and_then(has), iid: m.iid, author: m.author(), title: m.title, closed })
        .collect();
    Ok(Some((until, landed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn closing(iid: i64, draft: bool, who: Who) -> Closing {
        Closing { id: iid, iid, title: String::new(), author: None, draft, who }
    }

    #[test]
    fn an_issue_goes_where_its_merge_request_is() {
        const ME: Option<i64> = Some(1);
        let of = |assignees: &[i64], c: Option<(bool, Who)>| {
            let c = c.map(|(draft, who)| closing(7, draft, who));
            (group(assignees, c.as_ref(), ME), column(assignees, c.as_ref()))
        };
        assert_eq!(of(&[], None), (Group::Nobody, Column::Nobody));
        assert_eq!(of(&[2], None), (Group::Others, Column::InProgress));
        assert_eq!(of(&[2, 1], None), (Group::Yours, Column::InProgress));
        // a review asked of the viewer, whoever the issue is assigned to
        assert_eq!(of(&[2], Some((false, Who::Viewer))), (Group::Yours, Column::InReview));
        // the viewer's own, in somebody's hands now
        assert_eq!(of(&[1], Some((false, Who::Another))), (Group::Others, Column::InReview));
        assert_eq!(of(&[], Some((true, Who::Viewer))), (Group::Yours, Column::InProgress));
        assert_eq!(of(&[], Some((true, Who::Another))), (Group::Others, Column::InProgress));
        // a bot's: whoever it is assigned to follows it
        assert_eq!(of(&[], Some((false, Who::Nobody))), (Group::Others, Column::InReview));
        assert_eq!(of(&[1], Some((false, Who::Nobody))), (Group::Yours, Column::InReview));
        // signed out
        assert_eq!(group(&[1], None, None), Group::Others);
    }

    #[test]
    fn of_several_merge_requests_the_one_that_goes_on() {
        let all = [
            closing(9, true, Who::Viewer),
            closing(8, false, Who::Another),
            closing(7, false, Who::Viewer),
            closing(6, false, Who::Viewer),
        ];
        let one: &[i64] = &[12];
        let of = |keep: &[i64]| {
            let some: Vec<Closing> = all.iter().filter(|c| keep.contains(&c.iid)).cloned().collect();
            shown(&some, |_| one).get(&12).map(|i| some[*i].iid)
        };
        assert_eq!(of(&[9]), Some(9));
        assert_eq!(of(&[9, 8]), Some(8));
        assert_eq!(of(&[9, 8, 7, 6]), Some(7));
        assert_eq!(of(&[]), None);
    }
}
