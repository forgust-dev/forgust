//! The history of a branch's map: what each of its commits changed to it, a block or a link that
//! came or went, a block renamed or turned into another kind. It is read from git, without a
//! working copy: each commit whose files could change the map has them gathered into a
//! [`Snapshot`] and mapped, oldest first. The others (only the text of files assay does not
//! read) leave the map as it was. What a merge brings is told by the commits of its branch that
//! made it, so that a release's merge does not stand for all the work it brings.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};

use serde::{Deserialize, Serialize};

use crate::report::BaseChanges;
use crate::{
    Block, Contract, ContractKind, Element, ElementKind, Kind, Link, LinkKind, MigrationsChange, Options, RepoMap, Role, SCHEMA, Snapshot,
    Unassigned,
};

/// The most maps a history makes by default: the latest commits that could change the map, so
/// that a long history reads in a few minutes. The rest of it is not told.
pub const MAX_MAPS: usize = 2000;
/// The most maps made of a merged branch, to find which of its commits made a change: past it,
/// the merge tells its changes itself.
const MAX_BRANCH_MAPS: usize = 300;
/// The elements a contract's change lists, of each kind on each side: past them, it counts them.
pub const MAX_LISTED: usize = 100;
const SYMLINK: &str = "120000";
const GITLINK: &str = "160000";

#[derive(Debug, Clone)]
pub struct HistoryOptions {
    /// The last commit already read: only those after it are, when the branch still has it.
    pub since: Option<String>,
    /// The most maps to make: [`MAX_MAPS`].
    pub max: usize,
}

impl Default for HistoryOptions {
    fn default() -> Self {
        Self { since: None, max: MAX_MAPS }
    }
}

/// What the commits of a branch changed to its map.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct History {
    /// The commit its chapters follow: the `since` asked, which the branch still has. None: they
    /// are the whole history read, from `start`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    /// Where the history read starts when it does not go back to the first commit (that would
    /// have taken more maps): the map of this commit is taken as it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<Start>,
    /// The commits that changed the map, oldest first.
    pub chapters: Vec<Chapter>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Start {
    pub commit: String,
    /// Its commit time, in seconds since 1970.
    pub at: i64,
}

/// A commit that changed the map, and what it changed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Chapter {
    pub commit: String,
    /// The merge that brought its changes to the branch, when it was made on the branch merged.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge: Option<String>,
    pub author: String,
    pub email: String,
    /// When its changes reached the branch: the commit time of the branch's own commit (the
    /// merge's), in seconds since 1970.
    pub at: i64,
    /// The first line of its message.
    pub title: String,
    pub changes: Changes,
}

/// What changed to a map. A block found again under another id, in the same manifest (a service:
/// running the same image), is renamed rather than removed and added, and its links follow it. A
/// role is a guess that comes and goes with the tooling: its changes are not told, a kind's are.
/// The contracts' changes are told with them, though the map does not draw contracts.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Changes {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks_added: Vec<BlockRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks_removed: Vec<BlockRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocks_renamed: Vec<Renamed>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds_changed: Vec<KindChanged>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links_added: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links_removed: Vec<Link>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<ContractChange>,
    /// What it did to the databases, by their migrations: neither drawn on the map.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migrations: Vec<MigrationsChange>,
}

/// What changed to a contract: added or removed whole, or the elements it lost and gained. A
/// field or a value comes and goes with its schema: it is not told apart.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContractChange {
    pub path: String,
    pub kind: ContractKind,
    pub how: ContractHow,
    /// The blocks that read it: after the change, or before it for one removed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub readers: Vec<String>,
    /// Of one changed, what it lost: the first [`MAX_LISTED`] elements of each kind.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed: Vec<Element>,
    /// And what it gained.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub added: Vec<Element>,
    /// How many more it lost than listed.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_removed: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub more_added: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ContractHow {
    Added,
    Removed,
    Changed,
}

pub(crate) fn is_zero(n: &usize) -> bool {
    *n == 0
}

/// A block as a chapter tells it: enough to draw it as it was.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlockRef {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<Role>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Renamed {
    pub from: BlockRef,
    pub to: BlockRef,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindChanged {
    pub id: String,
    pub from: Kind,
    pub to: Kind,
}

impl Changes {
    /// Whether nothing changed: on the map, to a contract, nor to a database.
    pub fn is_empty(&self) -> bool {
        !self.changes_the_map() && self.contracts.is_empty() && self.migrations.is_empty()
    }

    /// Whether what is left would be told by itself: a database's changes alone stay with the
    /// merge that brought them, its branch's migrations folded as one ([`merged`]).
    fn told_alone(&self) -> bool {
        self.changes_the_map() || !self.contracts.is_empty()
    }

    /// Whether the map changed: a block or a link that came or went, a block renamed or now of
    /// another kind. A contract's changes are not drawn on it.
    pub fn changes_the_map(&self) -> bool {
        !(self.blocks_added.is_empty()
            && self.blocks_removed.is_empty()
            && self.blocks_renamed.is_empty()
            && self.kinds_changed.is_empty()
            && self.links_added.is_empty()
            && self.links_removed.is_empty())
    }

    /// Whether these changes put back exactly what `earlier` changed to the map: a revert's. The
    /// contracts are left aside, as the map draws none.
    pub fn undoes(&self, earlier: &Changes) -> bool {
        fn ids(list: &[BlockRef]) -> HashSet<&str> {
            list.iter().map(|b| b.id.as_str()).collect()
        }
        fn links(list: &[Link]) -> HashSet<(&str, &str, LinkKind)> {
            list.iter().map(|l| (l.from.as_str(), l.to.as_str(), l.kind)).collect()
        }
        let renames = |list: &[Renamed], back: bool| -> HashSet<(String, String)> {
            list.iter().map(|r| if back { (r.to.id.clone(), r.from.id.clone()) } else { (r.from.id.clone(), r.to.id.clone()) }).collect()
        };
        let kinds = |list: &[KindChanged], back: bool| -> HashSet<(String, Kind, Kind)> {
            list.iter().map(|k| if back { (k.id.clone(), k.to, k.from) } else { (k.id.clone(), k.from, k.to) }).collect()
        };
        self.changes_the_map()
            && ids(&self.blocks_added) == ids(&earlier.blocks_removed)
            && ids(&self.blocks_removed) == ids(&earlier.blocks_added)
            && renames(&self.blocks_renamed, false) == renames(&earlier.blocks_renamed, true)
            && kinds(&self.kinds_changed, false) == kinds(&earlier.kinds_changed, true)
            && links(&self.links_added) == links(&earlier.links_removed)
            && links(&self.links_removed) == links(&earlier.links_added)
    }

    /// Takes out of these changes those `made` also has, and gives them.
    fn take_common(&mut self, made: &Changes) -> Changes {
        fn take<T>(from: &mut Vec<T>, found: impl Fn(&T) -> bool) -> Vec<T> {
            let (yes, no) = std::mem::take(from).into_iter().partition(found);
            *from = no;
            yes
        }
        let same_link = |a: &Link, b: &Link| a.from == b.from && a.to == b.to && a.kind == b.kind;
        Changes {
            blocks_added: take(&mut self.blocks_added, |b| made.blocks_added.iter().any(|m| m.id == b.id)),
            blocks_removed: take(&mut self.blocks_removed, |b| made.blocks_removed.iter().any(|m| m.id == b.id)),
            blocks_renamed: take(&mut self.blocks_renamed, |r| {
                made.blocks_renamed.iter().any(|m| m.from.id == r.from.id && m.to.id == r.to.id)
            }),
            kinds_changed: take(&mut self.kinds_changed, |k| made.kinds_changed.iter().any(|m| m.id == k.id && m.to == k.to)),
            links_added: take(&mut self.links_added, |l| made.links_added.iter().any(|m| same_link(m, l))),
            links_removed: take(&mut self.links_removed, |l| made.links_removed.iter().any(|m| same_link(m, l))),
            contracts: take_contracts(&mut self.contracts, &made.contracts),
            // a merge's migrations are told as one, as its merge request's are
            migrations: Vec::new(),
        }
    }

    /// With at most [`MAX_LISTED`] elements of each kind listed in each contract's change.
    fn capped(mut self) -> Self {
        self.contracts = self.contracts.into_iter().map(ContractChange::capped).collect();
        self.migrations = self.migrations.into_iter().map(MigrationsChange::capped).collect();
        self
    }
}

/// Takes out of `net` the contract changes `made` also has: one added or removed whole, and the
/// elements both lost or gained.
fn take_contracts(net: &mut Vec<ContractChange>, made: &[ContractChange]) -> Vec<ContractChange> {
    let mut out = Vec::new();
    net.retain_mut(|n| {
        let Some(m) = made.iter().find(|m| m.path == n.path) else { return true };
        if n.how != ContractHow::Changed || m.how != ContractHow::Changed {
            if n.how != m.how {
                return true;
            }
            out.push(n.clone());
            return false;
        }
        let lost: HashSet<&Element> = m.removed.iter().collect();
        let gained: HashSet<&Element> = m.added.iter().collect();
        let (removed, rest): (Vec<Element>, Vec<Element>) = std::mem::take(&mut n.removed).into_iter().partition(|e| lost.contains(e));
        n.removed = rest;
        let (added, rest): (Vec<Element>, Vec<Element>) = std::mem::take(&mut n.added).into_iter().partition(|e| gained.contains(e));
        n.added = rest;
        if !removed.is_empty() || !added.is_empty() {
            out.push(ContractChange { removed, added, ..change_of(n) });
        }
        !n.removed.is_empty() || !n.added.is_empty()
    });
    out
}

/// What contract changes made together, the oldest first: those of a merge request's commits. One
/// per contract, what one gained and the next lost being no change; a contract added then changed
/// is added, one added then removed none.
pub fn net_contracts(changes: impl IntoIterator<Item = ContractChange>) -> Vec<ContractChange> {
    let mut out: Vec<ContractChange> = Vec::new();
    for c in changes {
        let Some(i) = out.iter().position(|o| o.path == c.path) else {
            out.push(c);
            continue;
        };
        let o = &mut out[i];
        match (o.how, c.how) {
            (ContractHow::Added, ContractHow::Changed) => o.readers = c.readers,
            (ContractHow::Added, ContractHow::Removed) => {
                out.remove(i);
            }
            // back after it went: what it lost and gained in between is not told
            (ContractHow::Removed, ContractHow::Added) => *o = ContractChange { how: ContractHow::Changed, ..c },
            (ContractHow::Changed, ContractHow::Changed) => {
                cancel(&mut o.added, &mut o.removed, c.removed);
                cancel(&mut o.removed, &mut o.added, c.added);
                o.removed.sort();
                o.added.sort();
                o.more_removed += c.more_removed;
                o.more_added += c.more_added;
                o.readers = c.readers;
                if o.removed.is_empty() && o.added.is_empty() && o.more_removed == 0 && o.more_added == 0 {
                    out.remove(i);
                }
            }
            _ => *o = c,
        }
    }
    out
}

/// Each element of `new` takes its like out of `gone` (added then removed, or removed then added
/// back: nothing to tell), else joins `kept`.
fn cancel(gone: &mut Vec<Element>, kept: &mut Vec<Element>, new: Vec<Element>) {
    for e in new {
        match gone.iter().position(|g| *g == e) {
            Some(j) => {
                gone.remove(j);
            }
            None => kept.push(e),
        }
    }
}

/// A change of the same contract as `c`, and of the same kind, with nothing listed yet.
fn change_of(c: &ContractChange) -> ContractChange {
    ContractChange {
        path: c.path.clone(),
        kind: c.kind,
        how: c.how,
        readers: c.readers.clone(),
        removed: Vec::new(),
        added: Vec::new(),
        more_removed: 0,
        more_added: 0,
    }
}

impl ContractChange {
    fn of(c: &Contract, how: ContractHow, removed: Vec<Element>, added: Vec<Element>) -> Self {
        Self { path: c.path.clone(), kind: c.kind, how, readers: c.readers.clone(), removed, added, more_removed: 0, more_added: 0 }
    }

    /// With at most [`MAX_LISTED`] elements of each kind listed on each side, the rest counted.
    fn capped(mut self) -> Self {
        fn cap(list: &mut Vec<Element>, more: &mut usize) {
            let mut seen: HashMap<ElementKind, usize> = HashMap::new();
            list.retain(|e| {
                let n = seen.entry(e.kind).or_default();
                *n += 1;
                *n <= MAX_LISTED
            });
            *more += seen.values().map(|n| n.saturating_sub(MAX_LISTED)).sum::<usize>();
        }
        cap(&mut self.removed, &mut self.more_removed);
        cap(&mut self.added, &mut self.more_added);
        self
    }

    /// The change in a line: what it removes, named, then what it adds, its operations named and
    /// the rest counted; then who reads it.
    pub fn summary(&self) -> String {
        const NAMED: usize = 5;
        let types = self.kind.types_word();
        let text = |e: &Element| element_text(e, types);
        let what = match self.how {
            ContractHow::Added => format!("adds the API {}", self.path),
            ContractHow::Removed => format!("removes the API {}", self.path),
            ContractHow::Changed => {
                let mut parts = Vec::new();
                if !self.removed.is_empty() {
                    let mut names: Vec<String> = self.removed.iter().take(NAMED).map(text).collect();
                    let more = self.removed.len().saturating_sub(NAMED) + self.more_removed;
                    if more > 0 {
                        names.push(format!("{more} more"));
                    }
                    parts.push(format!("removes {}", names.join(", ")));
                }
                if !self.added.is_empty() {
                    let ops: Vec<&Element> = self.added.iter().filter(|e| e.kind == ElementKind::Operation).collect();
                    let mut names: Vec<String> = ops.iter().take(NAMED).map(|e| text(e)).collect();
                    let mut counted = ops.len().saturating_sub(NAMED);
                    for (kind, word) in [(ElementKind::Schema, types), (ElementKind::Field, "field"), (ElementKind::Value, "value")] {
                        let of: Vec<&Element> = self.added.iter().filter(|e| e.kind == kind).collect();
                        match of[..] {
                            [] => {}
                            [e] => names.push(text(e)),
                            _ => names.push(format!("{} {word}s", of.len())),
                        }
                    }
                    counted += self.more_added;
                    if counted > 0 {
                        names.push(format!("{counted} more"));
                    }
                    parts.push(format!("adds {}", names.join(", ")));
                }
                format!("the API {}: {}", self.path, parts.join("; "))
            }
        };
        match self.readers.as_slice() {
            [] => what,
            r => format!("{what} (read by {})", r.join(", ")),
        }
    }
}

/// An element as a change names it: `GET /pets`, `schema Pet`, `field Pet.name`, `value Kind.cat`;
/// a `.proto`'s or a GraphQL schema's types are `type Order` (`types`).
fn element_text(e: &Element, types: &str) -> String {
    let of = || match &e.schema {
        Some(s) => format!("{s}.{}", e.name),
        None => e.name.clone(),
    };
    match e.kind {
        ElementKind::Operation => e.name.clone(),
        ElementKind::Schema => format!("{types} {}", e.name),
        ElementKind::Field => format!("field {}", of()),
        ElementKind::Value => format!("value {}", of()),
    }
}

/// What changed from the map `before` to `after`.
pub fn changes(before: &RepoMap, after: &RepoMap) -> Changes {
    let had: HashMap<&str, &Block> = before.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let has: HashSet<&str> = after.blocks.iter().map(|b| b.id.as_str()).collect();
    let mut added: Vec<&Block> = after.blocks.iter().filter(|b| !had.contains_key(b.id.as_str())).collect();
    let mut removed: Vec<&Block> = before.blocks.iter().filter(|b| !has.contains(b.id.as_str())).collect();
    let mut out = Changes::default();
    removed.retain(|r| match added.iter().position(|a| same_block(r, a)) {
        Some(i) => {
            let a = added.remove(i);
            out.blocks_renamed.push(Renamed { from: block_ref(r), to: block_ref(a) });
            false
        }
        None => true,
    });
    out.blocks_added = added.into_iter().map(block_ref).collect();
    out.blocks_removed = removed.into_iter().map(block_ref).collect();
    out.kinds_changed = after
        .blocks
        .iter()
        .filter_map(|b| {
            had.get(b.id.as_str()).filter(|o| o.kind != b.kind).map(|o| KindChanged { id: b.id.clone(), from: o.kind, to: b.kind })
        })
        .collect();
    // a renamed block's links are the same under its new id
    let renamed: HashMap<String, String> = out.blocks_renamed.iter().map(|r| (r.from.id.clone(), r.to.id.clone())).collect();
    let now = |id: &str| renamed.get(id).cloned().unwrap_or_else(|| id.to_string());
    let were: HashSet<(String, String, LinkKind)> = before.links.iter().map(|l| (now(&l.from), now(&l.to), l.kind)).collect();
    let are: HashSet<(&str, &str, LinkKind)> = after.links.iter().map(|l| (l.from.as_str(), l.to.as_str(), l.kind)).collect();
    out.links_added = after.links.iter().filter(|l| !were.contains(&(l.from.clone(), l.to.clone(), l.kind))).cloned().collect();
    out.links_removed =
        before.links.iter().filter(|l| !are.contains(&(now(&l.from).as_str(), now(&l.to).as_str(), l.kind))).cloned().collect();
    out.contracts = contract_changes(before, after);
    out.migrations = crate::migrations::changes(&before.migrations, &after.migrations);
    out
}

/// What changed to the contracts from `before` to `after`. One whose text could not be read on a
/// side is compared with nothing: it is no more gone than new.
fn contract_changes(before: &RepoMap, after: &RepoMap) -> Vec<ContractChange> {
    let mut out = Vec::new();
    for a in &after.contracts {
        match before.contracts.iter().find(|b| b.path == a.path) {
            Some(b) => {
                let nests = a.kind.nests_types();
                let removed = lacked(&b.elements, &a.elements, nests);
                let added = lacked(&a.elements, &b.elements, nests);
                if !removed.is_empty() || !added.is_empty() {
                    out.push(ContractChange::of(a, ContractHow::Changed, removed, added));
                }
            }
            None if before.unread_contracts.contains(&a.path) => {}
            None => out.push(ContractChange::of(a, ContractHow::Added, Vec::new(), Vec::new())),
        }
    }
    for b in &before.contracts {
        if !after.contracts.iter().any(|a| a.path == b.path) && !after.unread_contracts.contains(&b.path) {
            out.push(ContractChange::of(b, ContractHow::Removed, Vec::new(), Vec::new()));
        }
    }
    out
}

/// The elements of `from` that `to` lacks, but a schema's fields and values when `to` lacks the
/// schema: they go with it; and, where types `nest` (a `.proto`'s messages), the types in it.
fn lacked(from: &BTreeSet<Element>, to: &BTreeSet<Element>, nests: bool) -> Vec<Element> {
    let schemas: HashSet<&str> =
        from.iter().filter(|e| e.kind == ElementKind::Schema && !to.contains(*e)).map(|e| e.name.as_str()).collect();
    // a type in one that goes too: `Order.Line` in `Order`
    let within = |name: &str| name.rmatch_indices('.').any(|(i, _)| schemas.contains(&name[..i]));
    from.iter()
        .filter(|e| !to.contains(*e))
        .filter(|e| match &e.schema {
            Some(s) => !schemas.contains(s.as_str()),
            None => !(nests && e.kind == ElementKind::Schema && within(&e.name)),
        })
        .cloned()
        .collect()
}

/// Whether `after` is `before` under another id: of the same kind, and found in the same manifest
/// or holding the same folders. Services share their compose file: one is the other when it runs
/// the same image.
fn same_block(before: &Block, after: &Block) -> bool {
    if before.kind != after.kind {
        return false;
    }
    if before.kind == Kind::Service {
        return before.image.is_some() && before.image == after.image;
    }
    before.manifests.iter().any(|m| after.manifests.contains(m)) || (!before.roots.is_empty() && before.roots == after.roots)
}

fn block_ref(b: &Block) -> BlockRef {
    BlockRef { id: b.id.clone(), name: b.name.clone(), kind: b.kind, role: b.role }
}

/// What the commits of the branch at `root`'s HEAD, a git clone, changed to its map, along first
/// parents: those after `since` when the branch still has it, else from the first commit, as far
/// back as `max` maps go. `opts.name` names the block of the top folder, as for its map.
pub fn history(root: &Path, opts: &Options, h: &HistoryOptions) -> anyhow::Result<History> {
    let root = root.canonicalize()?;
    let git = Git(&root);
    let name = repo_name(&root, opts);
    let since = h.since.as_deref().filter(|s| git.ok(&["merge-base", "--is-ancestor", s, "HEAD"]));
    let not_since = since.map(|s| format!("^{s}"));
    let range: Vec<&str> = std::iter::once("HEAD").chain(not_since.as_deref()).collect();

    // the commits that could change the map, the latest first, as many as there are maps to make
    let mut log = Log::new(&git, &range)?;
    let mut kept = Vec::new();
    let mut cut = false;
    while let Some(c) = log.next()? {
        if !c.may_change_map() {
            continue;
        }
        if kept.len() == h.max {
            cut = true;
            break;
        }
        kept.push(c);
    }
    drop(log);
    kept.reverse();

    // the map the first of them changes: since's, or the commit before them when the history is
    // cut; else none, the first commit's changes are all it holds
    let base = if cut { kept.first().and_then(|c| c.parents.first().cloned()) } else { since.map(str::to_string) };
    let mut blobs = Blobs::new(&git)?;
    let mut tree = match &base {
        Some(b) => Tree::at(&git, &mut blobs, &name, b)?,
        None => Tree::new(&name),
    };
    let mut before = match &base {
        Some(b) => tree.map(b),
        None => Some(empty()),
    };
    let mut chapters = Vec::new();
    for c in &kept {
        tree.apply(&mut blobs, &c.files)?;
        // an assay.toml that does not read: the commits until it does change nothing
        let Some(after) = tree.map(&c.sha) else { continue };
        let read = match &before {
            Some(b) => as_last_read(&git, &mut blobs, b, &after)?,
            None => None,
        };
        match read.as_ref().or(before.as_ref()).map(|b| changes(b, &after)) {
            Some(made) if made.is_empty() => {}
            // a merge that changes only contracts is told by itself: its branch is not mapped
            // again, one commit after the other, for chapters the map does not draw
            Some(made) if c.parents.len() > 1 && made.changes_the_map() => chapters.extend(merged(&git, &mut blobs, &name, c, made)?),
            Some(made) => chapters.push(chapter(c, None, c.at, made)),
            None => {}
        }
        before = Some(after);
    }
    let start = match base.filter(|_| cut) {
        Some(commit) => Some(Start { at: git.time(&commit)?, commit }),
        None => None,
    };
    Ok(History { since: since.filter(|_| !cut).map(str::to_string), start, chapters })
}

/// What `head`, the map of the clone's commit, changes to the contracts and the databases since
/// `base`, an earlier commit of the clone at `root` (a merge request's base, where its branch left
/// its target); and that commit, in full.
pub fn changes_since(root: &Path, opts: &Options, base: &str, head: &RepoMap) -> anyhow::Result<BaseChanges> {
    let root = root.canonicalize()?;
    let git = Git(&root);
    let commit = format!("{base}^{{commit}}");
    let sha = String::from_utf8_lossy(&git.out(&["rev-parse", "--verify", &commit])?).trim().to_string();
    let mut blobs = Blobs::new(&git)?;
    let Some(before) = Tree::at(&git, &mut blobs, &repo_name(&root, opts), &sha)?.map(&sha) else {
        anyhow::bail!("its {} does not read", crate::CONFIG_FILE)
    };
    let Changes { contracts, migrations, .. } = changes(&before, head).capped();
    Ok(BaseChanges { commit: sha, contracts, migrations })
}

/// The name of the block of the top folder: the one asked, else the folder's.
fn repo_name(root: &Path, opts: &Options) -> String {
    opts.name.clone().unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default())
}

/// The chapters of what a merge brought (`net`): each change told by the commit of the merged
/// branch that made it first, and those none made by the merge itself.
fn merged(git: &Git, blobs: &mut Blobs, name: &str, merge: &Commit, net: Changes) -> anyhow::Result<Vec<Chapter>> {
    let alone = |net: Changes| -> anyhow::Result<Vec<Chapter>> { Ok(vec![chapter(merge, None, merge.at, net)]) };
    let (Some(first), Some(other)) = (merge.parents.first(), merge.parents.get(1)) else { return alone(net) };
    let not_first = format!("^{first}");
    let mut log = Log::new(git, &[other.as_str(), not_first.as_str()])?;
    let mut branch = Vec::new();
    while let Some(c) = log.next()? {
        if c.may_change_map() {
            if branch.len() == MAX_BRANCH_MAPS {
                return alone(net);
            }
            branch.push(c);
        }
    }
    drop(log);
    branch.reverse();
    let Some(fork) = branch.first().map(|c| c.parents.first().cloned()) else { return alone(net) };
    let mut tree = match &fork {
        Some(f) => Tree::at(git, blobs, name, f)?,
        None => Tree::new(name),
    };
    let mut before = match &fork {
        Some(f) => tree.map(f),
        None => Some(empty()),
    };
    let mut left = net;
    let mut out = Vec::new();
    for c in &branch {
        if !left.told_alone() {
            break;
        }
        tree.apply(blobs, &c.files)?;
        let Some(after) = tree.map(&c.sha) else { continue };
        if let Some(b) = &before {
            let read = as_last_read(git, blobs, b, &after)?;
            let made = left.take_common(&changes(read.as_ref().unwrap_or(b), &after));
            if !made.is_empty() {
                out.push(chapter(c, Some(&merge.sha), merge.at, made));
            }
        }
        before = Some(after);
    }
    if !left.is_empty() {
        out.push(chapter(merge, None, merge.at, left));
    }
    Ok(out)
}

/// How many of a contract's last changes are looked through for its last reading.
const LAST_READ_CHANGES: usize = 10;

/// `before`, with each contract it could not read that `after` reads as it was last read (among
/// its last [`LAST_READ_CHANGES`] changes): what changed while it did not read is told once it
/// reads again, though it stopped in an earlier read of the history. None when none has such a
/// reading.
fn as_last_read(git: &Git, blobs: &mut Blobs, before: &RepoMap, after: &RepoMap) -> anyhow::Result<Option<RepoMap>> {
    let Some(commit) = before.commit.as_deref() else { return Ok(None) };
    let mut out: Option<RepoMap> = None;
    for a in after.contracts.iter().filter(|a| before.unread_contracts.contains(&a.path)) {
        let commits = git.out(&["log", "--format=%H", &format!("-{LAST_READ_CHANGES}"), commit, "--", &a.path])?;
        for c in String::from_utf8_lossy(&commits).lines() {
            let Some(text) = blobs.text(&a.path, &format!("{c}:{}", a.path))? else { continue };
            let Some(last) = crate::contracts::reread(a, &text) else { continue };
            let b = out.get_or_insert_with(|| before.clone());
            b.unread_contracts.retain(|p| *p != a.path);
            b.contracts.push(last);
            break;
        }
    }
    Ok(out)
}

fn chapter(c: &Commit, merge: Option<&str>, at: i64, changes: Changes) -> Chapter {
    Chapter {
        commit: c.sha.clone(),
        merge: merge.map(str::to_string),
        author: c.author.clone(),
        email: c.email.clone(),
        at,
        title: c.title.clone(),
        changes: changes.capped(),
    }
}

fn empty() -> RepoMap {
    RepoMap {
        schema: SCHEMA,
        commit: None,
        blocks: Vec::new(),
        links: Vec::new(),
        unassigned: Unassigned::default(),
        warnings: Vec::new(),
        contracts: Vec::new(),
        unread_contracts: Vec::new(),
        migrations: Vec::new(),
    }
}

impl History {
    /// The chapters as text to read, oldest first: what each commit added (`+`), removed (`-`),
    /// renamed (`»`) or turned into another kind (`~`), and what it changed to a contract (`~`).
    pub fn story(&self) -> String {
        let mut out = String::new();
        if let Some(s) = &self.start {
            out.push_str(&format!(
                "From {} ({}): what came before is not read.\n\n",
                &s.commit[..s.commit.len().min(10)],
                crate::people::date(s.at)
            ));
        }
        for c in &self.chapters {
            out.push_str(&format!("{}  {}  {}: {}\n", crate::people::date(c.at), &c.commit[..c.commit.len().min(10)], c.author, c.title));
            let ch = &c.changes;
            let kind =
                |b: &BlockRef| format!("{}{}", crate::kind_name(b.kind), b.role.map(|r| format!(", {}", role_name(r))).unwrap_or_default());
            for b in &ch.blocks_added {
                out.push_str(&format!("  + {} ({})\n", b.id, kind(b)));
            }
            for b in &ch.blocks_removed {
                out.push_str(&format!("  - {} ({})\n", b.id, kind(b)));
            }
            for r in &ch.blocks_renamed {
                out.push_str(&format!("  » {} is now {}\n", r.from.id, r.to.id));
            }
            for k in &ch.kinds_changed {
                out.push_str(&format!("  ~ {}: {} -> {}\n", k.id, crate::kind_name(k.from), crate::kind_name(k.to)));
            }
            for (sign, links) in [('+', &ch.links_added), ('-', &ch.links_removed)] {
                out.push_str(&links_text(sign, links));
            }
            for k in &ch.contracts {
                out.push_str(&format!("  ~ {}\n", k.summary()));
            }
            for m in &ch.migrations {
                out.push_str(&format!("  ~ {}\n", m.summary()));
            }
            out.push('\n');
        }
        if self.chapters.is_empty() {
            out.push_str("No commit changed the map.\n");
        }
        out
    }
}

/// Links as lines; an image built from many blocks (a Dockerfile copying the whole repository) is
/// one line rather than one each.
fn links_text(sign: char, links: &[Link]) -> String {
    let mut builds: HashMap<&str, Vec<&str>> = HashMap::new();
    for l in links.iter().filter(|l| l.kind == LinkKind::Builds) {
        builds.entry(&l.from).or_default().push(&l.to);
    }
    let mut out = String::new();
    let mut said = HashSet::new();
    for l in links {
        let many = builds.get(l.from.as_str()).filter(|to| l.kind == LinkKind::Builds && to.len() >= 3);
        match many {
            Some(to) if said.insert(l.from.as_str()) => {
                out.push_str(&format!("  {sign} {} builds {} blocks: {}\n", l.from, to.len(), to.join(", ")))
            }
            Some(_) => {}
            None => {
                let guess = if l.certainty == crate::Certainty::Inferred { " (a guess)" } else { "" };
                out.push_str(&format!("  {sign} {} {} {}{guess}\n", l.from, link_verb(l.kind), l.to));
            }
        }
    }
    out
}

fn link_verb(k: LinkKind) -> &'static str {
    match k {
        LinkKind::Uses => "uses",
        LinkKind::Builds => "builds",
        LinkKind::Runs => "runs",
        LinkKind::DependsOn => "depends on",
        LinkKind::Connects => "connects to",
        LinkKind::Calls => "calls",
    }
}

fn role_name(r: Role) -> &'static str {
    match r {
        Role::Web => "web",
        Role::Api => "api",
        Role::Cli => "cli",
        Role::Library => "library",
        Role::Database => "database",
        Role::Cache => "cache",
        Role::Queue => "queue",
        Role::Search => "search",
        Role::Storage => "storage",
        Role::Mail => "mail",
    }
}

/// The files of a commit as assay reads them, carried from commit to commit.
struct Tree {
    files: BTreeSet<String>,
    snapshot: Snapshot,
    /// `files` changed since `snapshot.files` was made from them.
    stale: bool,
    /// What its contracts' and migrations' texts were read as.
    cache: crate::Caches,
}

impl Tree {
    fn new(name: &str) -> Self {
        Self {
            files: BTreeSet::new(),
            snapshot: Snapshot { name: name.to_string(), ..Default::default() },
            stale: false,
            cache: Default::default(),
        }
    }

    /// The files of `commit`, and the text of those assay reads.
    fn at(git: &Git, blobs: &mut Blobs, name: &str, commit: &str) -> anyhow::Result<Self> {
        let mut tree = Self::new(name);
        let out = git.out(&["ls-tree", "-r", "-z", "--full-tree", commit])?;
        for entry in out.split(|b| *b == 0).filter(|e| !e.is_empty()) {
            // <mode> <type> <object>\t<path>
            let Some(tab) = entry.iter().position(|b| *b == b'\t') else { continue };
            let meta = String::from_utf8_lossy(&entry[..tab]);
            let [mode, kind, object] = meta.split(' ').collect::<Vec<_>>()[..] else { continue };
            if kind != "blob" {
                continue;
            }
            let path = String::from_utf8_lossy(&entry[tab + 1..]).into_owned();
            if mode != SYMLINK
                && crate::gathers(&path)
                && let Some(text) = blobs.text(&path, object)?
            {
                tree.snapshot.texts.insert(path.clone(), text);
            }
            tree.files.insert(path);
        }
        tree.stale = true;
        Ok(tree)
    }

    /// A commit's changes to the files.
    fn apply(&mut self, blobs: &mut Blobs, changes: &[FileChange]) -> anyhow::Result<()> {
        for c in changes {
            self.cache.migrations.forget(&c.path);
            // a submodule is no file of the repository's
            if c.status == b'D' || c.mode == GITLINK {
                self.stale |= self.files.remove(&c.path);
                self.snapshot.texts.remove(&c.path);
                continue;
            }
            self.stale |= self.files.insert(c.path.clone());
            let text = if c.mode != SYMLINK && crate::gathers(&c.path) { blobs.text(&c.path, &c.blob)? } else { None };
            match text {
                Some(t) => self.snapshot.texts.insert(c.path.clone(), t),
                None => self.snapshot.texts.remove(&c.path),
            };
        }
        Ok(())
    }

    /// The map of the files as they are, at `commit`; none when its assay.toml does not read.
    fn map(&mut self, commit: &str) -> Option<RepoMap> {
        if self.stale {
            self.snapshot.files = self.files.iter().cloned().collect();
            self.stale = false;
        }
        self.snapshot.commit = Some(commit.to_string());
        crate::map_cached(&self.snapshot, &mut self.cache).ok()
    }
}

/// A commit along first parents, with what it changed to the files from its first parent.
struct Commit {
    sha: String,
    parents: Vec<String>,
    author: String,
    email: String,
    at: i64,
    title: String,
    files: Vec<FileChange>,
}

struct FileChange {
    /// `A`, `M`, `D` or `T` (a file turned into a link, or back).
    status: u8,
    /// Its mode and blob after the commit.
    mode: String,
    blob: String,
    path: String,
}

impl Commit {
    /// Whether it could change the map: it adds or removes files (the folders a block holds, what
    /// tells some), or changes the text of one assay reads.
    fn may_change_map(&self) -> bool {
        self.files.iter().any(|f| f.status != b'M' || crate::gathers(&f.path))
    }
}

/// `git log` along first parents, the latest first: each commit's head (`\x01`, then its fields,
/// each ended by `\x02`), then its changes from its first parent as `--raw -z` prints them: `:`,
/// the modes, the blobs and the status, a NUL, the path, a NUL.
struct Log {
    child: Child,
    out: BufReader<ChildStdout>,
}

const LOG_FORMAT: &str = "--format=%x01%H%x02%P%x02%aN%x02%aE%x02%ct%x02%s%x02";

impl Log {
    fn new(git: &Git, range: &[&str]) -> anyhow::Result<Self> {
        let mut child = git
            .cmd()
            .args([
                "log",
                "--first-parent",
                "--diff-merges=first-parent",
                "--root",
                "--raw",
                "--no-renames",
                "--no-abbrev",
                "-z",
                LOG_FORMAT,
            ])
            .args(range)
            .arg("--")
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()?;
        let mut out = BufReader::new(child.stdout.take().ok_or_else(|| anyhow::anyhow!("git log: no output"))?);
        // up to the first commit's mark
        out.read_until(1, &mut Vec::new())?;
        Ok(Self { child, out })
    }

    fn next(&mut self) -> anyhow::Result<Option<Commit>> {
        let mut buf = Vec::new();
        if self.out.read_until(1, &mut buf)? == 0 {
            anyhow::ensure!(self.child.wait()?.success(), "git log failed");
            return Ok(None);
        }
        if buf.last() == Some(&1) {
            buf.pop();
        }
        parse_commit(&buf).map(Some)
    }
}

impl Drop for Log {
    fn drop(&mut self) {
        // read no further than needed
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_commit(chunk: &[u8]) -> anyhow::Result<Commit> {
    let mut fields = Vec::with_capacity(6);
    let mut rest = chunk;
    for _ in 0..6 {
        let end = rest.iter().position(|b| *b == 2).ok_or_else(|| anyhow::anyhow!("git log: a commit's head is cut short"))?;
        fields.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        rest = &rest[end + 1..];
    }
    let mut files = Vec::new();
    let mut tokens = rest.split(|b| *b == 0);
    while let Some(t) = tokens.next() {
        let t = t.trim_ascii_start();
        let Some(meta) = t.strip_prefix(b":") else { continue };
        let Some(path) = tokens.next() else { break };
        let meta = String::from_utf8_lossy(meta);
        // old mode, new mode, old blob, new blob, status
        let [_, mode, _, blob, status] = meta.split(' ').collect::<Vec<_>>()[..] else { continue };
        files.push(FileChange {
            status: status.as_bytes().first().copied().unwrap_or(b'M'),
            mode: mode.to_string(),
            blob: blob.to_string(),
            path: String::from_utf8_lossy(path).into_owned(),
        });
    }
    let [sha, parents, author, email, at, title] = <[String; 6]>::try_from(fields).map_err(|_| anyhow::anyhow!("git log: six fields"))?;
    Ok(Commit {
        parents: parents.split_whitespace().map(str::to_string).collect(),
        sha,
        author,
        email,
        at: at.parse().unwrap_or(0),
        title,
        files,
    })
}

/// The text of blobs, by `git cat-file --batch-command`: a blob's size first (`info`), when it may
/// be too large to read, then its text (`contents`).
struct Blobs {
    child: Child,
    input: Option<ChildStdin>,
    out: BufReader<ChildStdout>,
}

impl Blobs {
    fn new(git: &Git) -> anyhow::Result<Self> {
        let mut child =
            git.cmd().args(["cat-file", "--batch-command"]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?;
        let input = child.stdin.take();
        let out = BufReader::new(child.stdout.take().ok_or_else(|| anyhow::anyhow!("git cat-file: no output"))?);
        Ok(Self { child, input, out })
    }

    /// The text of `path`'s blob, as [`crate::text_of`] has it; none when it is not there, or a
    /// contract too large to compare: read, it would only be left unread, and a history may hold
    /// thousands of its versions.
    fn text(&mut self, path: &str, blob: &str) -> anyhow::Result<Option<String>> {
        if crate::contracts::named(path) && self.ask("info", blob)?.is_none_or(|n| n > crate::contracts::MAX_BYTES) {
            return Ok(None);
        }
        let Some(size) = self.ask("contents", blob)? else { return Ok(None) };
        let mut data = vec![0; size + 1];
        self.out.read_exact(&mut data)?;
        data.pop();
        Ok(crate::text_of(path, data))
    }

    /// Asks `command` of a blob, and reads the head of the answer (`<blob> <type> <size>`): its
    /// size; none when it is not there (`<blob> missing`).
    fn ask(&mut self, command: &str, blob: &str) -> anyhow::Result<Option<usize>> {
        let input = self.input.as_mut().ok_or_else(|| anyhow::anyhow!("git cat-file: closed"))?;
        writeln!(input, "{command} {blob}")?;
        input.flush()?;
        let mut head = String::new();
        self.out.read_line(&mut head)?;
        let [_, _, size] = head.trim_end().split(' ').collect::<Vec<_>>()[..] else { return Ok(None) };
        Ok(Some(size.parse()?))
    }
}

impl Drop for Blobs {
    fn drop(&mut self) {
        // its input closed, it ends
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

struct Git<'a>(&'a Path);

impl Git<'_> {
    fn cmd(&self) -> Command {
        let mut c = Command::new("git");
        c.arg("-C").arg(self.0);
        c
    }

    fn out(&self, args: &[&str]) -> anyhow::Result<Vec<u8>> {
        let out = self.cmd().args(args).output()?;
        anyhow::ensure!(out.status.success(), "git {}: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim());
        Ok(out.stdout)
    }

    fn ok(&self, args: &[&str]) -> bool {
        self.cmd().args(args).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    /// A commit's commit time.
    fn time(&self, commit: &str) -> anyhow::Result<i64> {
        Ok(String::from_utf8_lossy(&self.out(&["log", "-1", "--format=%ct", commit])?).trim().parse()?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A contract too large to compare is not read from git, while another file of the same size
    /// is.
    #[test]
    fn a_contract_too_large_is_not_read() {
        let dir = std::env::temp_dir().join(format!("assay-blobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let git = Git(&dir);
        git.out(&["init", "-q"]).unwrap();
        let big = "x".repeat(crate::contracts::MAX_BYTES + 1);
        let mut put = git.cmd().args(["hash-object", "-w", "--stdin"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
        put.stdin.take().unwrap().write_all(big.as_bytes()).unwrap();
        let blob = String::from_utf8(put.wait_with_output().unwrap().stdout).unwrap().trim().to_string();
        let mut blobs = Blobs::new(&git).unwrap();
        assert_eq!(blobs.text("api/openapi.json", &blob).unwrap(), None);
        assert_eq!(blobs.text("package.json", &blob).unwrap().map(|t| t.len()), Some(big.len()));
        assert_eq!(blobs.text("api/openapi.json", "0000000000000000000000000000000000000000").unwrap(), None, "not there");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
