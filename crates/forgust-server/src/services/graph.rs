//! A branch's own line of commits, as the commits page tells it: the merge request each came by,
//! what production or the last release has of it, and where the work that comes into it leaves it.
//!
//! What git says of commits is kept by their ids; what the database says is read each time.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Duration;

use bytes::Bytes;
use chrono::{DateTime, Utc};
use forgust_db::environments::Running;
use forgust_db::merge_requests::{self as mrdb, Merged};
use forgust_db::releases::Release;
use forgust_storage::{CommitInfo, TrunkFilter, TrunkPage};
use futures::{StreamExt, stream};
use serde::Serialize;
use serde::de::DeserializeOwned;
use utoipa::ToSchema;

use super::bot::labels::{is_breaking, title_type};
use crate::error::{ApiError, ApiResult};
use crate::state::{AppState, ResponseCache};

/// The git processes one page has at once.
pub const AT_ONCE: usize = 8;
/// How long a search in the history goes on before it says where it stopped.
const SEARCH: Duration = Duration::from_secs(3);
/// The commits read one by one: a merge request's, those production does not have.
pub const MANY: usize = 1000;
/// The commits of a line that are counted, and read at once.
pub const LINE: usize = 20_000;
/// The releases among which the branch's last one is looked for.
const RELEASES: i64 = 20;

/// What git says of commits, kept by their ids.
pub async fn kept<T: Serialize + DeserializeOwned>(
    state: &AppState,
    key: String,
    read: impl Future<Output = ApiResult<T>>,
) -> ApiResult<T> {
    if let Some(b) = state.cache.get(&key).await
        && let Ok(v) = serde_json::from_slice(&b)
    {
        return Ok(v);
    }
    let v = read.await?;
    state.cache.put(key, Bytes::from(serde_json::to_vec(&v).map_err(|e| ApiError::Internal(e.into()))?)).await;
    Ok(v)
}

/// Commits of a branch's own line, newest first, and the merge requests they came by.
#[derive(Default)]
pub struct Line {
    pub commits: Vec<CommitInfo>,
    /// Of each commit, its merge request's place in `merged`.
    pub by: Vec<Option<usize>>,
    pub merged: Vec<Merged>,
    /// The commit to go on from.
    pub next: Option<String>,
}

impl Line {
    fn ids(&self) -> Vec<String> {
        self.commits.iter().map(|c| c.id.clone()).collect()
    }

    /// What its `newest` commits are, change by change: a merge request is one, however many it put there.
    fn changes(&self, newest: usize) -> Vec<Change> {
        self.changes_among(0..newest)
    }

    /// What its commits at these places are, change by change.
    fn changes_among(&self, among: Range<usize>) -> Vec<Change> {
        let mut changes: Vec<Change> = Vec::new();
        let mut places: HashMap<usize, usize> = HashMap::new();
        for (c, by) in self.commits.iter().zip(&self.by).take(among.end).skip(among.start) {
            let breaking = is_breaking(&c.subject, &c.body);
            if let Some(at) = by.and_then(|m| places.get(&m)) {
                changes[*at].breaking |= breaking;
                continue;
            }
            let change = Change { title: c.subject.clone(), commit: c.id.clone(), breaking, merge_request: None, update: false };
            changes.push(match by.map(|m| &self.merged[m]) {
                Some(m) => Change {
                    title: m.title.clone(),
                    breaking: breaking || is_breaking(&m.title, ""),
                    merge_request: Some(m.iid),
                    update: is_update(&m.source_branch),
                    ..change
                },
                None => change,
            });
            if let Some(m) = by {
                places.insert(*m, changes.len() - 1);
            }
        }
        changes
    }

    /// The breaking changes among its `newest` commits: a merge request is one, by its title or by one of its commits.
    fn breaking(&self, newest: usize) -> usize {
        self.changes(newest).iter().filter(|c| c.breaking).count()
    }

    /// Down to the last of `newest`, the first commits of the branch's line: what is under them is left out.
    pub fn within(&mut self, newest: &[String]) {
        let newest: HashSet<&String> = newest.iter().collect();
        let end = self.commits.iter().take_while(|c| newest.contains(&c.id)).count();
        self.commits.truncate(end);
        self.by.truncate(end);
        // they are in the order of their commits
        self.merged.truncate(self.by.iter().flatten().max().map_or(0, |last| last + 1));
        self.next = self.next.take().filter(|id| newest.contains(id));
    }
}

/// What a filter that names one thing (a merge request, a commit) found of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[schema(as = GraphNamed)]
pub enum Named {
    /// Its commits on the branch's own line.
    Here,
    /// The branch has it, and it changes nothing of the block asked about.
    Outside,
    /// The branch does not have it.
    Absent,
}

/// What production, or without one the last release, does not have of the branch yet.
pub struct Ahead {
    /// The production environment the furthest behind.
    pub environment: Option<Running>,
    /// The last release the branch has, and the commit tagged: what it is ahead of without a production.
    pub release: Option<(Release, String)>,
    /// When it was deployed, or released.
    pub since: DateTime<Utc>,
    /// Where it stands: the commit deployed, or tagged.
    pub commit: String,
    /// The commits of the branch's own line it does not have, newest first.
    pub commits: Vec<String>,
    /// How many breaking changes they are, the newest thousand read.
    pub breaking: usize,
}

/// How the branch stands beside another one.
pub struct Against {
    /// The commits of the branch's own line the other one does not have, newest first.
    pub commits: Vec<String>,
    /// How many breaking changes they are, the newest thousand read.
    pub breaking: usize,
    /// How many commits of the other one's own line the branch does not have.
    pub behind: usize,
    /// The newest commit of the branch's line that both have; none when they share nothing.
    pub base: Option<CommitInfo>,
}

/// One thing that came to a branch: a merge request, or a commit pushed to it.
#[derive(Debug)]
pub struct Change {
    pub title: String,
    pub merge_request: Option<i64>,
    /// The newest commit it put there.
    pub commit: String,
    pub breaking: bool,
    /// A bot's, that updates dependencies.
    pub update: bool,
}

impl Change {
    /// Where one who uses it looks first: what breaks, what is new, what is repaired, what does not say, the rest.
    fn rank(&self) -> u8 {
        match title_type(&self.title).as_deref() {
            _ if self.breaking => 0,
            Some("feat") => 1,
            Some("fix" | "perf") => 2,
            None => 3,
            Some(_) => 4,
        }
    }
}

/// Whether a merge request from this branch updates dependencies, as Renovate and Dependabot name theirs.
pub fn is_update(source_branch: &str) -> bool {
    ["renovate/", "dependabot/"].iter().any(|bot| source_branch.starts_with(bot))
}

/// What changes where one commit takes the place of another.
pub struct Changes {
    /// The commits of its own line the other one does not have.
    pub commits: usize,
    /// Those of the other one's line it does not have.
    pub behind: usize,
    /// What comes with it, or, when nothing does, what goes away: the first to look at first, the newest first among
    /// those alike, a thousand commits read.
    pub told: Vec<Change>,
}

impl Changes {
    /// How many of them are breaking.
    pub fn breaking(&self) -> usize {
        self.told.iter().filter(|c| c.breaking).count()
    }
}

/// How far behind a branch one of its commits is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Behind {
    /// The commits of the branch's own line it does not have.
    pub commits: usize,
    /// How many breaking changes they are, the newest thousand read.
    pub breaking: usize,
}

/// A merge request's own commits, newest first: (id, title, when it was written).
type Own = Vec<(String, String, i64)>;

/// A commit of a merge request as the branch has it: itself, or the one a rebase wrote again, with its
/// title and the time its author wrote it. A squash may have that title, never that time.
fn is_same(c: &CommitInfo, (id, title, written): &(String, String, i64)) -> bool {
    c.id == *id || c.subject == *title && c.author.time == *written
}

/// Whether the commits of a merge request may be on the line under the one it was merged as: not
/// when that is a merge, which has them beside it.
fn may_follow(m: &Merged, tip: &CommitInfo) -> bool {
    m.head_sha.as_ref() == Some(&m.merge_commit_sha) || tip.parents.len() == 1
}

/// Whether the one commit a merge brought is a merge request of several, squashed: GitLab squashes beside
/// the branch, then merges (a project imported from there). Else it is that merge request's last one.
pub fn squashed_beside(m: &Merged, merge: &CommitInfo) -> bool {
    m.commits_count > 1 && merge.parents.get(1).is_some_and(|brought| m.head_sha.as_ref() != Some(brought))
}

/// How many of the commits `below` came with the merge request whose last one is `tip`: a rebase
/// or a fast-forward puts them all on the branch, one under the other, in their order. Then how many
/// more of its own could follow, when all of `below` did. With a squash, which is none of its own: none.
fn came_with(own: &[(String, String, i64)], tip: &CommitInfo, below: &[CommitInfo]) -> (usize, usize) {
    let Some(at) = own.iter().position(|o| is_same(tip, o)) else { return (0, 0) };
    let mut left = &own[at + 1..];
    for (n, c) in below.iter().enumerate() {
        // one the branch had already was left out of the rebase
        let Some(i) = left.iter().position(|o| is_same(c, o)) else { return (n, 0) };
        left = &left[i + 1..];
    }
    (below.len(), left.len())
}

/// A branch (or a tag, a commit) at the commit it is read at.
pub struct Branch<'a> {
    pub state: &'a AppState,
    pub project: i64,
    pub name: &'a str,
    pub head: &'a str,
}

impl Branch<'_> {
    fn key(&self, kind: &str, parts: &[&str]) -> String {
        ResponseCache::key(self.project, kind, parts)
    }

    async fn trunk(&self, from: &str, filter: &TrunkFilter, limit: usize) -> ApiResult<TrunkPage> {
        let (only, except, words) = (filter.only.join("\0"), filter.except.join("\0"), filter.words.as_deref().unwrap_or(""));
        let key = self.key("trunk", &[from, &limit.to_string(), &only, &except, words]);
        kept(self.state, key, async { Ok(self.state.storage.trunk(self.project, from, filter, limit, SEARCH).await?) }).await
    }

    /// The commits of the line that `not` does not have, newest first; those of these paths alone.
    pub async fn without(&self, not: Option<&str>, paths: &TrunkFilter) -> ApiResult<Vec<String>> {
        let key = self.key("trunk-ids", &[self.head, not.unwrap_or(""), &paths.only.join("\0"), &paths.except.join("\0")]);
        kept(self.state, key, async { Ok(self.state.storage.trunk_ids(self.project, self.head, not, paths, LINE).await?) }).await
    }

    /// Where `commit` stands beside the line: how many of its commits it does not have, and the
    /// newest one it has.
    pub async fn beside(&self, commit: &str) -> ApiResult<(usize, Option<CommitInfo>)> {
        let ahead = self.without(Some(commit), &TrunkFilter::default()).await?;
        // the one under the oldest it does not have
        let (from, at) = ahead.last().map_or((self.head, 0), |oldest| (oldest.as_str(), 1));
        let mut near = self.trunk(from, &TrunkFilter::default(), at + 1).await?.commits;
        Ok((ahead.len(), (near.len() > at).then(|| near.swap_remove(at))))
    }

    /// The merge requests merged as one of these commits, the one into this branch for a commit that
    /// is the merge of two (into a branch, then that branch into this one).
    async fn merged_as(&self, commits: &[String]) -> ApiResult<HashMap<String, Merged>> {
        let mut found = mrdb::merged_as(&self.state.db, self.project, commits).await?;
        found.sort_by_key(|m| m.target_branch == self.name);
        Ok(found.into_iter().map(|m| (m.merge_commit_sha.clone(), m)).collect())
    }

    /// None when git no longer has them: it costs the row its detail, not the page.
    async fn own(&self, m: &Merged) -> Own {
        let (Some(base), Some(head)) = (&m.base_sha, &m.head_sha) else { return Own::new() };
        let read = async {
            let log = self.state.storage.log_between(self.project, base, head, MANY).await?;
            Ok(log.into_iter().map(|c| (c.id, c.subject, c.author.time)).collect())
        };
        kept(self.state, self.key("own-commits", &[base, head]), read).await.unwrap_or_default()
    }

    /// The line from `from`: `limit` commits, and the rest of a merge request rather than a part of it.
    pub async fn line(&self, from: &str, limit: usize) -> ApiResult<Line> {
        let page = self.trunk(from, &TrunkFilter::default(), limit).await?;
        let mut line = Line { commits: page.commits, next: page.next, ..Line::default() };
        let mut merged = self.merged_as(&line.ids()).await?;
        for c in &line.commits {
            let m = merged.remove(&c.id).map(|m| {
                line.merged.push(m);
                line.merged.len() - 1
            });
            line.by.push(m);
        }
        // the merge requests that may have more than their last commit here: the one under it is nobody's
        let end = line.commits.len();
        let several = (0..end).filter_map(|i| {
            let m = &line.merged[line.by[i]?];
            let under = if i + 1 == end { line.next.is_some() } else { line.by[i + 1].is_none() };
            (m.commits_count > 1 && under && may_follow(m, &line.commits[i])).then_some((i, m))
        });
        let reads: Vec<_> = several.map(|(i, m)| async move { (i, self.own(m).await) }).collect();
        let own: Vec<(usize, Own)> = stream::iter(reads).buffered(AT_ONCE).collect().await;
        let mut unfinished = None;
        for (tip, own) in own {
            let below = tip + 1;
            let until = (below..end).find(|i| line.by[*i].is_some()).unwrap_or(end);
            let (came, left) = came_with(&own, &line.commits[tip], &line.commits[below..until]);
            let by = line.by[tip];
            line.by[below..below + came].fill(by);
            if below + came == end && left > 0 {
                unfinished = Some((tip, own, left));
            }
        }
        if let (Some((tip, own, left)), Some(next)) = (unfinished, line.next.clone()) {
            let more = self.trunk(&next, &TrunkFilter::default(), left).await?;
            let others = self.merged_as(&more.commits.iter().map(|c| c.id.clone()).collect::<Vec<_>>()).await?;
            let here = end - tip - 1;
            let below: Vec<CommitInfo> =
                line.commits[tip + 1..].iter().chain(more.commits.iter().take_while(|c| !others.contains_key(&c.id))).cloned().collect();
            let rest = came_with(&own, &line.commits[tip], &below).0.saturating_sub(here);
            line.next = more.commits.get(rest).map(|c| c.id.clone()).or(more.next);
            line.commits.extend(more.commits.into_iter().take(rest));
            line.by.resize(line.commits.len(), line.by[tip]);
        }
        Ok(line)
    }

    /// The commits of the line from `from` that `filter` keeps.
    pub async fn found(&self, from: &str, filter: &TrunkFilter, limit: usize) -> ApiResult<Line> {
        let page = self.trunk(from, filter, limit).await?;
        self.apart(page.commits, page.next).await
    }

    /// Commits taken here and there on the line: one a rebase put there is its merge request's, whose
    /// last commit is somewhere above.
    async fn apart(&self, commits: Vec<CommitInfo>, next: Option<String>) -> ApiResult<Line> {
        let mut line = Line { commits, next, ..Line::default() };
        let mut merged = self.merged_as(&line.ids()).await?;
        let alone: Vec<usize> =
            (0..line.commits.len()).filter(|i| !merged.contains_key(&line.commits[*i].id) && line.commits[*i].parents.len() < 2).collect();
        // the merge request of each commit, by the commit it was merged as
        let mut tips: HashMap<usize, String> = HashMap::new();
        if !alone.is_empty() {
            let ids = self.without(None, &TrunkFilter::default()).await?;
            let at: HashMap<&str, usize> = ids.iter().enumerate().map(|(i, id)| (id.as_str(), i)).collect();
            let above = |i: usize| at.get(line.commits[i].id.as_str()).map_or(&[][..], |x| &ids[x.saturating_sub(MANY / 10)..*x]);
            let near: HashSet<&String> = alone.iter().flat_map(|i| above(*i)).collect();
            let near = self.merged_as(&near.into_iter().cloned().collect::<Vec<_>>()).await?;
            // the nearest merge request above each, and how many commits stand between the two
            let mut under: HashMap<&str, Vec<(usize, usize)>> = HashMap::new();
            for i in alone {
                let last = above(i).iter().rev().enumerate().find_map(|(far, id)| Some((far, near.get_key_value(id)?)));
                if let Some((far, (tip, m))) = last
                    && far + 1 < m.commits_count as usize
                {
                    under.entry(tip).or_default().push((i, far));
                }
            }
            let near = &near;
            let reads = under.into_iter().map(|(tip, its)| async move {
                let down = its.iter().map(|(_, far)| far + 1).max().unwrap_or(0);
                let came = self.came(&near[tip], down).await;
                its.into_iter().filter(|(_, far)| *far < came).map(|(i, _)| (i, tip.to_string())).collect::<Vec<_>>()
            });
            let reads: Vec<_> = reads.collect();
            tips = stream::iter(reads).buffered(AT_ONCE).collect::<Vec<_>>().await.into_iter().flatten().collect();
            merged.extend(near.iter().map(|(tip, m)| (tip.clone(), m.clone())));
        }
        let mut places: HashMap<String, usize> = HashMap::new();
        for (i, c) in line.commits.iter().enumerate() {
            let tip = tips.remove(&i).unwrap_or_else(|| c.id.clone());
            if let Some(m) = merged.remove(&tip) {
                places.insert(tip.clone(), line.merged.len());
                line.merged.push(m);
            }
            line.by.push(places.get(&tip).copied());
        }
        Ok(line)
    }

    /// The merge requests of `line` that were squashed, by their places in `merged`: those of several commits
    /// that have a single one here, which is none of their own. The one a rebase put there is their own, even
    /// alone: a filter left the others out, or the branch had them already.
    pub async fn squashed(&self, line: &Line) -> HashSet<usize> {
        let mut here = vec![0; line.merged.len()];
        for m in line.by.iter().flatten() {
            here[*m] += 1;
        }
        let alone = line.commits.iter().zip(&line.by).filter_map(|(c, by)| {
            let i = (*by)?;
            let m = &line.merged[i];
            // no merge, nor its own last commit
            let one = here[i] == 1 && m.merge_commit_sha == c.id && c.parents.len() == 1 && m.head_sha.as_ref() != Some(&c.id);
            (one && m.commits_count > 1).then_some((i, m, c))
        });
        let reads = alone.map(|(i, m, c)| async move {
            // made when it was merged, under its title: a squash, and nothing to read. (A rebase looks like
            // one within the second its last commit was written, when that has the same title.)
            if c.author.time == c.committer.time && c.subject.starts_with(&m.title) {
                return Some(i);
            }
            let own = self.own(m).await;
            (!own.is_empty() && !own.iter().any(|o| is_same(c, o))).then_some(i)
        });
        let reads: Vec<_> = reads.collect();
        stream::iter(reads).buffered(AT_ONCE).filter_map(async |i| i).collect().await
    }

    /// How many of the `down` commits right under the one `m` was merged as came with it; none when git
    /// no longer has what it was.
    async fn came(&self, m: &Merged, down: usize) -> usize {
        let Ok(line) = self.trunk(&m.merge_commit_sha, &TrunkFilter::default(), down + 1).await else { return 0 };
        match line.commits.split_first() {
            Some((tip, below)) if may_follow(m, tip) => came_with(&self.own(m).await, tip, below).0,
            _ => 0,
        }
    }

    /// What a filter that names one thing finds: a merge request (`!12`), or a commit by the start of
    /// its id. None: it is words.
    pub async fn named(&self, q: &str, paths: &TrunkFilter) -> ApiResult<Option<(Named, Line)>> {
        let mr = q.strip_prefix('!').and_then(|n| n.parse::<i64>().ok());
        // `cafe` and `2026` are words, `969a` is the start of an id
        let is_id = q.len() <= 64
            && q.bytes().all(|b| b.is_ascii_hexdigit())
            && (q.len() >= 7 || q.len() >= 4 && q.bytes().any(|b| b.is_ascii_digit()) && q.bytes().any(|b| b.is_ascii_alphabetic()));
        let commit = match mr {
            Some(iid) => mrdb::find(&self.state.db, self.project, iid).await?.and_then(|m| m.merge_commit_sha),
            None if is_id => match self.state.storage.resolve(self.project, q).await? {
                Some(id) => Some(id),
                None => return Ok(None),
            },
            None => return Ok(None),
        };
        let nothing = |found: Named| Ok(Some((found, Line::default())));
        let Some(commit) = commit else { return nothing(Named::Absent) };
        let Some(here) = self.holds(&commit).await? else { return nothing(Named::Absent) };
        let mut line = match mr {
            // all of it, when it is several commits of the line
            Some(_) if here == commit => self.line(&here, 1).await?,
            _ => self.apart(self.trunk(&here, &TrunkFilter::default(), 1).await?.commits, None).await?,
        };
        line.next = None;
        if !paths.is_empty() {
            let changed = self.trunk(&here, paths, line.commits.len()).await?;
            let changed: HashSet<String> = changed.commits.into_iter().map(|c| c.id).collect();
            let keep: Vec<bool> = line.commits.iter().map(|c| changed.contains(&c.id)).collect();
            let mut kept = keep.iter();
            line.commits.retain(|_| *kept.next().unwrap_or(&false));
            let mut kept = keep.iter();
            line.by.retain(|_| *kept.next().unwrap_or(&false));
            if line.commits.is_empty() {
                return nothing(Named::Outside);
            }
        }
        Ok(Some((Named::Here, line)))
    }

    /// The commit of the line that brought `commit` to the branch: itself, or the merge that did. None when
    /// the branch does not have it.
    pub async fn holds(&self, commit: &str) -> ApiResult<Option<String>> {
        let mut from = self.head.to_string();
        loop {
            let ids = Branch { head: &from, ..*self }.without(None, &TrunkFilter::default()).await?;
            if ids.iter().any(|id| id == commit) {
                return Ok(Some(commit.to_string()));
            }
            let has = async |i: usize| self.state.storage.is_ancestor(self.project, commit, &ids[i]).await;
            if ids.is_empty() || !has(0).await? {
                return Ok(None);
            }
            // a longer line than what is read at once, whose last one here has it too: it is further down
            if ids.len() == LINE && has(LINE - 1).await? {
                from = ids[LINE - 1].clone();
                continue;
            }
            // from the one that brought it up, all have it
            let (mut has_it, mut has_not) = (0, ids.len());
            while has_not - has_it > 1 {
                let mid = has_it + (has_not - has_it) / 2;
                if has(mid).await? { has_it = mid } else { has_not = mid }
            }
            return Ok(Some(ids[has_it].clone()));
        }
    }

    /// The last release the branch has, among the project's latest ones, and the commit tagged.
    async fn last_release(&self) -> ApiResult<Option<(Release, String)>> {
        let releases = forgust_db::releases::list(&self.state.db, self.project, RELEASES, 0).await?;
        let tags: Vec<String> = releases.iter().map(|r| r.tag_name.clone()).collect();
        let tags: HashMap<String, String> = self.state.storage.tags_in(self.project, Some(self.head), &tags).await?.into_iter().collect();
        Ok(releases.into_iter().find_map(|r| Some((tags.get(&r.tag_name)?.clone(), r))).map(|(commit, r)| (r, commit)))
    }

    /// What production, or the last release, does not have of the branch. None without either.
    pub async fn ahead(&self) -> ApiResult<Option<Ahead>> {
        let running = async { Ok(forgust_db::environments::running(&self.state.db, self.project, &[]).await?) };
        let (production, release) = tokio::try_join!(running, self.last_release())?;
        let behind = async |env: Running| {
            // a commit git no longer has says nothing of the branch
            let behind = self.without(Some(&env.sha), &TrunkFilter::default()).await.ok()?;
            Some((env, behind))
        };
        let further = async |a: Option<(Running, Vec<String>)>, b: (Running, Vec<String>)| {
            let rank = |(env, behind): &(Running, Vec<String>)| (behind.len(), env.deployed_at);
            Some(a.filter(|a| rank(a) >= rank(&b)).unwrap_or(b))
        };
        let furthest = stream::iter(production.into_iter().map(behind)).buffered(AT_ONCE).filter_map(async |e| e).fold(None, further).await;
        let mut ahead = match (furthest, &release) {
            (Some((env, commits)), _) => {
                Ahead { since: env.deployed_at, commit: env.sha.clone(), environment: Some(env), release, commits, breaking: 0 }
            }
            (None, Some((last, commit))) => {
                let commits = self.without(Some(commit), &TrunkFilter::default()).await?;
                Ahead { since: last.released_at, commit: commit.clone(), environment: None, release, commits, breaking: 0 }
            }
            (None, None) => return Ok(None),
        };
        ahead.breaking = self.breaking_in(&ahead.commits).await?;
        Ok(Some(ahead))
    }

    /// How many breaking changes the `newest` commits of the line are, a thousand of them read.
    async fn breaking_in(&self, newest: &[String]) -> ApiResult<usize> {
        if newest.is_empty() {
            return Ok(0);
        }
        // the rest of a merge request whose row would end under them is read too, and not counted
        Ok(self.line(self.head, newest.len().min(MANY)).await?.breaking(newest.len()))
    }

    /// The commits of its own line, each with how many are above it.
    pub async fn places(&self) -> ApiResult<HashMap<String, usize>> {
        Ok(self.without(None, &TrunkFilter::default()).await?.into_iter().enumerate().map(|(i, id)| (id, i)).collect())
    }

    /// How far behind the branch each of these commits is. Nothing of one the branch does not have: it
    /// may hold what the branch does not.
    pub async fn behind(&self, commits: &[&str]) -> ApiResult<HashMap<String, Behind>> {
        let places = self.places().await?;
        let asked: HashSet<&str> = commits.iter().copied().collect();
        // on the line, as many as are above it; else the branch has it by a merge, or not at all
        let place = |commit: &str| {
            let (on, commit) = (places.get(commit).copied(), commit.to_string());
            async move {
                let far = match on {
                    Some(above) => above,
                    None if self.state.storage.is_ancestor(self.project, &commit, self.head).await.ok()? => {
                        self.without(Some(&commit), &TrunkFilter::default()).await.ok()?.len()
                    }
                    None => return None,
                };
                Some((commit, far))
            }
        };
        let reads: Vec<_> = asked.into_iter().map(place).collect();
        let far: Vec<(String, usize)> = stream::iter(reads).buffered(AT_ONCE).filter_map(async |f| f).collect().await;
        let line = match far.iter().map(|(_, n)| *n).max().unwrap_or(0) {
            0 => Line::default(),
            furthest => self.line(self.head, furthest.min(MANY)).await?,
        };
        Ok(far.into_iter().map(|(commit, commits)| (commit, Behind { commits, breaking: line.breaking(commits) })).collect())
    }

    /// The commits of its own line `other` does not have, and those of the line of `other` it does not have.
    pub async fn sides(&self, other: &str) -> ApiResult<(Vec<String>, Vec<String>)> {
        let (all, there) = (TrunkFilter::default(), Branch { head: other, ..*self });
        tokio::try_join!(self.without(Some(other), &all), there.without(Some(self.head), &all))
    }

    /// What changes where it takes the place of the one at `other`.
    pub async fn changes(&self, other: &str) -> ApiResult<Changes> {
        let there = Branch { head: other, ..*self };
        let (comes, goes) = self.sides(other).await?;
        let (side, newest) = if comes.is_empty() { (&there, goes.len()) } else { (self, comes.len()) };
        let mut told = match newest {
            0 => Vec::new(),
            _ => side.line(side.head, newest.min(MANY)).await?.changes(newest),
        };
        told.sort_by_key(Change::rank);
        Ok(Changes { commits: comes.len(), behind: goes.len(), told })
    }

    /// What changes at each of these steps, from one commit (the second of a pair) to another (the first), as
    /// [`Branch::changes`] tells it. Nothing of a commit git no longer has: it costs its step that detail, not the page.
    pub async fn steps(&self, pairs: &[(&str, &str)]) -> ApiResult<Vec<Option<Changes>>> {
        let places = match pairs.is_empty() {
            true => HashMap::new(),
            false => self.places().await?,
        };
        // on the branch's line, one read tells them all
        let on = |(now, before): &(&str, &str)| {
            let (now, before) = (*places.get(*now)?, *places.get(*before)?);
            (now.max(before) <= MANY).then_some((now, before))
        };
        let line = match pairs.iter().filter_map(on).map(|(now, before)| now.max(before)).max().unwrap_or(0) {
            0 => Line::default(),
            furthest => self.line(self.head, furthest).await?,
        };
        let line = &line;
        let read = |pair: (&str, &str)| {
            let (on, (head, other)) = (on(&pair), (pair.0.to_string(), pair.1.to_string()));
            async move {
                let Some((now, before)) = on else { return Branch { head: &head, ..*self }.changes(&other).await.ok() };
                let mut told = line.changes_among(now.min(before)..now.max(before));
                told.sort_by_key(Change::rank);
                Some(Changes { commits: before.saturating_sub(now), behind: now.saturating_sub(before), told })
            }
        };
        let reads: Vec<_> = pairs.iter().copied().map(read).collect();
        Ok(stream::iter(reads).buffered(AT_ONCE).collect().await)
    }

    /// Whether each of these commits goes back from the head: the head has more that it has not than the other way round.
    /// Nothing of one git no longer has.
    pub async fn goes_back(&self, commits: &[&str], places: &HashMap<String, usize>) -> HashMap<String, bool> {
        let read = |commit: &str| {
            let (on, commit) = (places.get(self.head).zip(places.get(commit)).map(|(head, it)| it > head), commit.to_string());
            async move {
                let back = match on {
                    Some(back) => back,
                    None => self.sides(&commit).await.ok().map(|(takes, brings)| takes.len() >= brings.len())?,
                };
                Some((commit, back))
            }
        };
        let asked: HashSet<&str> = commits.iter().copied().collect();
        let reads: Vec<_> = asked.into_iter().map(read).collect();
        stream::iter(reads).buffered(AT_ONCE).filter_map(async |c| c).collect().await
    }

    /// How it stands beside the one at `other`.
    pub async fn against(&self, other: &str) -> ApiResult<Against> {
        let all = TrunkFilter::default();
        let commits = self.without(Some(other), &all).await?;
        let there = Branch { head: other, ..*self };
        let (breaking, behind, (_, base)) =
            tokio::try_join!(self.breaking_in(&commits), there.without(Some(self.head), &all), self.beside(other))?;
        Ok(Against { commits, breaking, behind: behind.len(), base })
    }

    /// How many of the commits `ahead` counts change these paths.
    pub async fn ahead_in(&self, ahead: &Ahead, paths: &TrunkFilter) -> ApiResult<usize> {
        Ok(self.without(Some(&ahead.commit), paths).await?.len())
    }

    /// How many commits each of these merges (its id and its parents) brought, other merges left
    /// out: a thousand at most.
    pub async fn brought(&self, merges: Vec<(String, Vec<String>)>) -> HashMap<String, usize> {
        let count = async |(id, parents): (String, Vec<String>)| {
            let read = async {
                let (stamps, _) = self.state.storage.walk(self.project, Some(&parents[0]), &parents[1], true, MANY).await?;
                Ok(stamps.len())
            };
            let n = kept(self.state, self.key("brought", &[&id]), read).await.ok()?;
            Some((id, n))
        };
        stream::iter(merges.into_iter().map(count)).buffered(AT_ONCE).filter_map(async |n| n).collect().await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use forgust_storage::Person;

    fn commit(id: &str, (subject, written): (&str, i64)) -> CommitInfo {
        let who = |time| Person { name: "Ada".into(), email: "ada@example.com".into(), time, username: None };
        let (author, committer) = (who(written), who(100));
        CommitInfo { id: id.into(), parents: vec![], author, committer, subject: subject.into(), body: String::new() }
    }

    #[test]
    fn a_rebase_is_known_by_its_titles_and_their_dates_in_order() {
        let (one, two, three, other) = (("feat: one", 1), ("feat: two", 2), ("feat: three", 3), ("fix: other", 4));
        let own: Own = [("c3", three), ("c2", two), ("c1", one)].map(|(id, (title, at))| (id.into(), title.into(), at)).to_vec();
        let below = |its: &[(&str, i64)]| its.iter().enumerate().map(|(i, c)| commit(&format!("n{i}"), *c)).collect::<Vec<_>>();
        for (under, came) in [
            // rebased: all of them, whatever comes next
            (&[two, one, other][..], (2, 0)),
            // the page ends in the middle of it: one more could follow
            (&[two], (1, 1)),
            // the branch had the second already
            (&[one], (1, 0)),
            (&[other, two], (0, 0)),
            // not in their order: somebody else's
            (&[one, two], (1, 0)),
            // the title of the second, written another day: somebody else's
            (&[("feat: two", 9)], (0, 0)),
            (&[], (0, 2)),
        ] {
            assert_eq!(came_with(&own, &commit("n", three), &below(under)), came, "{under:?}");
        }
        // squashed: under a title of its own, or under that of its last commit, but made when it was merged
        for squash in [("Three things (#7)", 100), ("feat: three", 100)] {
            assert_eq!(came_with(&own, &commit("n", squash), &below(&[two])), (0, 0), "{squash:?}");
        }
        // fast-forwarded: the same commits
        let same = [commit("c2", ("y", 0)), commit("c1", ("z", 0)), commit("c0", ("w", 0))];
        assert_eq!(came_with(&own, &commit("c3", ("x", 0)), &same), (2, 0));
    }
}
