//! What action steps run, kept on the host and sent to the agent as a tar:
//! - functions from OCI images: pulled by digest, the variant of this
//!   host's platform, in `<cache dir>/.functions/<digest>`. A function called
//!   by tag (from another function) is pinned here, and the pin reported to
//!   the server.
//! - GitHub-style actions from git repositories: the repository at a commit,
//!   downloaded from the server (which fetched it), in
//!   `<cache dir>/.actions/<sha>`. The server pins and records them.
//!
//! Both count toward `[cache] max_size_mb` with the jobs' caches
//! ([`crate::transfer`] evicts them, least recently used first).
//!
//! What comes in is untrusted: layers are checked against their digests,
//! downloads and what they unpack to are bounded, and unpacking stays in its
//! folder (links never followed out, no setuid bit, nothing writable but by
//! its owner).

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_oci::{Credentials, ImageRef};
use forgust_runner_protocol::job::{MAX_FUNCTIONS, RegistryCredentials, is_commit};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::config;
use crate::executor::Log;
use crate::transfer::{ChunkWriter, JobRef, Transfers};

/// Most bytes downloaded for one function or action.
pub(crate) const MAX_DOWNLOAD: u64 = 256 << 20;
/// Most bytes a function unpacks to.
const MAX_UNPACKED: u64 = 1 << 30;
/// Most files in one function.
const MAX_ENTRIES: u64 = 100_000;
/// Layers of one function.
const MAX_LAYERS: usize = 64;
/// Marks a function or action unpacked whole; its time is its last use,
/// its content the bytes it unpacked to (for the cache's size).
pub(crate) const DONE: &str = ".forgust-pulled";
/// Where functions are kept, under the cache dir.
pub(crate) const FUNCTIONS: &str = ".functions";
/// Where actions are kept, under the cache dir.
pub(crate) const ACTIONS: &str = ".actions";

pub struct Functions {
    dir: PathBuf,
    actions: PathBuf,
    http: reqwest::Client,
    /// To the server's own registry, at the URL the runner is connected to.
    server: reqwest::Client,
    base: String,
    /// Registries reached without TLS: the server's own, when it has none.
    plain_http: Vec<String>,
    /// A lock per digest (or commit) being pulled, so jobs wanting the same
    /// one pull it once; an entry goes when no job holds or waits for it.
    pulling: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Functions {
    pub fn new(cfg: &config::Config) -> Result<Self> {
        let dir = cfg.cache.dir().join(FUNCTIONS);
        let actions = cfg.cache.dir().join(ACTIONS);
        // what a crash left half-unpacked: listed now (not what jobs pull from
        // now on), removed on a thread of its own so start-up needn't wait.
        // What no job used for long goes with the caches (`max_age_days`).
        let mut old = Vec::new();
        for d in [&dir, &actions] {
            std::fs::create_dir_all(d).with_context(|| format!("creating {}", d.display()))?;
            old.extend(std::fs::read_dir(d).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| !is_whole(p)));
        }
        crate::remove_in_background(old);
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::limited(5))
            .user_agent(format!("forgust-runner/{}", crate::VERSION))
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(120))
            .build()?;
        let server = reqwest::Url::parse(cfg.url.trim_end_matches('/')).with_context(|| format!("the server's url `{}`", cfg.url))?;
        let plain_http = match (server.scheme(), server.host_str()) {
            ("http", Some(host)) => vec![match server.port() {
                Some(p) => format!("{host}:{p}"),
                None => host.to_owned(),
            }],
            _ => vec![],
        };
        let base = cfg.url.trim_end_matches('/').to_owned();
        let own = crate::tls::server_client(cfg)?.read_timeout(Duration::from_secs(120)).build()?;
        Ok(Self { dir, actions, http, server: own, base, plain_http, pulling: Mutex::default() })
    }

    /// The folder of the function `reference` names, at `digest` (or the
    /// digest its tag points at now): pulled unless this host has it. Also
    /// whether it was pulled now.
    pub async fn get(
        &self,
        reference: &str,
        digest: Option<&str>,
        credentials: &[RegistryCredentials],
        own_registry: Option<&str>,
        log: &Log,
    ) -> Result<(String, PathBuf, bool)> {
        let image = ImageRef::parse(reference)?;
        let mut client = self.client(&image, credentials_for(credentials, reference), own_registry);
        // a tag: its manifest now, which says the digest it points at
        let (digest, mut fetched) = match digest.or(image.digest.as_deref()) {
            Some(d) => (d.to_owned(), None),
            None => {
                let m = client.manifest(image.reference()).await.with_context(|| format!("resolving {reference}"))?;
                (m.digest.clone(), Some(m))
            }
        };
        if !forgust_oci::valid_digest(&digest) {
            bail!("`{digest}` is not a sha256 digest");
        }
        let dir = self.dir.join(digest.replace(':', "-"));
        if self.have(&dir) {
            return Ok((digest, dir, false));
        }
        let _pull = self.pulling(&digest).await;
        // another job pulled it while this one waited
        if self.have(&dir) {
            return Ok((digest, dir, false));
        }
        log.line(&format!("Pulling the function {reference} ({})", short(&digest)));
        let manifest = match fetched.take() {
            Some(m) => m,
            None => client.manifest(&digest).await?,
        };
        let layers = layers_of(&mut client, manifest, MAX_LAYERS, MAX_DOWNLOAD).await.with_context(|| reference.to_owned())?.1;
        let incoming = tempfile::Builder::new().prefix(".incoming-").tempdir_in(&self.dir)?;
        let root = incoming.path().join("fs");
        std::fs::create_dir(&root)?;
        let mut budget = Budget { bytes: MAX_UNPACKED, entries: MAX_ENTRIES };
        for l in &layers {
            let blob = incoming.path().join("layer");
            download(&mut client, &l.digest, l.size, &blob).await.with_context(|| format!("{reference}: layer {}", short(&l.digest)))?;
            let (root2, blob2) = (root.clone(), blob.clone());
            budget = tokio::task::spawn_blocking(move || {
                let mut b = budget;
                apply_layer(&blob2, &root2, &mut b, true).map(|()| b)
            })
            .await?
            .with_context(|| format!("{reference}: unpacking layer {}", short(&l.digest)))?;
            let _ = std::fs::remove_file(&blob);
        }
        mark(&root, MAX_UNPACKED - budget.bytes)?;
        std::fs::rename(&root, &dir).with_context(|| format!("keeping {}", dir.display()))?;
        Ok((digest, dir, true))
    }

    /// A client for `image`'s repository: the server's own registry at the URL
    /// the runner is connected to.
    pub(crate) fn client(
        &self,
        image: &ImageRef,
        credentials: Option<RegistryCredentials>,
        own_registry: Option<&str>,
    ) -> forgust_oci::Client {
        let creds = credentials.map(|c| Credentials { username: c.username, password: c.password });
        let plain = self.plain_http.iter().any(|h| h.eq_ignore_ascii_case(&image.registry));
        match own_registry {
            Some(own) if own.eq_ignore_ascii_case(&image.registry) => {
                forgust_oci::Client::new(self.server.clone(), &self.base, &image.repository, creds)
            }
            _ => forgust_oci::Client::for_image(self.http.clone(), image, plain, creds),
        }
    }

    /// The folder of the git action `reference` at commit `sha`: downloaded
    /// from the server unless this host has it. Also whether it was
    /// downloaded now.
    pub async fn get_action(&self, transfers: &Transfers, job: &JobRef, reference: &str, sha: &str, log: &Log) -> Result<(PathBuf, bool)> {
        if !is_commit(sha) {
            bail!("`{sha}` is not a commit");
        }
        let dir = self.actions.join(sha);
        if self.have(&dir) {
            return Ok((dir, false));
        }
        let _pull = self.pulling(&format!("git:{sha}")).await;
        if self.have(&dir) {
            return Ok((dir, false));
        }
        log.line(&format!("Fetching the action {reference} ({})", &sha[..12]));
        let tarball = transfers.download_action(job, sha).await?;
        let incoming = tempfile::Builder::new().prefix(".incoming-").tempdir_in(&self.actions)?;
        let root = incoming.path().join("fs");
        std::fs::create_dir(&root)?;
        let root2 = root.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let mut budget = Budget { bytes: MAX_UNPACKED, entries: MAX_ENTRIES };
            // a repository, not an image layer: `.wh.` files are just files
            apply_layer(&tarball, &root2, &mut budget, false)?;
            mark(&root2, MAX_UNPACKED - budget.bytes)?;
            Ok(())
        })
        .await?
        .with_context(|| format!("unpacking {reference}"))?;
        std::fs::rename(&root, &dir).with_context(|| format!("keeping {}", dir.display()))?;
        Ok((dir, true))
    }

    /// The repository of an action at `sha`, if this host keeps it (looking
    /// isn't a use: the job that fetched it used it).
    pub(crate) fn action_dir(&self, sha: &str) -> Option<PathBuf> {
        let dir = self.actions.join(sha);
        (is_commit(sha) && is_whole(&dir)).then_some(dir)
    }

    /// Whether this host has the function at `dir`; it then counts as used,
    /// for the eviction at start-up.
    fn have(&self, dir: &Path) -> bool {
        let have = is_whole(dir);
        if have {
            let _ = std::fs::File::options().write(true).open(dir.join(DONE)).and_then(|f| f.set_modified(SystemTime::now()));
        }
        have
    }

    /// The pull of `digest` (or `git:<sha>`, or an image's build,
    /// `build:<tag>`), once any other job's is over.
    pub(crate) async fn pulling(&self, digest: &str) -> Pulling<'_> {
        let lock = self.pulling.lock().unwrap_or_else(|e| e.into_inner()).entry(digest.to_owned()).or_default().clone();
        Pulling { locks: &self.pulling, digest: digest.to_owned(), _held: lock.lock_owned().await }
    }

    /// A function's or action's folder as a tar, in pieces, from a blocking
    /// thread. The pull marker stays here.
    pub fn send(dir: PathBuf, tx: mpsc::Sender<Bytes>) -> tokio::task::JoinHandle<io::Result<()>> {
        tokio::task::spawn_blocking(move || {
            let mut b = tar::Builder::new(ChunkWriter::new(tx));
            b.follow_symlinks(false);
            for e in std::fs::read_dir(&dir)? {
                let e = e?;
                if e.file_name() == DONE {
                    continue;
                }
                let name = e.file_name();
                if e.file_type()?.is_dir() {
                    b.append_dir_all(&name, e.path())?;
                } else {
                    b.append_path_with_name(e.path(), &name)?;
                }
            }
            io::Write::flush(&mut b.into_inner()?)
        })
    }
}

/// Of the job's `credentials`, those for `image`'s registry.
pub(crate) fn credentials_for(credentials: &[RegistryCredentials], image: &str) -> Option<RegistryCredentials> {
    let registry = forgust_oci::registry_of(image);
    credentials.iter().find(|c| forgust_oci::registry_key(&c.registry).eq_ignore_ascii_case(registry)).cloned()
}

/// A pull under way: its digest's lock, dropped from the map with the last
/// job that held or waited for it.
pub(crate) struct Pulling<'a> {
    locks: &'a Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
    digest: String,
    _held: tokio::sync::OwnedMutexGuard<()>,
}

impl Drop for Pulling<'_> {
    fn drop(&mut self) {
        let mut locks = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        // the map's and this guard's: no one waits
        if locks.get(&self.digest).is_some_and(|l| Arc::strong_count(l) <= 2) {
            locks.remove(&self.digest);
        }
    }
}

/// Mark `root` unpacked whole, to `bytes`. What was unpacked may have an entry of the marker's name
/// (a link to any file of the host): it goes first, and the marker is a new file, never one a link
/// leads to.
fn mark(root: &Path, bytes: u64) -> io::Result<()> {
    let done = root.join(DONE);
    match remove(&done) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    io::Write::write_all(&mut std::fs::File::create_new(done)?, bytes.to_string().as_bytes())
}

/// Whether `dir` was unpacked whole: it has its marker, a file (not a link of what was unpacked).
fn is_whole(dir: &Path) -> bool {
    std::fs::symlink_metadata(dir.join(DONE)).is_ok_and(|m| m.is_file())
}

/// The bytes a kept function or action takes, as its marker says (what it
/// unpacked to), and when it was last used. None: not whole. A marker that
/// doesn't say its size (written before markers held one) counts as unused
/// since ever, so it goes first.
pub(crate) fn kept(dir: &Path) -> Option<(SystemTime, u64)> {
    let done = dir.join(DONE);
    let used = std::fs::symlink_metadata(&done).ok().filter(|m| m.is_file())?.modified().ok()?;
    match std::fs::read_to_string(&done).ok().and_then(|s| s.trim().parse().ok()) {
        Some(size) => Some((used, size)),
        None => Some((SystemTime::UNIX_EPOCH, 0)),
    }
}

/// The functions and actions one job asked for: at most [`MAX_FUNCTIONS`]
/// distinct references (asking again for one is free).
#[derive(Default)]
pub struct JobPulls(HashSet<String>);

impl JobPulls {
    /// Whether the job may pull `reference`.
    pub fn admit(&mut self, reference: &str) -> bool {
        self.0.contains(reference) || (self.0.len() < MAX_FUNCTIONS && self.0.insert(reference.to_owned()))
    }
}

pub(crate) fn short(digest: &str) -> &str {
    &digest[..digest.len().min(19)]
}

/// An image's manifest for this host, and its layers, within bounds: their
/// sizes come from its registry.
pub(crate) async fn layers_of(
    client: &mut forgust_oci::Client,
    mut manifest: forgust_oci::Manifest,
    max_layers: usize,
    max_bytes: u64,
) -> Result<(forgust_oci::Manifest, Vec<forgust_oci::Layer>)> {
    if manifest.is_index() {
        let arch = forgust_oci::go_arch();
        let of_arch = forgust_oci::platform(&manifest, "linux", arch)?.with_context(|| format!("it has no linux/{arch} variant"))?;
        manifest = client.manifest(&of_arch).await?;
    }
    let layers = forgust_oci::layers(&manifest)?;
    // added without overflowing, each bounded
    let total = layers.iter().try_fold(0u64, |t, l| t.checked_add(l.size).filter(|t| *t <= max_bytes));
    if layers.len() > max_layers || total.is_none() {
        bail!("it is larger than it may be ({} MiB, {max_layers} layers)", max_bytes >> 20);
    }
    Ok((manifest, layers))
}

/// Download a blob to `to`, refused if it isn't `digest` of `size` bytes.
pub(crate) async fn download(client: &mut forgust_oci::Client, digest: &str, size: u64, to: &Path) -> Result<()> {
    let r = client.blob(digest).await?;
    let mut file = tokio::fs::File::create(to).await?;
    let mut hash = Sha256::new();
    let mut n = 0u64;
    let mut body = r.bytes_stream();
    while let Some(chunk) = body.next().await {
        let chunk = chunk?;
        n += chunk.len() as u64;
        if n > size {
            bail!("larger than its manifest says");
        }
        hash.update(&chunk);
        file.write_all(&chunk).await?;
    }
    file.flush().await?;
    if n != size || format!("sha256:{}", hex::encode(hash.finalize())) != digest {
        bail!("the download doesn't match its digest");
    }
    Ok(())
}

/// What unpacking may still write.
#[derive(Clone, Copy)]
struct Budget {
    bytes: u64,
    entries: u64,
}

/// A layer's tar: gzipped, zstd or plain.
pub(crate) fn inflated(blob: &Path) -> Result<Box<dyn Read + Send>> {
    let mut f = io::BufReader::new(std::fs::File::open(blob)?);
    let magic = f.fill_buf()?;
    let magic = &magic[..magic.len().min(4)];
    Ok(match magic {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::GzDecoder::new(f)),
        [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::stream::read::Decoder::new(f)?),
        _ => Box::new(f),
    })
}

/// Unpack a layer (a tar, gzipped, zstd or plain) over `root`; with
/// `whiteouts`, `.wh.` entries remove what earlier layers put (an image's).
fn apply_layer(blob: &Path, root: &Path, budget: &mut Budget, whiteouts: bool) -> Result<()> {
    let mut a = tar::Archive::new(inflated(blob)?);
    // no setuid, setgid or sticky bit, nothing writable but by its owner:
    // these files are on the host, and run in jobs
    a.set_preserve_permissions(false);
    a.set_mask(0o7022);
    a.set_unpack_xattrs(false);
    a.set_overwrite(true);
    for entry in a.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.into_owned();
        budget.entries = budget.entries.checked_sub(1).context("too many files")?;
        budget.bytes = budget.bytes.checked_sub(entry.size()).context("larger than a function may be unpacked")?;
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        if let Some(hidden) = name.strip_prefix(".wh.").filter(|_| whiteouts) {
            let parent = path.parent().unwrap_or(Path::new(""));
            if !inside(root, parent) {
                continue;
            }
            if hidden == ".wh..opq" {
                // an opaque directory: what lower layers put there goes
                if let Ok(entries) = std::fs::read_dir(root.join(parent)) {
                    for e in entries.flatten() {
                        let _ = remove(&e.path());
                    }
                }
            } else if !hidden.is_empty() && hidden != "." && hidden != ".." {
                let _ = remove(&root.join(parent).join(hidden));
            }
            continue;
        }
        // device files and the like have no place in a function
        if matches!(entry.header().entry_type(), tar::EntryType::Char | tar::EntryType::Block | tar::EntryType::Fifo) {
            continue;
        }
        entry.unpack_in(root)?;
    }
    Ok(())
}

/// Whether `rel` stays under `root` without going through a link.
pub(crate) fn inside(root: &Path, rel: &Path) -> bool {
    let mut at = root.to_path_buf();
    for c in rel.components() {
        match c {
            std::path::Component::Normal(p) => {
                at.push(p);
                if std::fs::symlink_metadata(&at).is_ok_and(|m| m.file_type().is_symlink()) {
                    return false;
                }
            }
            std::path::Component::CurDir => {}
            _ => return false,
        }
    }
    true
}

fn remove(p: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(p),
        Ok(_) => std::fs::remove_file(p),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (path, data) in entries {
            let mut h = tar::Header::new_old();
            // as written, `..` included: what a hostile image could hold
            h.as_old_mut().name[..path.len()].copy_from_slice(path.as_bytes());
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append(&h, *data).unwrap();
        }
        b.into_inner().unwrap()
    }

    fn gz(data: &[u8]) -> Vec<u8> {
        use std::io::Write as _;
        let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        e.write_all(data).unwrap();
        e.finish().unwrap()
    }

    #[test]
    fn layers_stack_with_whiteouts() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fs");
        std::fs::create_dir(&root).unwrap();
        let blob = dir.path().join("blob");
        let mut budget = Budget { bytes: MAX_UNPACKED, entries: MAX_ENTRIES };
        std::fs::write(&blob, gz(&layer(&[("func.yml", b"one"), ("old/a", b"a"), ("keep/b", b"b"), ("gone", b"x")]))).unwrap();
        apply_layer(&blob, &root, &mut budget, true).unwrap();
        std::fs::write(
            &blob,
            zstd::encode_all(&layer(&[("func.yml", b"two"), (".wh.gone", b""), ("old/.wh..wh..opq", b"")])[..], 1).unwrap(),
        )
        .unwrap();
        apply_layer(&blob, &root, &mut budget, true).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("func.yml")).unwrap(), "two");
        assert!(!root.join("gone").exists());
        assert!(root.join("old").is_dir() && !root.join("old/a").exists());
        assert!(root.join("keep/b").exists());
        // a whiteout can't reach outside
        std::fs::write(dir.path().join("outside"), b"").unwrap();
        std::fs::write(&blob, layer(&[("../.wh.outside", b"")])).unwrap();
        let _ = apply_layer(&blob, &root, &mut budget, true);
        assert!(dir.path().join("outside").exists());
    }

    /// A layer or a repository may hold an entry of the marker's name: a link there must not lead the
    /// runner's own write (as root, on a host) to a file elsewhere, nor count as a marker.
    #[test]
    fn a_marker_of_theirs_is_not_written_through() {
        let dir = tempfile::tempdir().unwrap();
        let victim = dir.path().join("victim");
        std::fs::write(&victim, "precious").unwrap();
        let (root, blob) = (dir.path().join("fs"), dir.path().join("blob"));
        std::fs::create_dir(&root).unwrap();
        for target in [victim.to_str().unwrap(), "../victim"] {
            let mut b = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(tar::EntryType::Symlink);
            h.set_size(0);
            b.append_link(&mut h, DONE, target).unwrap();
            std::fs::write(&blob, b.into_inner().unwrap()).unwrap();
            let mut budget = Budget { bytes: MAX_UNPACKED, entries: MAX_ENTRIES };
            apply_layer(&blob, &root, &mut budget, false).unwrap();
            assert!(root.join(DONE).is_symlink(), "unpacked as it is");
            assert!(!is_whole(&root) && kept(&root).is_none(), "a link is no marker");
            mark(&root, 42).unwrap();
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "precious");
            assert!(is_whole(&root));
            assert_eq!(kept(&root).unwrap().1, 42);
        }
        // a folder of that name
        std::fs::remove_file(root.join(DONE)).unwrap();
        std::fs::create_dir_all(root.join(DONE).join("x")).unwrap();
        mark(&root, 7).unwrap();
        assert_eq!(kept(&root).unwrap().1, 7);
    }

    #[test]
    fn no_setuid_bit_or_shared_write_reaches_the_cache() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("fs");
        std::fs::create_dir(&root).unwrap();
        let mut b = tar::Builder::new(Vec::new());
        for (path, mode) in [("tool", 0o4777), ("script.sh", 0o755), ("func.yml", 0o666)] {
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(mode);
            h.set_cksum();
            b.append_data(&mut h, path, &b"x"[..]).unwrap();
        }
        let blob = dir.path().join("blob");
        std::fs::write(&blob, b.into_inner().unwrap()).unwrap();
        let mut budget = Budget { bytes: MAX_UNPACKED, entries: MAX_ENTRIES };
        apply_layer(&blob, &root, &mut budget, true).unwrap();
        let mode = |p: &str| std::fs::metadata(root.join(p)).unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode("tool"), mode("script.sh"), mode("func.yml")), (0o755, 0o755, 0o644));
    }

    #[test]
    fn a_job_pulls_a_bounded_number_of_functions() {
        let max = MAX_FUNCTIONS;
        let mut pulls = JobPulls::default();
        assert!((0..max).all(|i| pulls.admit(&format!("r.example/f{i}:1"))));
        assert!(!pulls.admit("r.example/one-more:1"));
        assert!(pulls.admit("r.example/f0:1"), "asking again for one it has is free");
    }

    const SHA: &str = "1a2b3c4d5e6f7a8b9c0d1a2b3c4d5e6f7a8b9c0d";
    const SHA2: &str = "2222222222222222222222222222222222222222";

    /// A repository's tar.zst, as the server sends it.
    fn repository() -> Vec<u8> {
        let mut b = tar::Builder::new(Vec::new());
        for (path, mode, data) in [
            ("action.yml", 0o644, &b"runs: { using: composite, steps: [] }"[..]),
            ("bin/tool", 0o4775, b"#!/bin/sh"),
            ("docs/.wh.notes", 0o644, b"a file of the repository"),
        ] {
            let mut h = tar::Header::new_gnu();
            h.set_size(data.len() as u64);
            h.set_mode(mode);
            h.set_cksum();
            b.append_data(&mut h, path, data).unwrap();
        }
        zstd::encode_all(&b.into_inner().unwrap()[..], 1).unwrap()
    }

    /// The server's two action endpoints for job 7 (token `tok`), over plain
    /// HTTP/1.1: a pin of `actions/x@v1` to [`SHA`], `no/such@v1` refused;
    /// [`SHA`] and [`SHA2`] downloadable, each download counted (and slow,
    /// so jobs asking at once overlap).
    async fn fake_server(downloads: Arc<std::sync::atomic::AtomicUsize>) -> String {
        crate::test_http::serve(move |head, body| {
            let downloads = downloads.clone();
            async move {
                let line = head.lines().next().unwrap_or_default();
                let (status, body): (_, Vec<u8>) = if !head.contains("job-token: tok") {
                    ("401 Unauthorized", b"no token".to_vec())
                } else if line.starts_with("post /api/runner/v1/jobs/7/actions ") {
                    if String::from_utf8_lossy(&body).contains("no/such") {
                        ("404 Not Found", b"no tag or branch `v1` in github.com/no/such".to_vec())
                    } else {
                        ("200 OK", format!(r#"{{"sha":"{SHA}"}}"#).into_bytes())
                    }
                } else if [SHA, SHA2].iter().any(|sha| line.starts_with(&format!("get /api/runner/v1/jobs/7/actions/{sha} "))) {
                    downloads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(150)).await;
                    ("200 OK", repository())
                } else {
                    ("404 Not Found", b"no such action".to_vec())
                };
                (status, String::new(), body)
            }
        })
        .await
    }

    #[tokio::test]
    async fn an_action_is_downloaded_once_and_kept() {
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::Ordering;
        let downloads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = fake_server(downloads.clone()).await;
        let dir = tempfile::tempdir().unwrap();
        let cfg = config::Config {
            url: base,
            ca_file: None,
            runner_id: 1,
            key_file: "k".into(),
            name: "r".into(),
            docker: config::Docker::default(),
            shell: config::Shell::default(),
            cache: config::Cache { dir: Some(dir.path().join("cache")), ..config::Cache::default() },
            git: config::Git::default(),
            node_dir: None,
            microvm: Default::default(),
        };
        let transfers = Transfers::new(&cfg).unwrap();
        let functions = Functions::new(&cfg).unwrap();
        let job = JobRef { id: forgust_runner_protocol::job::JobId(7), project_id: 1, token: "tok".into() };
        let (tx, mut events) = mpsc::unbounded_channel();
        let log = Log::new(job.id, tx);

        // the server pins it, or says why not
        assert_eq!(transfers.resolve_action(&job, "actions/x@v1").await.unwrap(), SHA);
        let refused = transfers.resolve_action(&job, "no/such@v1").await.unwrap_err();
        assert_eq!(refused.to_string(), "no tag or branch `v1` in github.com/no/such");

        // downloaded once, then this host's
        let (got, downloaded) = functions.get_action(&transfers, &job, "actions/x@v1", SHA, &log).await.unwrap();
        assert!(downloaded);
        assert_eq!(got, dir.path().join("cache/.actions").join(SHA));
        assert!(std::fs::read_to_string(got.join("action.yml")).unwrap().contains("composite"));
        assert_eq!(std::fs::metadata(got.join("bin/tool")).unwrap().permissions().mode() & 0o7777, 0o755, "no setuid, no shared write");
        assert!(got.join("docs/.wh.notes").exists(), "a repository's file, not a whiteout");
        let again = functions.get_action(&transfers, &job, "actions/x@v1", SHA, &log).await.unwrap();
        assert_eq!((again, downloads.load(Ordering::SeqCst)), ((got.clone(), false), 1));
        let (used, size) = kept(&got).unwrap();
        assert!(size > 0 && used.elapsed().unwrap() < Duration::from_secs(60));

        // two jobs wanting a new commit at once: one download
        let (a, b) = tokio::join!(
            functions.get_action(&transfers, &job, "actions/y@v2", SHA2, &log),
            functions.get_action(&transfers, &job, "actions/y@v2", SHA2, &log),
        );
        let (a, b) = (a.unwrap(), b.unwrap());
        assert_eq!(a.0, b.0);
        assert!(a.1 != b.1, "one of the two downloaded it");
        assert_eq!(downloads.load(Ordering::SeqCst), 2);
        let mut said = String::new();
        while let Ok(e) = events.try_recv() {
            if let crate::executor::JobEvent::Log(_, bytes) = e {
                said.push_str(&String::from_utf8_lossy(&bytes));
            }
        }
        assert_eq!(said.matches("Fetching the action").count(), 2, "only when downloaded: {said}");
        assert!(said.contains("Fetching the action actions/x@v1 (1a2b3c4d5e6f)"), "{said}");

        // not a commit: refused before asking
        let bad = functions.get_action(&transfers, &job, "actions/x@v1", "main", &log).await.unwrap_err();
        assert!(bad.to_string().contains("not a commit"));
        assert_eq!(downloads.load(Ordering::SeqCst), 2);

        // sent without its marker
        let (tx, mut pieces) = mpsc::channel(64);
        let packing = Functions::send(got, tx);
        let mut tarball = Vec::new();
        while let Some(p) = pieces.recv().await {
            tarball.extend_from_slice(&p);
        }
        packing.await.unwrap().unwrap();
        let mut names: Vec<String> = tar::Archive::new(&tarball[..])
            .entries()
            .unwrap()
            .map(|e| e.unwrap().path().unwrap().to_string_lossy().into_owned())
            .filter(|n| !n.ends_with('/'))
            .collect();
        names.sort();
        assert_eq!(names, ["action.yml", "bin/tool", "docs/.wh.notes"]);
    }

    #[test]
    fn commits_are_hex() {
        assert!(is_commit(SHA));
        assert!(is_commit(&"a".repeat(64)));
        assert!(!is_commit(&SHA.to_uppercase()));
        assert!(!is_commit("../../etc"));
        assert!(!is_commit(&SHA[..39]));
    }

    #[test]
    fn layers_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let blob = dir.path().join("blob");
        std::fs::write(&blob, layer(&[("a", &[0u8; 100][..]), ("b", b"x")])).unwrap();
        let mut budget = Budget { bytes: 50, entries: 10 };
        assert!(apply_layer(&blob, dir.path(), &mut budget, true).unwrap_err().to_string().contains("larger"));
        let mut budget = Budget { bytes: 1000, entries: 1 };
        assert!(apply_layer(&blob, dir.path(), &mut budget, true).unwrap_err().to_string().contains("too many"));
    }
}
