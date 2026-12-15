//! Artifacts and caches over HTTP, beside the runner's WebSocket (which stays
//! for control and logs: a large upload there would hold the logs behind it).
//!
//! Under `/api/runner/v1/jobs/{job}`, authenticated by the job token in the
//! [`JOB_TOKEN_HEADER`] header:
//! - `POST /uploads` with an [`UploadRequest`]: the server checks sizes and
//!   quotas and answers an [`UploadTicket`]; or, for a cache, 204 when it
//!   already holds exactly this, or 204 with [`CACHE_LOCAL_HEADER`] when no
//!   other runner could take the project's jobs: the runner keeps it alone.
//! - `PUT` the bytes to the ticket's URL: presigned (straight to the blob
//!   store; no token) or the server's `/uploads/{id}` (with the token).
//! - `POST /uploads/{id}/done`: the server checks the stored size and keeps it.
//! - `GET /artifacts/{job}`: the archive of a job this one needs.
//! - `GET /caches/{key}`: a shared cache. With `?fallback=<prefix>`
//!   (repeated, in order, at most [`MAX_FALLBACK_KEYS`]): when `key` has
//!   none, the newest cache of the same scope whose key starts with the
//!   first prefix that has one. The answer names the key it sent in
//!   [`CACHE_KEY_HEADER`].
//! - `POST /actions` with a [`ResolveAction`]: an action a composite action
//!   uses (`owner/repo@ref` or a full URL), pinned now by the server, which
//!   records the pin for the job page: a [`ResolvedAction`], or an error
//!   whose text says why (not allowed, no such ref, too many actions).
//! - `GET /actions/{sha}`: the repository of one of the job's actions at
//!   that commit (one the job's steps or an earlier `POST /actions` pinned),
//!   as a tar.zst of its files. The server fetches it once and keeps it.
//!
//! A GET answers 200 with the bytes, 307 to a presigned URL (which the
//! runner fetches without the token), or 204 when there is nothing: no
//! such cache, or the job kept no artifacts. Any error, a 404 included, is
//! one.
//!
//! A cache may come after its job's result: the runner asks for it during the
//! save step, then sends it while the job's environment is removed. For a
//! cache, the upload's three calls take the token of a job that ended in the
//! last 10 minutes; anything else needs a job that still runs.

use serde::{Deserialize, Serialize};

pub const JOB_TOKEN_HEADER: &str = "JOB-TOKEN";

/// `POST /actions`: pin an action a composite action uses.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolveAction {
    /// As written in the `action.yml`, e.g. `actions/setup-node@v4`.
    pub reference: String,
}

/// The commit `POST /actions` pinned the reference to: `GET /actions/{sha}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedAction {
    pub sha: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadRequest {
    Artifact {
        /// `archive`, or a report's type.
        file_type: String,
        /// `zip` for the archive, `gzip` for reports.
        file_format: String,
        filename: String,
        size: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expire_in: Option<String>,
    },
    Cache {
        key: String,
        size: u64,
        /// Hex; an identical shared cache isn't sent again.
        sha256: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadTicket {
    pub id: i64,
    /// Where to `PUT` the bytes.
    pub url: String,
    /// Presigned: send no token there.
    pub presigned: bool,
}

const PROTECTED: &str = "-protected";
const NON_PROTECTED: &str = "-non_protected";
const BUILTIN: &str = "-forgust_";

/// A cache key the server may give a job: the key, then whether the
/// pipeline's ref is protected, so the two never share a cache.
pub fn scoped_cache_key(key: &str, protected: bool) -> String {
    format!("{key}{}", if protected { PROTECTED } else { NON_PROTECTED })
}

/// A cache key of one of Forgust's own pipelines (built-in Renovate,
/// scanners): scoped to its source, so no project job can name it (theirs
/// always end in `-protected` or `-non_protected`) and plant files that run
/// with the instance's credentials.
pub fn builtin_cache_key(key: &str, source: &str) -> String {
    format!("{key}{BUILTIN}{source}")
}

/// The built-in pipeline's source a scoped key belongs to; None for a
/// project's key (or one that isn't scoped).
pub fn builtin_cache_source(scoped: &str) -> Option<&str> {
    cache_key_scope(scoped)?.strip_prefix(BUILTIN)
}

/// The answer's header naming the (scoped) key of the cache it sends.
pub const CACHE_KEY_HEADER: &str = "X-Cache-Key";
/// On a 204 to a cache upload: keep it on your host, no other runner could
/// use it (any value).
pub const CACHE_LOCAL_HEADER: &str = "X-Cache-Local";
/// Most fallback prefixes a restore tries.
pub const MAX_FALLBACK_KEYS: usize = 10;
/// Longest fallback prefix.
pub const MAX_FALLBACK_KEY_LEN: usize = 512;

/// The scope's ending of a scoped key (`-protected`, `-non_protected`, or a
/// built-in pipeline's `-forgust_<source>`).
pub fn cache_key_scope(scoped: &str) -> Option<&str> {
    if let Some(p) = cache_key_protected(scoped) {
        return Some(if p { PROTECTED } else { NON_PROTECTED });
    }
    let at = scoped.rfind(BUILTIN)?;
    let source = &scoped[at + BUILTIN.len()..];
    (!source.is_empty() && source.bytes().all(|b| b.is_ascii_lowercase() || b == b'_')).then(|| &scoped[at..])
}

/// A scoped key without its scope; unchanged when it isn't scoped.
pub fn unscoped_cache_key(scoped: &str) -> &str {
    match cache_key_scope(scoped) {
        Some(end) => &scoped[..scoped.len() - end.len()],
        None => scoped,
    }
}

/// Whether the scoped key `key` is `prefix` (unscoped) and more, in `scope`.
pub fn cache_key_falls_back(key: &str, prefix: &str, scope: &str) -> bool {
    cache_key_scope(key) == Some(scope) && unscoped_cache_key(key).starts_with(prefix)
}

/// Whether a scoped key is a protected ref's; None when it isn't scoped.
pub fn cache_key_protected(scoped: &str) -> Option<bool> {
    if scoped.ends_with(NON_PROTECTED) {
        Some(false)
    } else if scoped.ends_with(PROTECTED) {
        Some(true)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn fallbacks_keep_to_their_scope() {
        use super::*;
        let p = scoped_cache_key("linux-cargo-abc", true);
        assert_eq!(unscoped_cache_key(&p), "linux-cargo-abc");
        assert_eq!(cache_key_scope(&p), Some("-protected"));
        assert!(cache_key_falls_back(&p, "linux-cargo-", "-protected"));
        assert!(!cache_key_falls_back(&p, "linux-cargo-", "-non_protected"));
        assert!(!cache_key_falls_back(&p, "linux-cargo-abc-prot", "-protected"), "a prefix never reaches into the scope");
        let n = scoped_cache_key("linux-cargo-abc", false);
        assert_eq!(cache_key_scope(&n), Some("-non_protected"));
        assert!(cache_key_falls_back(&n, "linux-", "-non_protected"));
        assert_eq!(unscoped_cache_key("plain"), "plain");
    }

    #[test]
    fn builtin_keys_have_a_scope_of_their_own() {
        use super::*;
        let k = builtin_cache_key("renovate", "renovate");
        assert_eq!(k, "renovate-forgust_renovate");
        assert_eq!(cache_key_scope(&k), Some("-forgust_renovate"));
        assert_eq!(unscoped_cache_key(&k), "renovate");
        assert_eq!(cache_key_protected(&k), None, "neither a protected nor an unprotected ref's");
        assert_eq!(builtin_cache_source(&k), Some("renovate"));
        assert_eq!(builtin_cache_source(&scoped_cache_key("renovate", true)), None);
        assert!(cache_key_falls_back(&k, "reno", "-forgust_renovate"));
        assert!(!cache_key_falls_back(&k, "reno", "-forgust_security"));
        // a project's key naming one still ends in its own scope
        let planted = scoped_cache_key("renovate-forgust_renovate", false);
        assert_eq!(cache_key_scope(&planted), Some("-non_protected"));
        assert_eq!(cache_key_scope("x-forgust_"), None);
        assert_eq!(cache_key_scope("x-forgust_Renovate"), None);
    }

    use super::*;

    #[test]
    fn wire_shape() {
        let r = UploadRequest::Cache { key: "k".into(), size: 3, sha256: "ab".into() };
        assert_eq!(serde_json::to_value(&r).unwrap(), serde_json::json!({"kind": "cache", "key": "k", "size": 3, "sha256": "ab"}));
        assert_eq!(scoped_cache_key("cargo", false), "cargo-non_protected");
        for p in [true, false] {
            assert_eq!(cache_key_protected(&scoped_cache_key("cargo", p)), Some(p));
        }
        assert_eq!(cache_key_protected("cargo"), None);
    }
}
