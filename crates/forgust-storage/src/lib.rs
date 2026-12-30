//! Git storage service (ADR-0002, ADR-0012).
//!
//! The [`Storage`] trait is the boundary every caller uses. v1 ships one in-process
//! implementation, [`LocalStorage`]: git processes for writes and transfer, a pool of
//! long-lived `git cat-file --batch-command` processes, and gitoxide for hot reads on
//! repos it can open. Callers never see which backend served a request.

#![forbid(unsafe_code)]

mod catfile;
mod cli;
mod local;
mod types;

pub use forgust_diff::{Diff, DiffFile, DiffHunk, DiffLine, DiffLineKind, DiffOptions, FileStat, map_old_line_to_new, parse_unified_diff};
pub use local::{LocalStorage, LocalStorageConfig, REBASE_PREFIX, git_slot, outside_git, remote_git, replay_rebases};
pub use types::*;

use async_trait::async_trait;
use std::collections::HashMap;
use std::path::Path;

pub type Result<T, E = StorageError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("repository {0} not found")]
    RepoNotFound(i64),
    #[error("repository {0} already exists")]
    RepoExists(i64),
    #[error("revision not found: {0}")]
    RevisionNotFound(String),
    #[error("path not found: {0}")]
    PathNotFound(String),
    #[error("invalid argument: {0}")]
    Invalid(String),
    #[error("git command failed: {0}")]
    Git(String),
    #[error("merge conflict in {0:?}")]
    Conflict(Vec<String>),
    #[error("ref {0} changed concurrently")]
    RefChanged(String),
    /// `a` and `a/b` are a file and a folder of the same name: git has one or the other.
    #[error("git cannot have the ref {name} beside {existing}")]
    RefInTheWay { name: String, existing: String },
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("too many git processes are running; try again")]
    Busy,
    /// The commit was not made.
    #[error("the commit could not be signed: {0}")]
    Signing(String),
}

/// Signs the commits this server makes.
#[async_trait]
pub trait CommitSigner: Send + Sync + 'static {
    /// The armored signature of a commit object, or why there is none.
    async fn sign(&self, commit: &[u8]) -> std::result::Result<String, String>;
}

/// The storage boundary. All methods are keyed by repo ID (ADR-0009).
/// One change of a [`Storage::transact_refs`] transaction.
#[derive(Debug, Clone)]
pub struct RefChange {
    pub name: String,
    /// The new target; None deletes the ref.
    pub new: Option<String>,
    /// What it must point at first (a null id, `ZERO_OID` or 64 zeros: must
    /// not exist); None: anything.
    pub old: Option<String>,
}

#[async_trait]
pub trait Storage: Send + Sync + 'static {
    async fn create_repo(&self, repo: i64, opts: CreateRepoOptions) -> Result<()>;
    async fn delete_repo(&self, repo: i64) -> Result<()>;
    async fn repo_exists(&self, repo: i64) -> Result<bool>;
    async fn set_default_branch(&self, repo: i64, branch: &str) -> Result<()>;
    async fn default_branch(&self, repo: i64) -> Result<Option<String>>;
    async fn is_empty(&self, repo: i64) -> Result<bool>;

    /// Spawn `git upload-pack` / `git receive-pack` and hand back its pipes.
    async fn spawn_service(&self, repo: i64, service: GitService, opts: ServiceOptions) -> Result<ServiceProcess>;

    /// The commit a revision names. A full ref name (`refs/heads/x`) names that ref and nothing else.
    async fn resolve(&self, repo: i64, rev: &str) -> Result<Option<String>>;
    async fn refs(&self, repo: i64, prefix: &str) -> Result<Vec<RefInfo>>;
    async fn tree(&self, repo: i64, commit: &str, path: &str) -> Result<Vec<TreeEntry>>;
    /// Every file path at `commit` (at most `max`); the bool says it was cut short.
    async fn list_paths(&self, repo: i64, commit: &str, max: usize) -> Result<(Vec<String>, bool)>;
    /// Every blob at `commit` with its size (at most `max`); the bool says it was cut short.
    async fn tree_sizes(&self, repo: i64, commit: &str, max: usize) -> Result<(Vec<(String, u64)>, bool)>;
    /// Every file at `commit` with its mode, object id and size (at most `max`);
    /// the bool says it was cut short. Submodules are left out, symlinks are not.
    async fn tree_blobs(&self, repo: i64, commit: &str, max: usize) -> Result<(Vec<TreeBlob>, bool)>;
    /// Paths that differ between two commits, with the new object of each.
    async fn changed_blobs(&self, repo: i64, old: &str, new: &str) -> Result<Vec<BlobChange>>;
    /// Blobs by id, in the order asked: the full size and up to `max_bytes` of
    /// content each; `None` for an id that is missing or not a blob.
    async fn blobs_by_id(&self, repo: i64, oids: &[String], max_bytes: usize) -> Result<Vec<Option<(u64, Vec<u8>)>>>;
    /// Bytes the repository's objects take on disk (loose and packed).
    async fn disk_size(&self, repo: i64) -> Result<u64>;
    async fn blob(&self, repo: i64, commit: &str, path: &str, max_bytes: usize) -> Result<Blob>;
    async fn commit(&self, repo: i64, rev: &str) -> Result<Option<CommitInfo>>;
    /// The commits these shas name, whole or cut short (7 characters at least); nothing for those the
    /// repository does not have, or has two of.
    async fn commits_named(&self, repo: i64, shas: &[String]) -> Result<Vec<CommitInfo>>;
    async fn log(&self, repo: i64, rev: &str, path: Option<&str>, skip: usize, limit: usize) -> Result<Vec<CommitInfo>>;
    /// A branch's own line of commits from `from`, newest first: a merge is one commit, what it
    /// brought is left out (`--first-parent`). `limit` of them; with a filter, those found before
    /// `budget` runs out, and `next` says where to go on from.
    async fn trunk(&self, repo: i64, from: &str, filter: &TrunkFilter, limit: usize, budget: std::time::Duration) -> Result<TrunkPage>;
    /// The ids of that line from `from`, newest first, without those `not` has: `max` at most. Of
    /// `filter`, the paths only.
    async fn trunk_ids(&self, repo: i64, from: &str, not: Option<&str>, filter: &TrunkFilter, max: usize) -> Result<Vec<String>>;
    /// The files each of these commits changed, a merge against its first parent: (commit, paths);
    /// nothing for those the repository does not have.
    async fn files_changed(&self, repo: i64, commits: &[String]) -> Result<Vec<(String, Vec<String>)>>;
    /// The last commit of each entry of the directory `dir` at `commit`, by its
    /// path, or of the entries `only` of it (a few: each slows the walk). Those
    /// found within `budget`, and whether that is all of them.
    async fn last_commits(
        &self,
        repo: i64,
        commit: &str,
        dir: &str,
        only: &[String],
        budget: std::time::Duration,
    ) -> Result<(HashMap<String, CommitInfo>, bool)>;
    /// Commits reachable from `rev`.
    async fn commit_count(&self, repo: i64, rev: &str) -> Result<u64>;
    /// Commits reachable from `to` but not from `from` (`from..to`), newest first.
    async fn log_between(&self, repo: i64, from: &str, to: &str, limit: usize) -> Result<Vec<CommitInfo>>;
    /// How many `log_between` would list without its limit.
    async fn count_between(&self, repo: i64, from: &str, to: &str) -> Result<u64>;
    async fn diff(&self, repo: i64, from: Option<&str>, to: &str, opts: DiffOptions) -> Result<Diff>;
    async fn blame(&self, repo: i64, commit: &str, path: &str) -> Result<Vec<BlameHunk>>;
    async fn archive(&self, repo: i64, commit: &str, format: ArchiveFormat, prefix: &str) -> Result<ServiceProcess>;
    /// The tags on these commits: (tag, commit).
    async fn tags_on(&self, repo: i64, commits: &[String]) -> Result<Vec<(String, String)>>;
    /// Those of `tags` whose commit `rev` has, or without it all that are there: (tag, commit).
    async fn tags_in(&self, repo: i64, rev: Option<&str>, tags: &[String]) -> Result<Vec<(String, String)>>;
    /// The branches whose last commit `rev` has: (branch, commit).
    async fn branches_in(&self, repo: i64, rev: &str) -> Result<Vec<(String, String)>>;
    async fn is_ancestor(&self, repo: i64, ancestor: &str, descendant: &str) -> Result<bool>;
    /// Those of `among` that have `commit`: itself, and what came after it. One git does not have is left out.
    async fn having(&self, repo: i64, commit: &str, among: &[String]) -> Result<Vec<String>>;
    /// Those of `commits` that `rev` has. One git does not have is left out.
    async fn had_by(&self, repo: i64, rev: &str, commits: &[String]) -> Result<Vec<String>>;
    /// Those of `commits` that are on the own line (from first parent to first parent) of one of `heads`.
    async fn on_lines(&self, repo: i64, heads: &[String], commits: &[String]) -> Result<Vec<String>>;
    async fn merge_base(&self, repo: i64, a: &str, b: &str) -> Result<Option<String>>;
    /// A working copy of `commit` written at `dest`, a folder that does not exist yet: a clone
    /// that borrows the repository's objects (every commit of it can be read there), at that
    /// commit, detached. Nothing of the repository's own config, hooks, LFS files or submodules.
    async fn work_copy(&self, repo: i64, commit: &str, dest: &Path) -> Result<()>;

    /// Repack (all of it when `full`, which also deletes unreachable loose
    /// objects two weeks old) and write the commit-graph.
    async fn maintenance(&self, repo: i64, full: bool) -> Result<()>;
    /// Write a bundle of all refs; returns false for an empty repo (nothing to bundle).
    async fn bundle_create(&self, repo: i64, dest: &Path) -> Result<bool>;
    async fn restore_from_bundle(&self, repo: i64, bundle: Option<&Path>, opts: CreateRepoOptions) -> Result<()>;
    async fn ref_format(&self, repo: i64) -> Result<RefFormat>;
    /// The object format of a remote, from the length of the ids it lists;
    /// None for an empty remote, which has no id to tell.
    async fn remote_object_format(&self, url: &str, config: &[(String, String)]) -> Result<Option<ObjectFormat>>;

    /// Set `name` to `new`. With `expected_old`, only if the ref currently has that
    /// value (`ZERO_OID`, or the 64-zero id: must not exist): compare-and-swap.
    async fn update_ref(&self, repo: i64, name: &str, new: &str, expected_old: Option<&str>) -> Result<()>;
    async fn delete_ref(&self, repo: i64, name: &str, expected_old: Option<&str>) -> Result<()>;
    /// Set many refs in one transaction (no compare-and-swap): imports.
    async fn update_refs(&self, repo: i64, updates: &[(String, String)]) -> Result<()>;
    /// Several ref changes in one transaction: all of them happen, or none.
    /// (Deleting `foo` and creating `foo/bar` take two.)
    async fn transact_refs(&self, repo: i64, changes: &[RefChange]) -> Result<()>;
    /// Names and targets of the refs under `prefixes`, without reading their
    /// objects (unlike [`Storage::refs`]).
    async fn ref_targets(&self, repo: i64, prefixes: &[&str]) -> Result<Vec<(String, String)>>;
    /// In-memory merge of `theirs` into `ours` (no working copy).
    async fn merge_tree(&self, repo: i64, ours: &str, theirs: &str, merge_base: Option<&str>) -> Result<MergeTreeResult>;
    /// Write an annotated tag object `name` pointing at commit `target`; returns its id
    /// (the ref is set separately, with `update_ref`).
    async fn tag_object(&self, repo: i64, name: &str, target: &str, message: &str, tagger: &Identity) -> Result<String>;
    async fn commit_tree(
        &self,
        repo: i64,
        tree: &str,
        parents: &[String],
        message: &str,
        author: &Identity,
        committer: &Identity,
    ) -> Result<String>;
    /// Commit `tree` with the author and the date of the commit `of`. Never signed: nobody checked who
    /// that author is.
    async fn commit_as(&self, repo: i64, tree: &str, parents: &[String], message: &str, of: &str, committer: &Identity) -> Result<String>;
    /// The tree of `base` (a commit) with `changes` applied: a file's new
    /// content, or `None` to delete it. Keeps each existing file's mode (new
    /// files are 100644); refuses paths that are directories, symlinks or
    /// submodules. No working copy is involved.
    async fn tree_with_changes(&self, repo: i64, base: &str, changes: &[FileChange]) -> Result<String>;
    /// Commits in `from..to`, oldest first.
    async fn rev_list(&self, repo: i64, from: &str, to: &str, merges_only: bool) -> Result<Vec<String>>;
    /// Commits reachable from `to` and not from `exclude`, newest first, with
    /// their authors as the `.mailmap` at `to` names them (as shortlog and
    /// blame do); merge commits left out with `no_merges`. At most `max`: the
    /// flag says when there were more.
    async fn walk(&self, repo: i64, exclude: Option<&str>, to: &str, no_merges: bool, max: usize) -> Result<(Vec<CommitStamp>, bool)>;
    /// For each of these branches (names without `refs/heads/`), the commits it has that `base`
    /// has not (ahead) and those `base` has that it has not (behind): (name, ahead, behind).
    async fn ahead_behind(&self, repo: i64, base: &str, names: &[String]) -> Result<Vec<(String, u64, u64)>>;
    /// Replay the commits of `upstream..tip` onto `onto`; returns the new tip.
    /// Uses `git replay`, falling back to one `merge-tree` per commit. Refuses
    /// ranges with merge commits.
    async fn rebase(&self, repo: i64, onto: &str, upstream: &str, tip: &str, committer: &Identity) -> Result<String>;
    /// Fetch `refspecs` from another server over http(s) (imports). `config` is
    /// passed as `GIT_CONFIG_*` environment variables (credentials, pinned
    /// addresses), never on the command line.
    async fn fetch(&self, repo: i64, url: &str, refspecs: &[String], config: &[(String, String)]) -> Result<()>;
    /// Push `refspecs` to another server over http(s) (push mirrors), with
    /// `config` as for [`Storage::fetch`]. `prune` deletes the remote refs the
    /// refspecs cover that are gone here.
    async fn push(&self, repo: i64, url: &str, refspecs: &[String], config: &[(String, String)], prune: bool) -> Result<()>;
    /// The branch another server's HEAD names (its default branch), with
    /// `config` as for [`Storage::fetch`]; None when it does not say.
    async fn remote_head(&self, repo: i64, url: &str, config: &[(String, String)]) -> Result<Option<String>>;
    /// Blob ids and sizes of small blobs reachable from any ref (LFS pointer scan):
    /// at most `max_size` bytes each.
    async fn small_blobs(&self, repo: i64, max_size: u64) -> Result<Vec<String>>;
    /// Raw content of a blob by id.
    async fn blob_by_id(&self, repo: i64, oid: &str, max_bytes: usize) -> Result<Vec<u8>>;

    // A push being received: its objects are still in git's quarantine
    // directory (`GIT_QUARANTINE_PATH` of the pre-receive hook, under the
    // repo's `objects/`: `tmp_objdir-incoming-*`), seen with the repo's own objects. None: no quarantine.

    /// Commits reachable from `tips` and from no ref yet: what a push adds,
    /// newest first, at most `limit`.
    async fn new_commits(&self, repo: i64, quarantine: Option<&Path>, tips: &[String], limit: usize) -> Result<Vec<String>>;
    /// Raw commit objects (headers and message, as hashed), in the order asked.
    async fn raw_commits(&self, repo: i64, quarantine: Option<&Path>, shas: &[String]) -> Result<Vec<(String, Vec<u8>)>>;
    /// Blobs a push adds (reachable from `tips`, from no ref yet): (path, size),
    /// at most `limit`.
    async fn new_blobs(&self, repo: i64, quarantine: Option<&Path>, tips: &[String], limit: usize) -> Result<Vec<(String, u64)>>;
    /// Paths that differ between two commits.
    async fn changed_paths(&self, repo: i64, quarantine: Option<&Path>, old: &str, new: &str) -> Result<Vec<String>>;

    /// Drop idle helper processes.
    fn reap_idle(&self) {}
    /// Live `git cat-file` helper processes (for metrics).
    fn catfile_processes(&self) -> usize {
        0
    }
}
