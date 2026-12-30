//! Whose turn it is on an open merge request: what is left to do next, and who does it. The lists of
//! merge requests and of issues are sorted by it, and a merge request's page starts with it.
//!
//! What is left is what [`mr::merge_status`] says, the merge's own checks, never a lighter copy of
//! them: "Ready to merge" in a list is what the Merge button of its page would do.

use std::collections::HashMap;

use forgust_db::access::{DEVELOPER, REPORTER};
use forgust_db::ci::failed_jobs;
use forgust_db::merge_requests::{self as mrdb, MergeRequest, OpenOne};
use forgust_db::people::{Reviewer, UserBrief};
use forgust_db::projects::Project;
use forgust_db::protected_branches::ProtectedBranch;
use futures::StreamExt;
use serde::Serialize;
use utoipa::ToSchema;

use super::auto_merge::ACTIVE;
use super::graph::AT_ONCE;
use super::mr::{self, Blocker, Checks, MergeStatus};
use crate::auth::Principal;
use crate::error::ApiResult;
use crate::state::AppState;

/// What is left to do next on an open merge request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Step {
    /// A review somebody was asked for; of a merge request nobody follows, anyone's.
    Review,
    /// Its author has not said that it is ready.
    Draft,
    /// Nothing: on the merge train, it merges by itself.
    Train,
    /// Its source or its target branch is gone.
    BranchGone,
    Conflicts,
    /// A pipeline that failed, or was canceled, whether one is required or not.
    Failed,
    /// The changes a reviewer requested.
    Changes,
    /// Another layer of its stack merges first.
    After,
    /// It is on hold (`/hold`).
    Hold,
    /// A pipeline still runs.
    Running,
    /// Threads to resolve: they hold nothing back.
    Threads,
    /// Somebody has to look at it, and nobody was asked.
    Reviewer,
    /// Those asked have answered, and it takes more approvals.
    Approvals,
    /// A pipeline must pass, and none did: none ran, or one waits for somebody.
    NoPipeline,
    /// New critical or high security findings.
    Findings,
    /// Nothing merges there now: an archived project, a pull mirror, a full quota.
    Blocked,
    /// The merge itself.
    Ready,
}

/// The pipeline that tells, and the first of its jobs that failed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TurnPipeline {
    pub iid: i64,
    pub status: String,
    pub job: Option<TurnJob>,
    /// How many jobs failed.
    pub failed: usize,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct TurnJob {
    pub id: i64,
    pub name: String,
}

/// What an open merge request waits for, and from whom.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Turn {
    pub step: Step,
    /// It is for the viewer to do: they were asked for that review; they wrote it or are assigned to it;
    /// or nobody closer to it may, and they do.
    pub yours: bool,
    /// Whose turn it is, but the viewer's: those asked for that review, or the closest to it who may do that step.
    /// Nobody when it ends by itself, or when whoever may does it.
    pub whose: Vec<UserBrief>,
    /// Who led there, but the viewer: those who requested the changes, who approved it.
    pub people: Vec<UserBrief>,
    /// How many: files in conflict, threads to resolve, approvals left (of the one rule that lacks some),
    /// security findings; its place on the merge train.
    pub count: i64,
    /// The merge request to merge before it.
    pub after: Option<i64>,
    /// With `failed`, `running` and `no_pipeline`.
    pub pipeline: Option<TurnPipeline>,
    /// Set to merge by itself, once nothing is left.
    pub auto: bool,
}

/// Somebody around a merge request, and their role on the project.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Person {
    pub id: i64,
    pub level: i16,
}

/// The people a merge request may wait for, bots and those who left apart.
#[derive(Debug, Clone, Default)]
pub struct People {
    /// Who wrote it, as long as they may push, and those assigned to it.
    pub on_it: Vec<Person>,
    /// Those who were asked to review it, or who approved it.
    pub reviewers: Vec<Person>,
    /// The least role that merges into its target; none: nobody does.
    pub merges: Option<i16>,
    /// The viewer, by their own role on the project: an administrator who is not of it does not follow it.
    pub me: Option<Person>,
}

impl People {
    /// Nobody follows it: a bot opened it, or somebody who left.
    pub fn nobody(&self) -> bool {
        self.on_it.is_empty() && self.reviewers.is_empty()
    }

    fn may_push(level: i16) -> bool {
        level >= DEVELOPER
    }

    fn may_merge(&self, level: i16) -> bool {
        self.merges.is_some_and(|least| level >= least)
    }

    /// The closest to the merge request, among those who may do something: who is on it, else who reviewed it.
    fn closest(&self, may: impl Fn(i16) -> bool) -> Vec<i64> {
        let among = |of: &[Person]| of.iter().filter(|p| may(p.level)).map(|p| p.id).collect::<Vec<_>>();
        let on_it = among(&self.on_it);
        if on_it.is_empty() { among(&self.reviewers) } else { on_it }
    }

    /// Whether something is for the viewer to do: the closest who may does it; when none of them may, whoever does.
    fn mine(&self, may: impl Fn(i16) -> bool) -> bool {
        let Some(me) = self.me else { return false };
        let closest = self.closest(&may);
        if closest.is_empty() { may(me.level) } else { closest.contains(&me.id) }
    }

    /// The closest who may do a step; a review, those it was asked of do; nobody, what ends by itself.
    fn doing(&self, step: Step) -> Vec<i64> {
        match step {
            Step::Draft
            | Step::Conflicts
            | Step::Failed
            | Step::Changes
            | Step::Threads
            | Step::Reviewer
            | Step::Approvals
            | Step::NoPipeline
            | Step::Findings => self.closest(Self::may_push),
            Step::Ready => self.closest(|l| self.may_merge(l)),
            Step::Review | Step::Train | Step::BranchGone | Step::After | Step::Hold | Step::Running | Step::Blocked => Vec::new(),
        }
    }

    /// Whether anything about it could be for the viewer to do, whatever its checks say.
    pub fn may_be_mine(&self) -> bool {
        let Some(me) = self.me else { return false };
        let named = |of: &[Person]| of.iter().any(|p| p.id == me.id);
        named(&self.on_it) || named(&self.reviewers) || self.mine(Self::may_push) || self.mine(|l| self.may_merge(l))
    }
}

/// What the rule looks at.
pub struct Facts<'a> {
    pub author: Option<i64>,
    pub draft: bool,
    /// Set to merge by itself.
    pub auto: bool,
    /// Nothing is written in the project any more (archived, a pull mirror): it is nobody's turn.
    pub closed: bool,
    pub reviewers: &'a [Reviewer],
    pub people: &'a People,
}

impl Facts<'_> {
    /// The viewer was asked for a review they did not give: what the menu's "2 to review" counts.
    fn asked_me(&self) -> bool {
        self.people
            .me
            .is_some_and(|me| self.author != Some(me.id) && self.reviewers.iter().any(|r| r.user.id == me.id && r.state == "unreviewed"))
    }

    /// Whose turn it is at this step, the viewer too, by id.
    fn whose(&self, step: Step) -> Vec<i64> {
        match step {
            _ if self.closed => Vec::new(),
            Step::Review => self.reviewers.iter().filter(|r| r.state == "unreviewed").map(|r| r.user.id).collect(),
            Step::Ready if self.auto => Vec::new(),
            _ => self.people.doing(step),
        }
    }

    /// What needs none of its checks: a review asked of the viewer comes first, and a draft waits for its author alone.
    fn before_checks(&self) -> Option<(Step, bool)> {
        match () {
            _ if self.asked_me() => Some((Step::Review, !self.closed)),
            _ if self.draft => Some((Step::Draft, false)),
            _ => None,
        }
    }

    /// What is left to do next, and whether the viewer does it: the first thing they can do, or else the first there is.
    pub fn next(&self, s: &MergeStatus) -> (Step, bool) {
        let has = |f: fn(&Blocker) -> bool| s.reasons.iter().any(f);
        if let Some(first) = self.before_checks() {
            return first;
        }
        if s.train_position.is_some() {
            return (Step::Train, false);
        }
        let status = s.pipeline_status.as_deref();
        let asked = self.reviewers.iter().any(|r| r.state == "unreviewed");
        // asked to look again, they are the ones it waits for
        let changes = self.reviewers.iter().any(|r| r.changes_pending && r.state != "unreviewed");
        let short = s.approval_rules.iter().any(|r| !r.satisfied);
        // its author cannot land it alone: somebody else has to look at it
        let alone = !self.people.on_it.is_empty() && !self.people.on_it.iter().any(|p| self.people.may_merge(p.level));
        let unseen = self.reviewers.is_empty() && self.people.reviewers.is_empty();
        let fix = self.people.mine(People::may_push);
        let review = self.people.me.is_some_and(|me| me.level >= REPORTER);

        let left = [
            (has(|b| matches!(b, Blocker::SourceGone { .. } | Blocker::TargetGone { .. })), Step::BranchGone, false),
            (!s.conflicts.is_empty(), Step::Conflicts, fix),
            (matches!(status, Some("failed" | "canceled")), Step::Failed, fix),
            (changes, Step::Changes, fix),
            (asked, Step::Review, false),
            (has(|b| matches!(b, Blocker::After { .. })), Step::After, false),
            (has(|b| matches!(b, Blocker::OnHold { .. })), Step::Hold, false),
            (status.is_some_and(|s| ACTIVE.contains(&s)), Step::Running, false),
            (s.unresolved_threads > 0, Step::Threads, fix),
            // nobody follows it, and it takes an approval: whoever may give one
            (!asked && short && self.people.nobody(), Step::Review, review),
            (!asked && unseen && (short || alone) && !self.people.nobody(), Step::Reviewer, fix),
            (!asked && short && !unseen, Step::Approvals, fix),
            // failed or running, it is said above
            (has(|b| matches!(b, Blocker::Pipeline { .. })) && !status.is_some_and(says_so), Step::NoPipeline, fix),
            (has(|b| matches!(b, Blocker::Findings { .. })), Step::Findings, fix),
            (self.closed || has(|b| matches!(b, Blocker::QuotaReached { .. })), Step::Blocked, false),
        ];
        let mut left = left.into_iter().filter(|(there, _, _)| *there).map(|(_, step, mine)| (step, mine && !self.closed));
        let first = left.next();
        match first {
            Some((_, false)) => left.find(|(_, mine)| *mine).or(first),
            _ => first,
        }
        .unwrap_or_else(|| (Step::Ready, !self.auto && s.user_can_merge && self.people.mine(|l| self.people.may_merge(l))))
    }
}

/// A pipeline's status that is a step of its own.
fn says_so(status: &str) -> bool {
    matches!(status, "failed" | "canceled") || ACTIVE.contains(&status)
}

/// Where a list shows an open merge request: in one of these, whoever reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, serde::Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Group {
    /// It waits for the viewer.
    Yours,
    /// For somebody else, or for something that ends by itself.
    Others,
    /// Nobody follows it: a bot's, or one of somebody who left.
    Nobody,
    Drafts,
}

fn group(draft: bool, people: &People, yours: bool) -> Group {
    match () {
        _ if draft && !yours => Group::Drafts,
        _ if people.nobody() => Group::Nobody,
        _ if yours => Group::Yours,
        _ => Group::Others,
    }
}

/// What tells whose turn it is on a project's merge requests, for one viewer, read once for all of them.
pub struct Turns<'a> {
    state: &'a AppState,
    principal: &'a Principal,
    p: &'a Project,
    me: Option<Person>,
    closed: bool,
    rules: Vec<ProtectedBranch>,
    /// Those around them and their roles, bots and blocked accounts left out.
    levels: HashMap<i64, (UserBrief, i16)>,
}

impl<'a> Turns<'a> {
    /// `around`: whoever wrote them, is assigned to them or reviews them.
    pub async fn of(state: &'a AppState, principal: &'a Principal, p: &'a Project, mut around: Vec<i64>) -> ApiResult<Turns<'a>> {
        around.sort_unstable();
        around.dedup();
        let user = principal.direct_user();
        let own = async {
            match user {
                Some(u) => forgust_db::authz::project_level(&state.db, u.id, p.id).await,
                None => Ok(None),
            }
        };
        let (own, rules, levels, mirror) = tokio::try_join!(
            own,
            forgust_db::protected_branches::list(&state.db, p.id),
            forgust_db::authz::levels(&state.db, p.id, &around),
            forgust_db::project_mirrors::pulled_from(&state.db, p.id)
        )?;
        let me = user.map(|u| Person { id: u.id, level: own.unwrap_or(0) });
        let levels = levels.into_iter().map(|(u, level)| (u.id, (u, level))).collect();
        Ok(Turns { state, principal, p, me, closed: p.archived() || mirror.is_some(), rules, levels })
    }

    /// Those around a merge request into `target`.
    fn people(&self, target: &str, author: Option<i64>, assignees: &[i64], reviewers: &[i64]) -> People {
        let person = |id: &i64| self.levels.get(id).map(|(_, level)| Person { id: *id, level: *level });
        let mut on_it: Vec<Person> = author.iter().filter_map(person).filter(|a| People::may_push(a.level)).collect();
        on_it.extend(assignees.iter().filter(|a| Some(**a) != author).filter_map(person));
        People {
            on_it,
            reviewers: reviewers.iter().filter_map(person).collect(),
            merges: mr::least_to_merge(&self.rules, target),
            me: self.me,
        }
    }

    fn facts<'f>(&self, m: &MergeRequest, reviewers: &'f [Reviewer], people: &'f People) -> Facts<'f> {
        Facts { author: m.author_id, draft: m.draft, auto: m.auto_merge_by.is_some(), closed: self.closed, reviewers, people }
    }

    /// Of one merge request; `reviewers` as they stand.
    async fn turn(&self, checks: &Checks<'_>, m: &MergeRequest, reviewers: &[Reviewer], people: &People) -> ApiResult<Turn> {
        let facts = self.facts(m, reviewers, people);
        // nothing its checks say changes that
        if let Some((step, yours)) = facts.before_checks() {
            return Ok(self.told(step, yours, &facts));
        }
        self.told_by(&checks.status(m).await?, m, &facts).await
    }

    fn told(&self, step: Step, yours: bool, facts: &Facts<'_>) -> Turn {
        let me = self.me.map(|me| me.id);
        let asked = |id: i64| facts.reviewers.iter().find(|r| r.user.id == id).map(|r| r.user.clone());
        let whose = facts.whose(step).into_iter().filter(|id| Some(*id) != me);
        let whose = whose.filter_map(|id| self.levels.get(&id).map(|(u, _)| u.clone()).or_else(|| asked(id))).collect();
        let requested = |r: &&Reviewer| r.changes_pending && r.state != "unreviewed" && Some(r.user.id) != me;
        let people = match step {
            Step::Changes => facts.reviewers.iter().filter(requested).map(|r| r.user.clone()).collect(),
            _ => Vec::new(),
        };
        Turn { step, yours, whose, people, count: 0, after: None, pipeline: None, auto: facts.auto }
    }

    async fn told_by(&self, s: &MergeStatus, m: &MergeRequest, facts: &Facts<'_>) -> ApiResult<Turn> {
        let (step, yours) = facts.next(s);
        let mut turn = self.told(step, yours, facts);
        match step {
            Step::Conflicts => turn.count = s.conflicts.len() as i64,
            Step::Threads => turn.count = s.unresolved_threads,
            Step::Train => turn.count = s.train_position.unwrap_or(0),
            Step::Reviewer | Step::Approvals => {
                let mut short = s.approval_rules.iter().filter(|r| !r.satisfied).map(|r| i64::from(r.required) - r.given);
                // two rules may be satisfied by one approval: how many are left cannot be told
                turn.count = short.next().filter(|_| short.next().is_none()).unwrap_or(0);
            }
            Step::Findings => {
                turn.count = s
                    .reasons
                    .iter()
                    .find_map(|b| if let Blocker::Findings { count } = b { Some(*count as i64) } else { None })
                    .unwrap_or(0);
            }
            Step::After => turn.after = s.reasons.iter().find_map(|b| if let Blocker::After { iid } = b { Some(*iid) } else { None }),
            Step::Failed | Step::Running | Step::NoPipeline => {
                if let (Some(iid), Some(status)) = (s.pipeline_iid, &s.pipeline_status) {
                    let failed: Vec<i64> = s.pipelines.iter().filter(|p| p.status == "failed").map(|p| p.id).collect();
                    let jobs =
                        if step == Step::Failed && !failed.is_empty() { failed_jobs(&self.state.db, &failed).await? } else { Vec::new() };
                    let job = jobs.first().map(|j| TurnJob { id: j.id, name: j.name.clone() });
                    turn.pipeline = Some(TurnPipeline { iid, status: status.clone(), job, failed: jobs.len() });
                }
            }
            Step::Ready => {
                let me = self.me.map(|me| me.id);
                let approvals = if s.checking { Vec::new() } else { mrdb::approvals(&self.state.db, m.id, self.p.id).await? };
                turn.people = approvals
                    .into_iter()
                    .filter(|a| Some(a.user_id) != me)
                    .map(|a| UserBrief { id: a.user_id, username: a.username, name: a.name })
                    .collect();
            }
            _ => {}
        }
        Ok(turn)
    }
}

/// Whose turn it is on one merge request, from its merge status.
pub async fn of_one(state: &AppState, principal: &Principal, p: &Project, m: &MergeRequest, status: &MergeStatus) -> ApiResult<Turn> {
    let id = [m.id];
    let (assignees, reviewers, approvals) = tokio::try_join!(
        forgust_db::people::mr_assignees(&state.db, &id),
        forgust_db::people::mr_reviewers(&state.db, &id),
        mrdb::approvals(&state.db, m.id, p.id)
    )?;
    let assignees: Vec<i64> = assignees.into_iter().map(|(_, a)| a.id).collect();
    let reviewers: Vec<Reviewer> = reviewers.into_iter().map(|(_, r)| r).collect();
    let mut seen: Vec<i64> = reviewers.iter().map(|r| r.user.id).chain(approvals.iter().map(|a| a.user_id)).collect();
    seen.sort_unstable();
    seen.dedup();
    let around = m.author_id.iter().chain(&assignees).chain(&seen).copied().collect();
    let turns = Turns::of(state, principal, p, around).await?;
    let people = turns.people(&m.target_branch, m.author_id, &assignees, &seen);
    turns.told_by(status, m, &turns.facts(m, &reviewers, &people)).await
}

/// The merge requests that could be the viewer's to deal with, the ones updated last: past them, one is with the others.
const MINE: usize = 100;

/// A project's open merge requests, each in one group.
pub struct Sorted<'a> {
    turns: Turns<'a>,
    around: HashMap<i64, People>,
    /// The turns told so far, by the merge request's id.
    told: HashMap<i64, Turn>,
    /// Their ids, the last updated first.
    groups: HashMap<Group, Vec<i64>>,
}

impl Sorted<'_> {
    /// Each of `open` (the last updated first) where it goes.
    pub async fn of<'a>(state: &'a AppState, principal: &'a Principal, p: &'a Project, open: &[OpenOne]) -> ApiResult<Sorted<'a>> {
        let around = open.iter().flat_map(|m| m.author_id.iter().chain(&m.assignees).chain(&m.reviewers)).copied().collect();
        let turns = Turns::of(state, principal, p, around).await?;
        let around: HashMap<i64, People> =
            open.iter().map(|m| (m.id, turns.people(&m.target_branch, m.author_id, &m.assignees, &m.reviewers))).collect();
        let mut sorted = Sorted { turns, around, told: HashMap::new(), groups: HashMap::new() };
        // the only ones whose place depends on their checks
        let mine: Vec<i64> = open
            .iter()
            .filter(|m| sorted.around.get(&m.id).is_some_and(|who| !who.nobody() && who.may_be_mine()))
            .map(|m| m.id)
            .take(MINE)
            .collect();
        sorted.tell(&mine).await?;
        for m in open {
            let place = sorted.place(m);
            sorted.groups.entry(place).or_default().push(m.id);
        }
        Ok(sorted)
    }

    /// Where one of them goes.
    pub fn place(&self, m: &OpenOne) -> Group {
        let yours = self.told.get(&m.id).is_some_and(|t| t.yours);
        self.around.get(&m.id).map_or(Group::Others, |who| group(m.draft, who, yours))
    }

    /// Who is around one of them.
    pub fn people(&self, id: i64) -> Option<&People> {
        self.around.get(&id)
    }

    pub fn group(&self, g: Group) -> &[i64] {
        self.groups.get(&g).map(Vec::as_slice).unwrap_or_default()
    }

    /// Whose turn it is on each of these merge requests, a few asked at once; one that was merged or closed since is left out.
    pub async fn tell(&mut self, ids: &[i64]) -> ApiResult<()> {
        let ids: Vec<i64> = ids.iter().copied().filter(|id| !self.told.contains_key(id)).collect();
        if ids.is_empty() {
            return Ok(());
        }
        let state = self.turns.state;
        let (open, reviewers) = tokio::try_join!(mrdb::opened_by_ids(&state.db, &ids), forgust_db::people::mr_reviewers(&state.db, &ids))?;
        let reviewers: HashMap<i64, Vec<Reviewer>> = forgust_db::group_by_id(reviewers);
        let checks = Checks::of(state, self.turns.principal, self.turns.p, &open).await?;
        let nobody = People { me: self.turns.me, ..People::default() };
        let asked: Vec<_> = open
            .iter()
            .map(|m| {
                let (turns, checks, who) = (&self.turns, &checks, self.around.get(&m.id).unwrap_or(&nobody));
                let reviewers = reviewers.get(&m.id).map(Vec::as_slice).unwrap_or_default();
                async move { turns.turn(checks, m, reviewers, who).await.map(|t| (m.id, t)) }
            })
            .collect();
        let told: Vec<ApiResult<(i64, Turn)>> = futures::stream::iter(asked).buffered(AT_ONCE).collect().await;
        for t in told {
            let (id, turn) = t?;
            self.told.insert(id, turn);
        }
        Ok(())
    }

    /// What was told of one.
    pub fn turn(&self, id: i64) -> Option<&Turn> {
        self.told.get(&id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgust_db::access::{MAINTAINER, OWNER};

    const ME: i64 = 1;
    const BOB: i64 = 2;
    const CAROL: i64 = 3;

    fn status() -> MergeStatus {
        MergeStatus {
            can_merge: false,
            blockers: vec![],
            reasons: vec![],
            conflicts: vec![],
            fast_forward: true,
            approval_rules: vec![],
            reviews_awaited: 0,
            unresolved_threads: 0,
            head_sha: Some("a".into()),
            target_sha: Some("b".into()),
            user_can_merge: false,
            pipeline_status: None,
            pipeline_iid: None,
            pipelines: vec![],
            pipeline_required: false,
            merge_trains_enabled: false,
            train_position: None,
            can_leave_train: false,
            checking: false,
        }
    }

    fn reviewer(id: i64, state: &str) -> Reviewer {
        Reviewer {
            user: UserBrief { id, username: format!("u{id}"), name: format!("U{id}") },
            state: state.into(),
            review_note_id: None,
            changes_pending: state == "requested_changes",
            since: chrono::DateTime::UNIX_EPOCH,
        }
    }

    fn rule(given: i64) -> mr::RuleStatus {
        mr::RuleStatus { name: "one".into(), required: 1, min_access_level: "developer".into(), given, satisfied: given >= 1 }
    }

    /// One open merge request into a branch that `merges` protects, before anyone reads it.
    #[derive(Clone)]
    struct Case {
        author: Option<i64>,
        on_it: Vec<Person>,
        reviewers: Vec<Reviewer>,
        merges: Option<i16>,
        draft: bool,
        auto: bool,
        closed: bool,
    }

    /// Written by Bob, a Developer, into a branch that Developers merge into.
    fn bobs() -> Case {
        Case {
            author: Some(BOB),
            on_it: vec![Person { id: BOB, level: DEVELOPER }],
            reviewers: vec![],
            merges: Some(DEVELOPER),
            draft: false,
            auto: false,
            closed: false,
        }
    }

    /// Written by the viewer.
    fn mine() -> Case {
        Case { author: Some(ME), on_it: vec![Person { id: ME, level: DEVELOPER }], ..bobs() }
    }

    impl Case {
        fn people(&self, me: Option<Person>, level_of: &dyn Fn(i64) -> i16) -> People {
            let reviewers = self.reviewers.iter().map(|r| Person { id: r.user.id, level: level_of(r.user.id) }).collect();
            People { on_it: self.on_it.clone(), reviewers, merges: self.merges, me }
        }

        fn facts<'a>(&'a self, people: &'a People) -> Facts<'a> {
            let Case { author, draft, auto, closed, .. } = *self;
            Facts { author, draft, auto, closed, reviewers: &self.reviewers, people }
        }

        fn next(&self, s: &MergeStatus, people: &People) -> (Step, bool) {
            let level = people.me.map_or(0, |me| me.level);
            self.facts(people).next(&MergeStatus { user_can_merge: people.may_merge(level), ..clone(s) })
        }

        /// For the viewer, a Developer like everybody.
        fn told(&self, s: MergeStatus) -> (Step, bool) {
            self.next(&s, &self.people(Some(Person { id: ME, level: DEVELOPER }), &|_| DEVELOPER))
        }
    }

    fn clone(s: &MergeStatus) -> MergeStatus {
        MergeStatus {
            reasons: s.reasons.clone(),
            conflicts: s.conflicts.clone(),
            approval_rules: s
                .approval_rules
                .iter()
                .map(|r| mr::RuleStatus {
                    name: r.name.clone(),
                    required: r.required,
                    min_access_level: r.min_access_level.clone(),
                    given: r.given,
                    satisfied: r.satisfied,
                })
                .collect(),
            unresolved_threads: s.unresolved_threads,
            pipeline_status: s.pipeline_status.clone(),
            pipeline_required: s.pipeline_required,
            train_position: s.train_position,
            ..status()
        }
    }

    #[test]
    fn what_is_left_and_who_does_it() {
        let failed = || MergeStatus { pipeline_status: Some("failed".into()), ..status() };
        let running = || MergeStatus { pipeline_status: Some("running".into()), ..status() };
        let conflicts = || MergeStatus { conflicts: vec!["a".into()], reasons: vec![Blocker::Conflicts], ..status() };
        let threads = || MergeStatus { unresolved_threads: 2, ..status() };
        let short = || MergeStatus {
            approval_rules: vec![rule(0)],
            reasons: vec![Blocker::Approvals { rule: "one".into(), required: 1, given: 0 }],
            ..status()
        };
        let with = |c: Case, r: &[(i64, &str)]| Case { reviewers: r.iter().map(|(id, s)| reviewer(*id, s)).collect(), ..c };

        // whoever wrote it merges it, once nothing is left
        assert_eq!(mine().told(status()), (Step::Ready, true));
        assert_eq!(bobs().told(status()), (Step::Ready, false));
        // it merges by itself: nobody has to
        assert_eq!(Case { auto: true, ..mine() }.told(status()), (Step::Ready, false));

        // whoever wrote it corrects it
        for (s, step) in [(failed(), Step::Failed), (conflicts(), Step::Conflicts), (threads(), Step::Threads)] {
            assert_eq!(mine().told(clone(&s)), (step, true));
            assert_eq!(bobs().told(s), (step, false));
        }
        // while a pipeline runs, there may be something else to do
        assert_eq!(mine().told(running()), (Step::Running, false));
        assert_eq!(mine().told(MergeStatus { unresolved_threads: 1, ..running() }), (Step::Threads, true));
        assert_eq!(bobs().told(MergeStatus { unresolved_threads: 1, ..running() }), (Step::Running, false));

        // a review: whoever was asked, whatever else is left, a draft too
        assert_eq!(with(bobs(), &[(ME, "unreviewed")]).told(failed()), (Step::Review, true));
        assert_eq!(Case { draft: true, ..with(bobs(), &[(ME, "unreviewed")]) }.told(status()), (Step::Review, true));
        assert_eq!(with(mine(), &[(CAROL, "unreviewed")]).told(status()), (Step::Review, false));
        // given, it is not theirs any more
        assert_eq!(with(bobs(), &[(ME, "approved")]).told(status()), (Step::Ready, false));
        assert_eq!(with(bobs(), &[(ME, "reviewed"), (CAROL, "unreviewed")]).told(status()), (Step::Review, false));

        // changes: the author's, until they ask to look again
        assert_eq!(with(mine(), &[(CAROL, "requested_changes")]).told(status()), (Step::Changes, true));
        assert_eq!(with(bobs(), &[(ME, "requested_changes")]).told(status()), (Step::Changes, false));
        let mut again = with(mine(), &[(CAROL, "unreviewed")]);
        again.reviewers[0].changes_pending = true;
        assert_eq!(again.told(status()), (Step::Review, false));

        // nobody was asked, and an approval is missing; asked, and it is still missing
        assert_eq!(mine().told(short()), (Step::Reviewer, true));
        assert_eq!(bobs().told(short()), (Step::Reviewer, false));
        assert_eq!(with(mine(), &[(CAROL, "reviewed")]).told(short()), (Step::Approvals, true));
        assert_eq!(with(mine(), &[(CAROL, "unreviewed")]).told(short()), (Step::Review, false));

        // a draft waits for its author alone, whatever its checks say
        assert_eq!(Case { draft: true, ..mine() }.told(failed()), (Step::Draft, false));

        // another one first, a hold, the train: nobody's turn
        let one = |b: Blocker| MergeStatus { reasons: vec![b], ..status() };
        assert_eq!(mine().told(one(Blocker::After { iid: 5 })), (Step::After, false));
        assert_eq!(mine().told(one(Blocker::OnHold { by: None })), (Step::Hold, false));
        assert_eq!(mine().told(MergeStatus { train_position: Some(1), ..failed() }), (Step::Train, false));

        // required: none ran, or one waits for somebody; failed or running, it is said so
        let required = |s: Option<&str>| MergeStatus {
            pipeline_status: s.map(str::to_owned),
            pipeline_required: true,
            ..one(Blocker::Pipeline { status: s.map(str::to_owned) })
        };
        assert_eq!(mine().told(required(None)), (Step::NoPipeline, true));
        assert_eq!(mine().told(required(Some("manual"))), (Step::NoPipeline, true));
        assert_eq!(mine().told(required(Some("failed"))), (Step::Failed, true));
        assert_eq!(mine().told(required(Some("pending"))), (Step::Running, false));

        // archived: nothing is anyone's
        let shut = Case { closed: true, ..with(mine(), &[(ME, "unreviewed")]) };
        assert_eq!(shut.told(failed()), (Step::Failed, false));
        assert_eq!(Case { closed: true, ..mine() }.told(one(Blocker::Archived)), (Step::Blocked, false));
        assert_eq!(Case { closed: true, ..with(bobs(), &[(ME, "unreviewed")]) }.told(status()), (Step::Review, false));
    }

    /// Into a branch only Maintainers merge into.
    #[test]
    fn a_merge_only_maintainers_may_do() {
        let level = |id| if id == CAROL { MAINTAINER } else { DEVELOPER };
        let told = |c: &Case, me: i64, own: i16| {
            let people = c.people(Some(Person { id: me, level: own }), &level);
            (c.next(&status(), &people), people.may_be_mine())
        };
        // the author cannot land it alone: somebody else has to look at it
        let c = Case { merges: Some(MAINTAINER), ..bobs() };
        assert_eq!(told(&c, BOB, DEVELOPER).0, (Step::Reviewer, true));
        assert_eq!(told(&c, CAROL, MAINTAINER).0, (Step::Reviewer, false));
        // reviewed by one who may: they merge it
        let reviewed = Case { reviewers: vec![reviewer(CAROL, "approved")], ..c.clone() };
        assert_eq!(reviewed.facts(&reviewed.people(None, &level)).whose(Step::Ready), [CAROL]);
        assert_eq!(told(&reviewed, CAROL, MAINTAINER), ((Step::Ready, true), true));
        assert_eq!(told(&reviewed, BOB, DEVELOPER).0, (Step::Ready, false));
        assert_eq!(told(&reviewed, ME, MAINTAINER), ((Step::Ready, false), false));
        // reviewed by Developers alone: any Maintainer
        let by_a_developer = Case { reviewers: vec![reviewer(ME, "approved")], ..c };
        assert_eq!(told(&by_a_developer, 9, MAINTAINER), ((Step::Ready, true), true));
        assert_eq!(told(&by_a_developer, 9, DEVELOPER), ((Step::Ready, false), false));
    }

    /// A bot's, nobody asked: apart in the lists, and whoever may does what is left.
    #[test]
    fn a_bots_waits_for_whoever_may() {
        let c = Case { author: Some(99), on_it: vec![], ..bobs() };
        let told = |s: MergeStatus, level: i16| {
            let people = c.people(Some(Person { id: ME, level }), &|_| 0);
            let (step, yours) = c.next(&s, &people);
            (step, yours, group(false, &people, yours))
        };
        assert_eq!(told(status(), DEVELOPER), (Step::Ready, true, Group::Nobody));
        assert_eq!(told(status(), REPORTER), (Step::Ready, false, Group::Nobody));
        assert_eq!(
            told(MergeStatus { pipeline_status: Some("failed".into()), ..status() }, DEVELOPER),
            (Step::Failed, true, Group::Nobody)
        );
        let short = || MergeStatus { approval_rules: vec![rule(0)], ..status() };
        assert_eq!(told(short(), REPORTER), (Step::Review, true, Group::Nobody));
        assert_eq!(told(short(), 10), (Step::Review, false, Group::Nobody));
        // a draft is with the drafts
        assert_eq!(group(true, &c.people(None, &|_| 0), false), Group::Drafts);
    }

    /// Any merge request, seen by everybody: what is left is somebody's as long as one of them may do it,
    /// and only of those who may; whoever the rule leaves aside before reading its checks has nothing to do.
    #[test]
    fn nothing_waits_for_nobody() {
        // the same numbers at each run
        let mut seed: u64 = 20_261_230;
        let mut dice = |n: u64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) % n
        };
        let mut seen: HashMap<(Step, bool), usize> = HashMap::new();
        for _ in 0..60_000 {
            // who is of the project, by id: none is an administrator
            let levels: Vec<i16> = (0..5).map(|_| [0, 10, REPORTER, DEVELOPER, MAINTAINER, OWNER][dice(6) as usize]).collect();
            let level = |id: i64| levels[id as usize];
            let author = [Some(0), Some(1), Some(99)][dice(3) as usize];
            let mut on_it: Vec<Person> =
                author.filter(|a| *a < 5 && level(*a) >= DEVELOPER).map(|id| Person { id, level: level(id) }).into_iter().collect();
            if dice(4) == 0 {
                on_it.push(Person { id: 2, level: level(2) });
            }
            let states = ["unreviewed", "reviewed", "requested_changes", "approved"];
            let mut reviewers = Vec::new();
            for id in 3..5 {
                if dice(2) == 0 {
                    reviewers.push(reviewer(id, states[dice(4) as usize]));
                }
            }
            let c = Case {
                author,
                on_it,
                reviewers,
                merges: [Some(DEVELOPER), Some(MAINTAINER), None][dice(3) as usize],
                draft: dice(8) == 0,
                auto: dice(8) == 0,
                closed: dice(12) == 0,
            };
            let pipeline = [None, Some("success"), Some("failed"), Some("canceled"), Some("running"), Some("manual")][dice(6) as usize];
            let required = dice(2) == 0;
            let mut reasons = vec![];
            if required && pipeline != Some("success") {
                reasons.push(Blocker::Pipeline { status: pipeline.map(str::to_owned) });
            }
            let others = [
                Blocker::Conflicts,
                Blocker::After { iid: 5 },
                Blocker::OnHold { by: None },
                Blocker::Findings { count: 1 },
                Blocker::SourceGone { branch: "x".into() },
            ];
            reasons.extend(others.into_iter().filter(|_| dice(10) == 0));
            let short = dice(4) == 0;
            let s = MergeStatus {
                conflicts: if reasons.contains(&Blocker::Conflicts) { vec!["a".into()] } else { vec![] },
                approval_rules: if short { vec![rule(0)] } else { vec![] },
                unresolved_threads: if dice(5) == 0 { 1 } else { 0 },
                pipeline_status: pipeline.map(str::to_owned),
                pipeline_required: required,
                train_position: (dice(20) == 0).then_some(1),
                reasons,
                ..status()
            };
            let told: Vec<(i64, Step, bool)> = (0..5)
                .map(|id| {
                    let people = c.people(Some(Person { id, level: level(id) }), &level);
                    let (step, yours) = c.next(&s, &people);
                    // sorted without its checks, it must not have been theirs
                    assert!(!yours || people.nobody() || people.may_be_mine(), "{step:?}");
                    // those it names are those it is told to; a draft is its author's, who has not said that it is ready
                    let whose = c.facts(&people).whose(step);
                    assert!(whose.is_empty() || step == Step::Draft || whose.contains(&id) == yours, "{step:?}: {whose:?}, not {id}");
                    (id, step, yours)
                })
                .collect();
            let (step, none) = c.next(&s, &c.people(None, &level));
            assert!(!none, "signed out");
            for (id, step, yours) in &told {
                *seen.entry((*step, *yours)).or_default() += 1;
                let may = match step {
                    Step::Review => true,
                    Step::Ready => c.merges.is_some_and(|l| level(*id) >= l),
                    _ => level(*id) >= DEVELOPER,
                };
                assert!(!yours || (may && !c.closed), "{step:?} is not for {id}");
                if *step == Step::Ready {
                    assert!(s.reasons.is_empty() && !short && !matches!(pipeline, Some("failed" | "canceled" | "running")));
                }
            }
            // somebody could do it: it is somebody's
            let able = match step {
                Step::Conflicts
                | Step::Failed
                | Step::Changes
                | Step::Threads
                | Step::Reviewer
                | Step::Approvals
                | Step::NoPipeline
                | Step::Findings => levels.iter().any(|l| *l >= DEVELOPER),
                Step::Review => levels.iter().any(|l| *l >= REPORTER) || c.reviewers.iter().any(|r| r.state == "unreviewed"),
                Step::Ready => !c.auto && c.merges.is_some_and(|least| levels.iter().any(|l| *l >= least)),
                _ => false,
            };
            // asked for a review, one who wrote it has none to give; the drawn cases never do that
            assert!(c.closed || !able || told.iter().any(|(_, _, yours)| *yours), "{step:?} waits for nobody");
        }
        // every step was drawn, and each that somebody does was somebody's
        for step in [
            Step::Review,
            Step::Conflicts,
            Step::Failed,
            Step::Changes,
            Step::Threads,
            Step::Reviewer,
            Step::Approvals,
            Step::NoPipeline,
            Step::Findings,
            Step::Ready,
        ] {
            assert!(seen.contains_key(&(step, true)) && seen.contains_key(&(step, false)), "{step:?}: {seen:?}");
        }
        for step in [Step::Draft, Step::Train, Step::BranchGone, Step::After, Step::Hold, Step::Running, Step::Blocked] {
            assert!(seen.contains_key(&(step, false)) && !seen.contains_key(&(step, true)), "{step:?}: {seen:?}");
        }
    }
}
