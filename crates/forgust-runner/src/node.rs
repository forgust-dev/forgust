//! The Node that runs JavaScript actions (ADR-0029 amendment 9): one Node 24
//! for every `runs.using: nodeNN`, in the runner's image (or `node_dir`),
//! its glibc and its musl build side by side:
//!
//! ```text
//! VERSION              24.24.0
//! glibc/bin/node
//! musl/bin/node        RUNPATH $ORIGIN/../lib
//! musl/lib/            libstdc++.so.6, libgcc_s.so.1
//! ```
//!
//! An executor puts it at [`agent::NODE_PATH`] in the job, read-only; the
//! step agent picks the build the image's C library runs. A copy is known by
//! the folder's digest, which its [`MARKER`] holds, written last.
//!
//! [`agent::NODE_PATH`]: forgust_runner_protocol::agent::NODE_PATH

use std::io::Write;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use bytes::Bytes;

use crate::transfer::ChunkWriter;

/// The folder's version file.
pub const VERSION_FILE: &str = "VERSION";

/// In a copy of the folder, written last: the digest of what it holds, so a
/// copy with it is a whole one, of this folder.
pub const MARKER: &str = ".forgust-node";

/// The builds it may hold.
const BUILDS: [&str; 2] = ["glibc", "musl"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRuntime {
    /// `24.24.0`.
    pub version: String,
    pub dir: PathBuf,
    /// SHA-256 of its files (paths and contents), hex: names its copies.
    pub digest: String,
}

/// Where the runner's Node is when the config names none: next to its
/// binary, as the image puts it (`/usr/local/bin/forgust-runner` and
/// `/usr/local/lib/forgust-runner/node`).
fn default_dir() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.parent()?.join("lib/forgust-runner/node"))
}

impl NodeRuntime {
    /// The runner's Node: in `dir`, or the default folder. None when there's
    /// none there (JavaScript actions then fail, saying so); an error when
    /// what's there isn't one.
    pub fn find(dir: Option<&Path>) -> Result<Option<Self>> {
        let Some(dir) = dir.map(Path::to_path_buf).or_else(default_dir) else { return Ok(None) };
        let version_file = dir.join(VERSION_FILE);
        if dir.as_os_str().is_empty() || !version_file.exists() {
            return Ok(None);
        }
        let version = std::fs::read_to_string(&version_file).with_context(|| format!("reading {}", version_file.display()))?;
        let version = version.trim().to_owned();
        anyhow::ensure!(
            !version.is_empty() && version.len() <= 32 && version.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'),
            "{}: `{version}` isn't a version",
            version_file.display()
        );
        anyhow::ensure!(
            BUILDS.iter().any(|b| dir.join(b).join("bin/node").is_file()),
            "{}: neither glibc/bin/node nor musl/bin/node is there",
            dir.display()
        );
        let digest = digest_of(&dir).with_context(|| format!("reading {}", dir.display()))?;
        Ok(Some(Self { version, dir, digest }))
    }

    /// The folder as a tar, in chunks to `tx`, made while it's sent: its
    /// builds and [`VERSION_FILE`], then [`MARKER`]. Done when it was all sent.
    pub fn archive(&self, tx: tokio::sync::mpsc::Sender<Bytes>) -> tokio::task::JoinHandle<std::io::Result<()>> {
        let (dir, digest) = (self.dir.clone(), self.digest.clone());
        tokio::task::spawn_blocking(move || {
            let mut b = tar::Builder::new(ChunkWriter::new(tx));
            b.follow_symlinks(true);
            for build in BUILDS {
                if dir.join(build).is_dir() {
                    b.append_dir_all(build, dir.join(build))?;
                }
            }
            b.append_path_with_name(dir.join(VERSION_FILE), VERSION_FILE)?;
            let mut marker = tar::Header::new_gnu();
            marker.set_size(digest.len() as u64);
            marker.set_mode(0o644);
            marker.set_cksum();
            b.append_data(&mut marker, MARKER, digest.as_bytes())?;
            b.into_inner()?.flush()
        })
    }
}

/// SHA-256 of the folder's builds and version: each file's path, then its
/// content, in path order.
fn digest_of(dir: &Path) -> std::io::Result<String> {
    use sha2::Digest;
    fn files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
        for e in std::fs::read_dir(dir.join(rel))? {
            let rel = rel.join(e?.file_name());
            if dir.join(&rel).is_dir() {
                files(dir, &rel, out)?;
            } else {
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut all = vec![PathBuf::from(VERSION_FILE)];
    for build in BUILDS {
        if dir.join(build).is_dir() {
            files(dir, Path::new(build), &mut all)?;
        }
    }
    all.sort();
    let mut h = sha2::Sha256::new();
    for rel in all {
        h.update(rel.to_string_lossy().as_bytes());
        h.update([0]);
        std::io::copy(&mut std::fs::File::open(dir.join(&rel))?, &mut HashWriter(&mut h))?;
    }
    Ok(hex::encode(h.finalize()))
}

/// Feeds what's written to a hash.
pub(crate) struct HashWriter<'a>(pub(crate) &'a mut sha2::Sha256);

impl Write for HashWriter<'_> {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        sha2::Digest::update(self.0, b);
        Ok(b.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runtime(dir: &Path) {
        std::fs::create_dir_all(dir.join("glibc/bin")).unwrap();
        std::fs::create_dir_all(dir.join("musl/lib")).unwrap();
        std::fs::write(dir.join("glibc/bin/node"), "elf").unwrap();
        std::fs::write(dir.join("musl/lib/libstdc++.so.6"), "lib").unwrap();
        std::fs::write(dir.join(VERSION_FILE), "24.24.0\n").unwrap();
    }

    #[test]
    fn a_runtime_is_found_or_said_to_be_wrong() {
        let t = tempfile::tempdir().unwrap();
        assert_eq!(NodeRuntime::find(Some(t.path())).unwrap(), None, "nothing there");
        runtime(t.path());
        let n = NodeRuntime::find(Some(t.path())).unwrap().unwrap();
        assert_eq!(n.version, "24.24.0");
        std::fs::write(t.path().join(VERSION_FILE), "../x").unwrap();
        assert!(NodeRuntime::find(Some(t.path())).unwrap_err().to_string().contains("isn't a version"));
        std::fs::write(t.path().join(VERSION_FILE), "24").unwrap();
        std::fs::remove_file(t.path().join("glibc/bin/node")).unwrap();
        assert!(NodeRuntime::find(Some(t.path())).unwrap_err().to_string().contains("neither"));
    }

    #[tokio::test]
    async fn its_archive_ends_with_its_marker() {
        let t = tempfile::tempdir().unwrap();
        runtime(t.path());
        let n = NodeRuntime::find(Some(t.path())).unwrap().unwrap();
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        let packing = n.archive(tx);
        let mut bytes = vec![];
        while let Some(chunk) = rx.recv().await {
            bytes.extend_from_slice(&chunk);
        }
        packing.await.unwrap().unwrap();
        let mut a = tar::Archive::new(bytes.as_slice());
        let names: Vec<String> = a.entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
        assert_eq!(names.last().map(String::as_str), Some(MARKER), "{names:?}");
        assert!(names.iter().any(|n| n == "glibc/bin/node") && names.iter().any(|n| n == "musl/lib/libstdc++.so.6"), "{names:?}");
    }

    #[test]
    fn its_digest_follows_its_files() {
        let t = tempfile::tempdir().unwrap();
        runtime(t.path());
        let a = NodeRuntime::find(Some(t.path())).unwrap().unwrap().digest;
        assert_eq!(a, NodeRuntime::find(Some(t.path())).unwrap().unwrap().digest);
        std::fs::write(t.path().join("musl/lib/libstdc++.so.6"), "other lib").unwrap();
        assert_ne!(a, NodeRuntime::find(Some(t.path())).unwrap().unwrap().digest, "same version, other files");
    }
}
