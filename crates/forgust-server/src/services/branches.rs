//! The branches page: which of a project's branches are the viewer's, which are in progress, whose
//! work the default one has already, and which nobody has touched for months. Worked out over all of
//! them, however many there are, so that a count is the project's and not a page's.

use std::collections::{HashMap, HashSet};

use forgust_db::merge_requests::{BranchUses, OfBranch};
use forgust_db::projects::Project;
use forgust_storage::{CommitSummary, RefInfo, is_valid_oid};
use futures::{StreamExt, TryStreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use utoipa::ToSchema;

use super::graph::{AT_ONCE, kept};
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
    /// The viewer's: they wrote its last commit, opened a merge request from it, or pushed to it in the last three
    /// months (since it was last merged, and not where the merge request open from it is somebody else's).
    Mine,
    /// The others being worked on.
    Active,
    /// The default branch has its work, by its merge request or by its commits: deleting it loses nothing. Never a
    /// branch that was just made and has nothing yet, a protected one, one that merge requests go into, one that goes
    /// on by its name (`develop`, `release/1.2`), nor one that a merge request or a schedule still uses.
    Merged,
    /// No commit for three months, nor a push of the viewer's.
    Quiet,
}

/// Whoever looks, by what makes a branch theirs.
struct Me {
    id: i64,
    /// Their confirmed addresses, lowercase.
    emails: HashSet<String>,
    /// The branches they pushed to of late, and when they last did.
    pushed: HashMap<String, i64>,
}

/// What is known of a project's branches, to say what each one is.
#[derive(Default)]
struct Known {
    uses: BranchUses,
    protected: HashSet<String>,
    /// Those whose work the default branch has.
    landed: HashSet<String>,
    /// The commits of the own line of a branch that stays, among those the branches are at.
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
        let opened = self.uses.open.get(name);
        if self.landed.contains(name) && !stays && opened.is_none() && !self.uses.scheduled.contains(name) {
            return BranchGroup::Merged;
        }
        let me = self.me.as_ref();
        let own = me.is_some_and(|me| opened == Some(&Some(me.id)));
        // from a branch whose merge request is somebody else's, a push was for them: a rebase by its button, a stack's
        let pushed = me.filter(|_| own || opened.is_none()).and_then(|me| me.pushed.get(name).copied());
        let last = commit.map_or(0, |c| c.committed_at).max(pushed.unwrap_or(0));
        if self.now - last > QUIET {
            return BranchGroup::Quiet;
        }
        // a commit of the branch it was made from was there before it: it says nothing of whose it is
        let wrote = |me: &Me| commit.is_some_and(|c| me.emails.contains(&c.author_email.to_lowercase()) && !self.line.contains(&c.id));
        if (own || pushed.is_some() || me.is_some_and(wrote)) && !stays { BranchGroup::Mine } else { BranchGroup::Active }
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
    pub merges: Merges,
}

impl Sorted {
    pub fn group(self, group: BranchGroup) -> (Vec<RefInfo>, Merges) {
        let refs = match group {
            BranchGroup::Mine => self.mine,
            BranchGroup::Active => self.active,
            BranchGroup::Merged => self.merged,
            BranchGroup::Quiet => self.quiet,
        };
        (refs, self.merges)
    }
}

/// Where branches are, among the refs.
pub const HEADS: &str = "refs/heads/";

/// A branch's name, from its ref.
pub fn short(r: &RefInfo) -> &str {
    r.name.strip_prefix(HEADS).unwrap_or(&r.name)
}

/// A name for these, in the key of what git says of them.
fn digest<'a>(parts: impl IntoIterator<Item = &'a str>) -> String {
    let mut hash = Sha256::new();
    for part in parts {
        hash.update(part);
        hash.update("\n");
    }
    hex::encode(hash.finalize())
}

/// Which of these merges the commit `head` has.
async fn had(state: &AppState, project: i64, head: &str, merges: impl Iterator<Item = &OfBranch>) -> ApiResult<HashSet<String>> {
    let mut commits: Vec<String> = merges.filter_map(|m| m.merge_commit_sha.clone()).filter(|c| is_valid_oid(c)).collect();
    commits.sort_unstable();
    commits.dedup();
    if commits.is_empty() {
        return Ok(HashSet::new());
    }
    let key = ResponseCache::key(project, "merges-in", &[head, &digest(commits.iter().map(String::as_str))]);
    kept(state, key, async { Ok(state.storage.had_by(project, head, &commits).await?.into_iter().collect()) }).await
}

/// The merge requests that merged branches as they are now.
#[derive(Default)]
pub struct Merges {
    /// Those the default branch has the work of, whatever branch they went into.
    landed: HashMap<String, OfBranch>,
    /// The others, the newest first.
    elsewhere: HashMap<String, Vec<OfBranch>>,
}

impl Merges {
    /// Those of these branches; `head`: the default one's commit.
    pub async fn of(state: &AppState, project: i64, head: Option<&str>, refs: &[RefInfo]) -> ApiResult<Self> {
        let (names, tips): (Vec<String>, Vec<String>) = refs.iter().map(|r| (short(r).to_string(), r.target.clone())).unzip();
        let found = forgust_db::merge_requests::merged_at(&state.db, project, &names, &tips).await?;
        let there = match head {
            Some(head) => had(state, project, head, found.iter()).await?,
            None => HashSet::new(),
        };
        let mut out = Merges::default();
        for m in found {
            if out.landed.contains_key(&m.source_branch) {
                continue;
            }
            if m.merge_commit_sha.as_ref().is_some_and(|c| there.contains(c)) {
                out.elsewhere.remove(&m.source_branch);
                out.landed.insert(m.source_branch.clone(), m);
            } else {
                out.elsewhere.entry(m.source_branch.clone()).or_default().push(m);
            }
        }
        Ok(out)
    }

    /// Whether the default branch has the work of this one, by its merge request.
    pub fn landed(&self, name: &str) -> bool {
        self.landed.contains_key(name)
    }

    /// The merge request each of these branches was merged by, while its work is still where that took it: a branch it
    /// went into may be gone since, or have been reset, and the work with it.
    pub async fn still(&self, state: &AppState, project: i64, names: &[String]) -> ApiResult<HashMap<String, OfBranch>> {
        let mut out: HashMap<String, OfBranch> =
            names.iter().filter_map(|n| self.landed.get(n)).map(|m| (m.source_branch.clone(), m.clone())).collect();
        let mut into: HashMap<&str, Vec<&OfBranch>> = HashMap::new();
        for m in names.iter().filter_map(|n| self.elsewhere.get(n)).flatten() {
            into.entry(&m.target_branch).or_default().push(m);
        }
        let check = async |(target, merges): (&str, Vec<&OfBranch>)| {
            let Some(head) = state.storage.resolve(project, &format!("{HEADS}{target}")).await? else { return Ok(vec![]) };
            let there = had(state, project, &head, merges.iter().copied()).await?;
            let kept = |m: &OfBranch| m.merge_commit_sha.as_ref().is_some_and(|c| there.contains(c));
            Ok::<_, ApiError>(merges.into_iter().filter(|m| kept(m)).cloned().collect())
        };
        let checked: Vec<Vec<OfBranch>> = stream::iter(into.into_iter().map(check)).buffered(AT_ONCE).try_collect().await?;
        for m in checked.into_iter().flatten() {
            // one merged into several keeps the last
            if out.get(&m.source_branch).is_none_or(|o| o.iid < m.iid) {
                out.insert(m.source_branch.clone(), m);
            }
        }
        Ok(out)
    }
}

/// All the branches of a project, sorted for `viewer`.
pub async fn sorted(state: &AppState, viewer: &Principal, p: &Project) -> ApiResult<Sorted> {
    let mut refs = state.storage.refs(p.id, HEADS).await?;
    let default = p.default_branch.as_deref().and_then(|d| refs.iter().position(|r| short(r) == d)).map(|at| refs.remove(at));
    let head = default.as_ref().map(|d| d.target.as_str());
    let db = &state.db;
    let user = viewer.direct_user();
    let now = chrono::Utc::now();
    let all = digest(refs.iter().flat_map(|r| [r.target.as_str(), r.name.as_str()]));
    // those all of whose commits the default one has, whoever merged them and however
    let inside = async {
        let Some(head) = head else { return Ok(HashSet::new()) };
        let key = ResponseCache::key(p.id, "branches-in", &[head, &all]);
        let read = async { Ok(state.storage.branches_in(p.id, head).await?.into_iter().collect::<HashSet<(String, String)>>()) };
        kept(state, key, read).await
    };
    let uses = async { Ok(forgust_db::merge_requests::branch_uses(db, p.id).await?) };
    let rules = async { Ok(forgust_db::protected_branches::list(db, p.id).await?) };
    let me = async {
        let Some(u) = user else { return Ok::<_, ApiError>(None) };
        let emails = forgust_db::user_emails::confirmed(db, u.id).await?.into_iter().collect();
        let pushed = forgust_db::contributions::branches_of(db, u.id, p.id, now - chrono::Duration::seconds(QUIET)).await?;
        let pushed = pushed.into_iter().map(|b| (b.name, b.pushed_at.timestamp())).collect();
        Ok(Some(Me { id: u.id, emails, pushed }))
    };
    let (merges, inside, uses, rules, me) = tokio::try_join!(Merges::of(state, p.id, head, &refs), inside, uses, rules, me)?;

    let protected = forgust_db::protected_branches::any_matching(&rules);
    let protected = refs.iter().map(short).filter(|n| protected(n)).map(str::to_string).collect();
    let mut known = Known { uses, protected, me, now: now.timestamp(), ..Known::default() };
    if let Some(head) = head {
        // at a commit of the own line of one that stays, a branch was made from it and has nothing of its own yet:
        // nothing was merged
        let mut stay: Vec<String> = refs.iter().filter(|r| known.stays(short(r))).map(|r| r.target.clone()).collect();
        stay.push(head.to_string());
        stay.sort_unstable();
        stay.dedup();
        let tips: Vec<String> = refs.iter().map(|r| r.target.clone()).collect();
        let key = ResponseCache::key(p.id, "branches-on", &[&digest(stay.iter().map(String::as_str)), &all]);
        known.line = kept(state, key, async { Ok(state.storage.on_lines(p.id, &stay, &tips).await?.into_iter().collect()) }).await?;
        let by_hand = |r: &&RefInfo| !known.line.contains(&r.target) && inside.contains(&(short(r).to_string(), r.target.clone()));
        let names = refs.iter().filter(|r| merges.landed(short(r)) || by_hand(r)).map(|r| short(r).to_string());
        known.landed = names.collect();
    }
    let mut out = Sorted { default, merges, ..Sorted::default() };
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

/// Which of the branches went, and which stayed.
#[derive(Debug, Serialize, ToSchema)]
pub struct DeletedBranches {
    pub deleted: Vec<String>,
    /// Those asked for that are not merged any more, or not at the commit they were seen at: something was pushed
    /// since, or a merge request opened.
    pub kept: Vec<String>,
}

/// Delete those of `asked` whose work the default branch has, all or none. What each one is gets worked out again here:
/// a page may have been open for long.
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
                open: [("feat/open", Some(1)), ("feat/theirs", Some(2)), ("old/theirs", None)].map(|(n, by)| (n.to_string(), by)).into(),
                scheduled: names(&["scan"]),
            },
            protected: names(&["eu"]),
            landed: names(&["feat/done", "feat/open", "scan", "epic", "eu", "Staging", "release/1.2", "old/done"]),
            line: names(&["m1"]),
            me: Some(Me {
                id: 1,
                emails: names(&["ada@example.com"]),
                pushed: ["feat/helped", "feat/theirs", "old/pushed", "old/theirs"].map(|n| (n.to_string(), NOW - DAY)).into(),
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
        // the merge request is somebody else's: rebased for them, not mine; mine once I write there
        assert_eq!(of("feat/theirs", at("a", "bob@example.com", 1)), BranchGroup::Active);
        assert_eq!(of("feat/theirs", at("a", "ada@example.com", 1)), BranchGroup::Mine);
        assert_eq!(of("old/theirs", at("a", "bob@example.com", 200)), BranchGroup::Quiet);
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
