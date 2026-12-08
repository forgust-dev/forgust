//! Artifacts and caches over HTTP, beside the runner's WebSocket (which stays
//! for control and logs: a large upload there would hold the logs behind it).
//!
//! Under `/api/runner/v1/jobs/{job}`, authenticated by the job token in the
//! [`JOB_TOKEN_HEADER`] header:
//! - `POST /uploads` with an [`UploadRequest`]: the server checks sizes and
//!   quotas and answers an [`UploadTicket`]; or 204 when the shared cache
//!   already holds exactly this.
//! - `PUT` the bytes to the ticket's URL: presigned (straight to the blob
//!   store; no token) or the server's `/uploads/{id}` (with the token).
//! - `POST /uploads/{id}/done`: the server checks the stored size and keeps it.
//! - `GET /artifacts/{job}`: the archive of a job this one needs.
//! - `GET /caches/{key}`: a shared cache.
//!
//! A GET answers 200 with the bytes, 307 to a presigned URL (which the
//! runner fetches without the token), or 204 when there is nothing: no
//! such cache, or the job kept no artifacts. Any error, a 404 included, is
//! one.

use serde::{Deserialize, Serialize};

pub const JOB_TOKEN_HEADER: &str = "JOB-TOKEN";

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

/// A cache key the server may give a job: the key, then whether the
/// pipeline's ref is protected, so the two never share a cache.
pub fn scoped_cache_key(key: &str, protected: bool) -> String {
    format!("{key}{}", if protected { PROTECTED } else { NON_PROTECTED })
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
