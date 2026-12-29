//! The branches page: which of a project's branches are the viewer's, which are in progress, whose
//! work is in another branch already, and which nobody has touched for months. Worked out over all of
//! them, however many there are, so that a count is the project's and not a page's.

use std::collections::{HashMap, HashSet};

use forgust_db::merge_requests::BranchUses;
use forgust_db::projects::Project;
use forgust_storage::{CommitSummary, RefInfo, TrunkFilter};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::graph::{Branch, LINE, kept};
use super::versions::Version;
use crate::auth::Principal;
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, ResponseCache};

/// The seconds without a commit after which a branch is quiet: three months.
const QUIET: i64 = 90 * 24 * 3600;

/// The names of branches that go on, whatever was merged of them.
const LASTING: &[&str] = &[
    "beta",
    "canary",
    "dev",
    "develop",
    "development",
    "gh-pages",
    "main",
    "master",
    "next",
    "nightly",
    "preprod",
    "prod",
    "production",
    "stable",
    "staging",
    "trunk",
];

/// What a branch is to whoever looks at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum BranchGroup {
    /// The viewer's: they pushed to it, wrote its last commit, or opened a merge request from it.
    Mine,
    /// The others being worked on.
    Active,
    /// Its work is in another branch, which its merge request went into, or in the default branch: deleting it loses
    /// nothing. Never a protected branch, one that merge requests go into, one that goes on by its name (`develop`,
    /// `release/1.2`), nor one that a merge request or a schedule still uses.
    Merged,
    /// No commit for three months, nor a push of the viewer's.
    Quiet,
}

/// Whoever looks, by what makes a branch theirs.
struct Me {
    id: i64,
    /// Their confirmed addresses, lowercase.
    emails: HashSet<String>,
    /// The branches they pushed to, and when they last did.
    pushed: HashMap<String, i64>,
}

/// What is known of a project's branches, to say what each one is.
#[derive(Default)]
struct Known {
    uses: BranchUses,
    protected: HashSet<String>,
    /// Those whose merge request was merged as they are now, and those the default branch has.
    merged: HashSet<String>,
    /// The commits of the default branch's own line, among those the branches are at.
    line: HashSet<String>,
    me: Option<Me>,
    now: i64,
}

impl Known {
    /// Whether it is more than someone's work: it stays, whatever was merged.
    fn stays(&self, name: &str) -> bool {
        self.protected.contains(name)
            || self.uses.bases.contains(name)
            || LASTING.contains(&name.to_ascii_lowercase().as_str())
            || Version::of(name).is_some_and(|v| v.is_line())
    }

    fn group(&self, name: &str, commit: Option<&CommitSummary>) -> BranchGroup {
        let stays = self.stays(name);
        let used = self.uses.open.contains_key(name) || self.uses.scheduled.contains(name);
        if self.merged.contains(name) && !stays && !used {
            return BranchGroup::Merged;
        }
        let pushed = self.me.as_ref().and_then(|me| me.pushed.get(name).copied());
        let last = commit.map_or(0, |c| c.committed_at).max(pushed.unwrap_or(0));
        if self.now - last > QUIET {
            return BranchGroup::Quiet;
        }
        let mine = self.me.as_ref().is_some_and(|me| {
            let opened = self.uses.open.get(name) == Some(&Some(me.id));
            // a commit of the default branch's is there since the branch was made: it says nothing of it
            let wrote = commit.is_some_and(|c| me.emails.contains(&c.author_email.to_lowercase()) && !self.line.contains(&c.id));
            opened || pushed.is_some() || wrote
        });
        if mine && !stays { BranchGroup::Mine } else { BranchGroup::Active }
    }
}

/// A project's branches, each in its place, the last changed first.
#[derive(Default)]
pub struct Sorted {
    pub default: Option<RefInfo>,
    pub mine: Vec<RefInfo>,
    pub active: Vec<RefInfo>,
    pub merged: Vec<RefInfo>,
    pub quiet: Vec<RefInfo>,
}

impl Sorted {
    pub fn group(self, group: BranchGroup) -> Vec<RefInfo> {
        match group {
            BranchGroup::Mine => self.mine,
            BranchGroup::Active => self.active,
            BranchGroup::Merged => self.merged,
            BranchGroup::Quiet => self.quiet,
        }
    }
}

/// Where branches are, among the refs.
pub const HEADS: &str = "refs/heads/";

/// A branch's name, from its ref.
pub fn short(r: &RefInfo) -> &str {
    r.name.strip_prefix(HEADS).unwrap_or(&r.name)
}

/// The branches whose commits all came to the default one by a merge, whoever made it and however, and
/// the commits of the default one's own line that branches are at. A branch at one of those was made
/// from it and has nothing yet: nothing was merged.
async fn in_default(state: &AppState, project: i64, default: &RefInfo, refs: &[RefInfo]) -> ApiResult<(HashSet<String>, HashSet<String>)> {
    let head = default.target.as_str();
    let line = Branch { state, project, name: short(default), head }.without(None, &TrunkFilter::default()).await?;
    let on_line: HashSet<&str> = line.iter().map(String::as_str).collect();
    let on_line: HashSet<String> = refs.iter().filter(|r| on_line.contains(r.target.as_str())).map(|r| r.target.clone()).collect();
    let mut hash = Sha256::new();
    for r in refs {
        hash.update(format!("{} {}\n", r.target, r.name));
    }
    let key = ResponseCache::key(project, "branches-in", &[head, &hex::encode(hash.finalize())]);
    let read = async {
        let mut inside: HashSet<String> = state.storage.branches_in(project, head).await?.into_iter().collect();
        // a line too long to be read whole: under its last commit read, a branch may be at one of its own too
        if let Some(last) = line.last().filter(|_| line.len() == LINE) {
            for name in state.storage.branches_in(project, last).await? {
                inside.remove(&name);
            }
        }
        for r in refs.iter().filter(|r| on_line.contains(&r.target)) {
            inside.remove(short(r));
        }
        Ok(inside)
    };
    Ok((kept(state, key, read).await?, on_line))
}

/// All the branches of a project, sorted for `viewer`.
pub async fn sorted(state: &AppState, viewer: &Principal, p: &Project) -> ApiResult<Sorted> {
    let mut refs = state.storage.refs(p.id, HEADS).await?;
    let default = p.default_branch.as_deref().and_then(|d| refs.iter().position(|r| short(r) == d)).map(|at| refs.remove(at));
    let names: Vec<String> = refs.iter().map(|r| short(r).to_string()).collect();
    let tips: Vec<String> = refs.iter().map(|r| r.target.clone()).collect();
    let db = &state.db;
    let user = viewer.direct_user();
    let by_requests = async { Ok::<_, ApiError>(forgust_db::merge_requests::merged_at(db, p.id, &names, &tips).await?) };
    let by_hand = async {
        match &default {
            Some(d) => in_default(state, p.id, d, &refs).await,
            None => Ok(Default::default()),
        }
    };
    let uses = async { Ok(forgust_db::merge_requests::branch_uses(db, p.id).await?) };
    let rules = async { Ok(forgust_db::protected_branches::list(db, p.id).await?) };
    let me = async {
        let Some(u) = user else { return Ok(None) };
        let emails = forgust_db::user_emails::confirmed(db, u.id).await?.into_iter().collect();
        let pushed = forgust_db::contributions::branches_of(db, u.id, p.id).await?;
        let pushed = pushed.into_iter().map(|b| (b.name, b.pushed_at.timestamp())).collect();
        Ok(Some(Me { id: u.id, emails, pushed }))
    };
    let (by_requests, (inside, line), uses, rules, me) = tokio::try_join!(by_requests, by_hand, uses, rules, me)?;

    let there: HashSet<&str> = names.iter().map(String::as_str).chain(default.as_ref().map(short)).collect();
    // what it went into may be gone, and its work with it
    let merged = by_requests.into_iter().filter(|m| there.contains(m.target_branch.as_str())).map(|m| m.source_branch);
    let protected = forgust_db::protected_branches::any_matching(&rules);
    let known = Known {
        protected: names.iter().filter(|n| protected(n)).cloned().collect(),
        merged: merged.chain(inside).collect(),
        now: chrono::Utc::now().timestamp(),
        uses,
        line,
        me,
    };
    let mut out = Sorted { default, ..Sorted::default() };
    // where one left off comes first: a branch made of an old commit, or pushed again as it was, is not old
    if let Some(me) = &known.me {
        refs.sort_by_key(|r| {
            let pushed = me.pushed.get(short(r)).copied().unwrap_or(0);
            std::cmp::Reverse(r.commit.as_ref().map_or(0, |c| c.committed_at).max(pushed))
        });
    }
    for r in refs {
        let group = match known.group(short(&r), r.commit.as_ref()) {
            BranchGroup::Mine => &mut out.mine,
            BranchGroup::Active => &mut out.active,
            BranchGroup::Merged => &mut out.merged,
            BranchGroup::Quiet => &mut out.quiet,
        };
        group.push(r);
    }
    Ok(out)
}

/// A branch, and the commit it was seen at.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Deserialize, ToSchema)]
pub struct SeenBranch {
    pub name: String,
    pub commit: String,
}

/// Which of the merged branches went, and which stayed.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeletedBranches {
    pub deleted: Vec<String>,
    /// Those asked for that are not merged any more, or not at the commit they were seen at: something was pushed
    /// since, or a merge request opened.
    pub kept: Vec<String>,
}

/// Delete those of `asked` whose work is in another branch, all or none. What each one is gets worked out again
/// here: a page may have been open for long.
pub async fn delete_merged(state: &AppState, principal: &Principal, p: &Project, asked: Vec<SeenBranch>) -> ApiResult<DeletedBranches> {
    crate::services::repo_mirrors::require_write(state, principal, p).await?;
    let merged = sorted(state, principal, p).await?.merged;
    let merged: HashSet<(&str, &str)> = merged.iter().map(|r| (short(r), r.target.as_str())).collect();
    let mut seen = HashSet::new();
    let (go, stay): (Vec<SeenBranch>, Vec<SeenBranch>) =
        asked.into_iter().filter(|b| seen.insert(b.name.clone())).partition(|b| merged.contains(&(b.name.as_str(), b.commit.as_str())));
    let kept = stay.into_iter().map(|b| b.name).collect();
    if go.is_empty() {
        return Ok(DeletedBranches { deleted: vec![], kept });
    }
    super::edits::delete_branches(state, principal, p.id, &go).await?;
    let deleted: Vec<String> = go.into_iter().map(|b| b.name).collect();
    let details = json!({ "count": deleted.len(), "branches": deleted });
    super::audit(state, principal, "merged_branches_deleted", Some(("project", p.id)), details, None).await;
    Ok(DeletedBranches { deleted, kept })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 3600;
    const NOW: i64 = 1_000 * DAY;

    fn at(id: &str, email: &str, days_ago: i64) -> CommitSummary {
        CommitSummary { id: id.into(), author_email: email.into(), committed_at: NOW - days_ago * DAY, ..Default::default() }
    }

    fn names(l: &[&str]) -> HashSet<String> {
        l.iter().map(|s| s.to_string()).collect()
    }

    /// Ada (1) looks; `main` has the commit `m1` on its own line.
    fn known() -> Known {
        Known {
            uses: BranchUses {
                bases: names(&["epic"]),
                open: [("feat/open".to_string(), Some(1)), ("feat/theirs".to_string(), Some(2))].into(),
                scheduled: names(&["scan"]),
            },
            protected: names(&["eu"]),
            merged: names(&["feat/done", "feat/open", "scan", "epic", "eu", "Staging", "release/1.2", "old/done"]),
            line: names(&["m1"]),
            me: Some(Me {
                id: 1,
                emails: names(&["ada@example.com"]),
                pushed: [("feat/helped".to_string(), NOW - DAY), ("old/pushed".to_string(), NOW - DAY)].into(),
            }),
            now: NOW,
        }
    }

    #[test]
    fn each_branch_is_in_one_group() {
        let k = known();
        let of = |name: &str, c: CommitSummary| k.group(name, Some(&c));
        assert_eq!(of("feat/done", at("a", "bob@example.com", 1)), BranchGroup::Merged);
        // however old, what is merged is said to be
        assert_eq!(of("old/done", at("a", "bob@example.com", 400)), BranchGroup::Merged);
        assert_eq!(of("feat/x", at("a", "bob@example.com", 1)), BranchGroup::Active);
        assert_eq!(of("feat/x", at("a", "bob@example.com", 91)), BranchGroup::Quiet);
        assert_eq!(of("feat/x", at("a", "bob@example.com", 89)), BranchGroup::Active);
        // git gave no commit (a branch at something else): as old as can be
        assert_eq!(k.group("odd", None), BranchGroup::Quiet);
    }

    #[test]
    fn mine_is_what_i_wrote_pushed_or_opened() {
        let k = known();
        let of = |name: &str, c: CommitSummary| k.group(name, Some(&c));
        assert_eq!(of("feat/x", at("a", "Ada@Example.com", 1)), BranchGroup::Mine);
        assert_eq!(of("feat/helped", at("a", "bob@example.com", 1)), BranchGroup::Mine);
        assert_eq!(of("feat/open", at("a", "bob@example.com", 1)), BranchGroup::Mine);
        assert_eq!(of("feat/theirs", at("a", "bob@example.com", 1)), BranchGroup::Active);
        // just made from the default branch, whose last commit is mine: whoever made it did not write it
        assert_eq!(of("feat/new", at("m1", "ada@example.com", 1)), BranchGroup::Active);
        // pushed yesterday, a commit written long ago
        assert_eq!(of("old/pushed", at("a", "bob@example.com", 200)), BranchGroup::Mine);
        // nobody signed in: nothing is theirs
        let k = Known { me: None, ..known() };
        assert_eq!(k.group("feat/helped", Some(&at("a", "ada@example.com", 1))), BranchGroup::Active);
    }

    #[test]
    fn what_is_still_used_is_never_offered_for_deletion() {
        let k = known();
        let of = |name: &str, days| k.group(name, Some(&at("a", "ada@example.com", days)));
        // merged once, and again on its way
        assert_eq!(of("feat/open", 1), BranchGroup::Mine);
        assert_eq!(of("feat/open", 200), BranchGroup::Quiet);
        // a schedule runs it
        assert_eq!(of("scan", 1), BranchGroup::Mine);
        // others merge into it, a rule protects it, or it goes on by its name: nobody's
        for name in ["epic", "eu", "Staging", "release/1.2"] {
            assert_eq!(of(name, 1), BranchGroup::Active, "{name}");
            assert_eq!(of(name, 200), BranchGroup::Quiet, "{name}");
        }
    }
}
