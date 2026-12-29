use serde::Serialize;
use std::pin::Pin;
use tokio::io::{AsyncRead, AsyncWrite};

/// "No object": a ref that must not exist yet, or one created or deleted.
/// Storage takes it for the repository's own null id (64 zeros in a SHA-256
/// one); compare with `is_zero_oid`, which accepts both.
pub const ZERO_OID: &str = "0000000000000000000000000000000000000000";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum RefFormat {
    #[default]
    Files,
    Reftable,
}

impl RefFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            RefFormat::Files => "files",
            RefFormat::Reftable => "reftable",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "files" => Some(RefFormat::Files),
            "reftable" => Some(RefFormat::Reftable),
            _ => None,
        }
    }
}

/// The hash a repository names its objects with; chosen at creation, for good.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ObjectFormat {
    #[default]
    Sha1,
    Sha256,
}

impl ObjectFormat {
    pub fn as_str(&self) -> &'static str {
        match self {
            ObjectFormat::Sha1 => "sha1",
            ObjectFormat::Sha256 => "sha256",
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "sha1" => Some(ObjectFormat::Sha1),
            "sha256" => Some(ObjectFormat::Sha256),
            _ => None,
        }
    }
    /// The format of an object id, by its length.
    pub fn of_oid(oid: &str) -> Option<Self> {
        match oid.len() {
            40 => Some(ObjectFormat::Sha1),
            64 => Some(ObjectFormat::Sha256),
            _ => None,
        }
    }
    /// Length of an id in a raw tree object.
    pub fn raw_len(&self) -> usize {
        match self {
            ObjectFormat::Sha1 => 20,
            ObjectFormat::Sha256 => 32,
        }
    }
    pub fn null_oid(&self) -> &'static str {
        match self {
            ObjectFormat::Sha1 => ZERO_OID,
            ObjectFormat::Sha256 => "0000000000000000000000000000000000000000000000000000000000000000",
        }
    }
    pub fn empty_tree(&self) -> &'static str {
        match self {
            ObjectFormat::Sha1 => "4b825dc642cb6eb9a060e54bf8d69288fbee4904",
            ObjectFormat::Sha256 => "6ef19b41225c5369f1c104d45d8d85efa9b057b53b14b4b9b939dd74decc5321",
        }
    }
    /// `oid`, or this format's null id when `oid` is a null id of any length.
    pub fn own<'a>(&self, oid: &'a str) -> &'a str {
        if is_zero_oid(oid) { self.null_oid() } else { oid }
    }
}

#[derive(Debug, Clone, Default)]
pub struct CreateRepoOptions {
    pub default_branch: String,
    pub ref_format: RefFormat,
    pub object_format: ObjectFormat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitService {
    UploadPack,
    ReceivePack,
    UploadArchive,
}

impl GitService {
    pub fn name(&self) -> &'static str {
        match self {
            GitService::UploadPack => "git-upload-pack",
            GitService::ReceivePack => "git-receive-pack",
            GitService::UploadArchive => "git-upload-archive",
        }
    }
    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "git-upload-pack" => Some(GitService::UploadPack),
            "git-receive-pack" => Some(GitService::ReceivePack),
            "git-upload-archive" => Some(GitService::UploadArchive),
            _ => None,
        }
    }
    pub(crate) fn subcommand(&self) -> &'static str {
        &self.name()[4..]
    }
}

#[derive(Debug, Clone, Default)]
pub struct ServiceOptions {
    /// HTTP smart protocol: `--stateless-rpc`.
    pub stateless_rpc: bool,
    /// HTTP `info/refs`: `--advertise-refs`.
    pub advertise_refs: bool,
    /// Value of the `Git-Protocol` header / `GIT_PROTOCOL` SSH env (for v2).
    pub git_protocol: Option<String>,
    /// Extra environment, passed through to hooks.
    pub env: Vec<(String, String)>,
    /// `core.hooksPath` for this invocation.
    pub hooks_path: Option<std::path::PathBuf>,
}

/// A running git process. Write the request to `stdin`, read the response from
/// `stdout`, then `wait()` for its exit status.
pub struct ServiceProcess {
    pub stdin: Option<Pin<Box<dyn AsyncWrite + Send + Unpin>>>,
    pub stdout: Pin<Box<dyn AsyncRead + Send + Unpin>>,
    pub stderr: Option<Pin<Box<dyn AsyncRead + Send + Unpin>>>,
    pub child: tokio::process::Child,
    /// The process's slot under the git process limit, freed with it.
    pub slot: Option<tokio::sync::OwnedSemaphorePermit>,
}

impl ServiceProcess {
    pub async fn wait(mut self) -> std::io::Result<std::process::ExitStatus> {
        drop(self.stdin.take());
        self.child.wait().await
    }
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct RefInfo {
    pub name: String,
    pub target: String,
    /// For annotated tags: the commit the tag points to.
    pub peeled: Option<String>,
    /// When it was made, for an annotated tag; when its commit was, for any other ref: git keeps nothing else.
    pub created_at: i64,
    pub commit: Option<CommitSummary>,
}

#[derive(Debug, Clone, Default, Serialize, utoipa::ToSchema)]
pub struct CommitSummary {
    pub id: String,
    pub subject: String,
    pub author_name: String,
    /// Of a ref's commit alone: for the server to tell who it is.
    #[serde(skip)]
    pub author_email: String,
    /// The account with that (verified) email, filled in by the server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author_username: Option<String>,
    pub committed_at: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Tree,
    Blob,
    Executable,
    Symlink,
    Submodule,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct TreeEntry {
    pub name: String,
    pub path: String,
    pub kind: EntryKind,
    pub id: String,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct Blob {
    pub id: String,
    pub size: u64,
    pub kind: EntryKind,
    /// Up to `max_bytes` of content.
    #[serde(skip)]
    pub data: Vec<u8>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct Person {
    pub name: String,
    pub email: String,
    pub time: i64,
    /// The account with this (verified) email, filled in by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

/// A commit as a history walk sees it: who wrote it and when (author time,
/// seconds since the epoch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitStamp {
    pub id: String,
    pub author_name: String,
    pub author_email: String,
    pub time: i64,
}

#[derive(Debug, Clone, Serialize, serde::Deserialize, utoipa::ToSchema)]
pub struct CommitInfo {
    pub id: String,
    pub parents: Vec<String>,
    pub author: Person,
    pub committer: Person,
    pub subject: String,
    pub body: String,
}

/// What to keep of a branch's own line of commits ([`crate::Storage::trunk`]).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrunkFilter {
    /// Changes to these files and folders (none: anywhere)…
    pub only: Vec<String>,
    /// …but not to these.
    pub except: Vec<String>,
    /// These words in the message, whatever their case.
    pub words: Option<String>,
}

impl TrunkFilter {
    /// It keeps every commit.
    pub fn is_empty(&self) -> bool {
        self.only.is_empty() && self.except.is_empty() && self.words.is_none()
    }
}

/// Commits of a branch's own line, newest first ([`crate::Storage::trunk`]).
#[derive(Debug, Clone, Default, Serialize, serde::Deserialize)]
pub struct TrunkPage {
    pub commits: Vec<CommitInfo>,
    /// The commit to go on from; None once the whole line was read.
    pub next: Option<String>,
}

#[derive(Debug, Clone, Serialize, utoipa::ToSchema)]
pub struct BlameHunk {
    pub commit: CommitSummary,
    /// First line of the hunk in the final file (1-based).
    pub start_line: usize,
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    TarGz,
    Zip,
    Tar,
}

impl ArchiveFormat {
    pub fn from_ext(ext: &str) -> Option<Self> {
        match ext {
            "tar.gz" | "tgz" => Some(ArchiveFormat::TarGz),
            "zip" => Some(ArchiveFormat::Zip),
            "tar" => Some(ArchiveFormat::Tar),
            _ => None,
        }
    }
    pub fn ext(&self) -> &'static str {
        match self {
            ArchiveFormat::TarGz => "tar.gz",
            ArchiveFormat::Zip => "zip",
            ArchiveFormat::Tar => "tar",
        }
    }
    pub fn content_type(&self) -> &'static str {
        match self {
            ArchiveFormat::TarGz => "application/gzip",
            ArchiveFormat::Zip => "application/zip",
            ArchiveFormat::Tar => "application/x-tar",
        }
    }
}

/// One file of a commit made by the server (suggestions, web edits).
#[derive(Debug, Clone)]
pub struct FileChange {
    pub path: String,
    /// New content; `None` deletes the file.
    pub content: Option<Vec<u8>>,
}

/// A file of a commit's tree, with what is needed to read it without its path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeBlob {
    pub path: String,
    /// Git file mode: `0o100644`, `0o100755`, or `0o120000` for a symlink.
    pub mode: u32,
    pub oid: String,
    pub size: u64,
}

/// A path that differs between two commits (renames are a delete and an add).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobChange {
    pub path: String,
    /// Mode in the new commit; 0 when the path is gone.
    pub mode: u32,
    /// Object in the new commit; `None` when the path is gone.
    pub oid: Option<String>,
}

/// A full object id, SHA-1 (40 hex digits) or SHA-256 (64).
pub fn is_valid_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

/// `oid`, or when it is a null id, the null id of `like`'s format: what
/// Forgust says outside about a ref created or deleted (webhooks, CI), in the
/// repository's own format whatever null id was used inside.
pub fn null_as<'a>(oid: &'a str, like: &str) -> &'a str {
    match ObjectFormat::of_oid(like) {
        Some(f) => f.own(oid),
        None => oid,
    }
}

/// The null id of either format: "no object".
pub fn is_zero_oid(s: &str) -> bool {
    matches!(s.len(), 40 | 64) && s.bytes().all(|b| b == b'0')
}

/// Reject revisions that git could read as options or that contain odd characters.
pub fn validate_rev(rev: &str) -> bool {
    !rev.is_empty()
        && !rev.starts_with('-')
        && rev.len() < 1024
        && !rev.contains("..")
        // `^{/regex}` searches the whole history for a message
        && !rev.contains("^{/")
        && !rev.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ' || b == b':' || b == b'\\')
}

/// A full ref name Forgust writes: git's own rules, a little stricter.
pub fn validate_ref(name: &str) -> bool {
    name.starts_with("refs/")
        && !name.contains("..")
        && !name.contains("@{")
        && !name.ends_with('/')
        && !name.ends_with(".lock")
        && !name.bytes().any(|b| b <= b' ' || b == 0x7f || b"~^:?*[\\".contains(&b))
}

/// The name of a branch, not a revision such as `main~1`.
pub fn validate_branch(name: &str) -> bool {
    validate_rev(name) && validate_ref(&format!("refs/heads/{name}"))
}

/// Reject paths that escape the tree or carry control characters.
pub fn validate_path(path: &str) -> bool {
    path.len() < 4096
        && !path.starts_with('/')
        && !path.starts_with('-')
        && !path.split('/').any(|seg| seg == ".." || seg == ".")
        && !path.bytes().any(|b| b < 0x20 || b == 0x7f)
}

/// Who a server-made commit is attributed to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeTreeResult {
    /// The merged tree (written to the object store even when it has conflicts).
    pub tree: String,
    /// Paths with conflicts; empty when the merge is clean.
    pub conflicts: Vec<String>,
}

impl MergeTreeResult {
    pub fn clean(&self) -> bool {
        self.conflicts.is_empty()
    }
}
