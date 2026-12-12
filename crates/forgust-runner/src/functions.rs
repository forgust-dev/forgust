//! Functions from OCI images, for action steps: pulled by digest, the
//! variant of this host's platform, kept on the host (`<cache dir>/.functions/<digest>`)
//! and sent to the agent as a tar. A function called by tag (from another
//! function) is pinned here, and the pin reported to the server.
//!
//! An image is untrusted: its layers are checked against their digests, the
//! download and what it unpacks to are bounded, and unpacking stays in its
//! folder (whiteouts honoured, links never followed out).

use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use bytes::Bytes;
use forgust_oci::{Credentials, ImageRef};
use forgust_runner_protocol::job::{MAX_FUNCTIONS, RegistryCredentials};
use futures::StreamExt;
use sha2::{Digest, Sha256};
use tokio::io::AsyncWriteExt;
use tokio::sync::mpsc;

use crate::config;
use crate::executor::Log;
use crate::transfer::ChunkWriter;

/// Most bytes downloaded for one function.
const MAX_DOWNLOAD: u64 = 256 << 20;
/// Most bytes a function unpacks to.
const MAX_UNPACKED: u64 = 1 << 30;
/// Most files in one function.
const MAX_ENTRIES: u64 = 100_000;
/// Layers of one function.
const MAX_LAYERS: usize = 64;
/// A function no job used for this long goes at start-up.
const UNUSED: Duration = Duration::from_secs(30 * 86400);
/// Marks a function unpacked whole; its time is its last use.
const DONE: &str = ".forgust-pulled";

pub struct Functions {
    dir: PathBuf,
    http: reqwest::Client,
    /// Registries reached without TLS: the server's own, when it has none.
    plain_http: Vec<String>,
    /// A lock per digest being pulled, so jobs wanting the same one pull it
    /// once; an entry goes when no job holds or waits for it.
    pulling: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl Functions {
    pub fn new(cfg: &config::Config) -> Result<Self> {
        let dir = cfg.cache.dir().join(".functions");
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        // what a crash left half-unpacked, and what no job used for long:
        // listed now (not what jobs pull from now on), removed on a thread of
        // its own so start-up needn't wait
        let old: Vec<PathBuf> = std::fs::read_dir(&dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| stale(p)).collect();
        if !old.is_empty() {
            std::thread::spawn(move || {
                // a job may have used one since
                for p in old.iter().filter(|p| stale(p)) {
                    let _ = std::fs::remove_dir_all(p);
                }
            });
        }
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
        Ok(Self { dir, http, plain_http, pulling: Mutex::default() })
    }

    /// The folder of the function `reference` names, at `digest` (or the
    /// digest its tag points at now): pulled unless this host has it.
    pub async fn get(
        &self,
        reference: &str,
        digest: Option<&str>,
        credentials: &[RegistryCredentials],
        log: &Log,
    ) -> Result<(String, PathBuf)> {
        let image = ImageRef::parse(reference)?;
        let creds = credentials
            .iter()
            .find(|c| forgust_oci::registry_key(&c.registry).eq_ignore_ascii_case(&image.registry))
            .map(|c| Credentials { username: c.username.clone(), password: c.password.clone() });
        let plain = self.plain_http.iter().any(|h| h.eq_ignore_ascii_case(&image.registry));
        let mut client = forgust_oci::Client::for_image(self.http.clone(), &image, plain, creds);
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
            return Ok((digest, dir));
        }
        let _pull = self.pulling(&digest).await;
        // another job pulled it while this one waited
        if self.have(&dir) {
            return Ok((digest, dir));
        }
        log.line(&format!("Pulling the function {reference} ({})", short(&digest)));
        let mut manifest = match fetched.take() {
            Some(m) => m,
            None => client.manifest(&digest).await?,
        };
        if manifest.is_index() {
            let arch = forgust_oci::go_arch();
            let Some(d) = forgust_oci::platform(&manifest, "linux", arch)? else {
                bail!("{reference} has no linux/{arch} variant");
            };
            manifest = client.manifest(&d).await?;
        }
        let layers = forgust_oci::layers(&manifest)?;
        if layers.len() > MAX_LAYERS {
            bail!("{reference} has {} layers, more than {MAX_LAYERS}", layers.len());
        }
        // sizes come from the registry: added without overflowing, each bounded
        let total = layers.iter().try_fold(0u64, |t, l| t.checked_add(l.size).filter(|t| *t <= MAX_DOWNLOAD));
        if total.is_none() {
            bail!("{reference} is larger than a function may be ({} MiB)", MAX_DOWNLOAD >> 20);
        }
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
                apply_layer(&blob2, &root2, &mut b).map(|()| b)
            })
            .await?
            .with_context(|| format!("{reference}: unpacking layer {}", short(&l.digest)))?;
            let _ = std::fs::remove_file(&blob);
        }
        std::fs::write(root.join(DONE), b"")?;
        std::fs::rename(&root, &dir).with_context(|| format!("keeping {}", dir.display()))?;
        Ok((digest, dir))
    }

    /// Whether this host has the function at `dir`; it then counts as used,
    /// for the eviction at start-up.
    fn have(&self, dir: &Path) -> bool {
        let done = dir.join(DONE);
        let have = done.exists();
        if have {
            let _ = std::fs::File::options().write(true).open(&done).and_then(|f| f.set_modified(SystemTime::now()));
        }
        have
    }

    /// The pull of `digest`, once any other job's is over.
    async fn pulling(&self, digest: &str) -> Pulling<'_> {
        let lock = self.pulling.lock().unwrap_or_else(|e| e.into_inner()).entry(digest.to_owned()).or_default().clone();
        Pulling { locks: &self.pulling, digest: digest.to_owned(), _held: lock.lock_owned().await }
    }

    /// A function's folder as a tar, in pieces, from a blocking thread. The
    /// pull marker stays here.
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

/// A pull under way: its digest's lock, dropped from the map with the last
/// job that held or waited for it.
struct Pulling<'a> {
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

/// A function half-unpacked, or that no job used for long.
fn stale(p: &Path) -> bool {
    let used = std::fs::metadata(p.join(DONE)).and_then(|m| m.modified()).ok();
    used.is_none_or(|t| SystemTime::now().duration_since(t).unwrap_or_default() > UNUSED)
}

/// The functions one job asked for: at most [`MAX_FUNCTIONS`] distinct
/// references (asking again for one is free).
#[derive(Default)]
pub struct JobPulls(HashSet<String>);

impl JobPulls {
    /// Whether the job may pull `reference`.
    pub fn admit(&mut self, reference: &str) -> bool {
        self.0.contains(reference) || (self.0.len() < MAX_FUNCTIONS && self.0.insert(reference.to_owned()))
    }
}

fn short(digest: &str) -> &str {
    &digest[..digest.len().min(19)]
}

/// Download a blob to `to`, refused if it isn't `digest` of `size` bytes.
async fn download(client: &mut forgust_oci::Client, digest: &str, size: u64, to: &Path) -> Result<()> {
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

/// Unpack a layer (a tar, gzipped, zstd or plain) over `root`.
fn apply_layer(blob: &Path, root: &Path, budget: &mut Budget) -> Result<()> {
    let mut f = io::BufReader::new(std::fs::File::open(blob)?);
    let magic = f.fill_buf()?;
    let magic = &magic[..magic.len().min(4)];
    let input: Box<dyn Read> = match magic {
        [0x1f, 0x8b, ..] => Box::new(flate2::read::GzDecoder::new(f)),
        [0x28, 0xb5, 0x2f, 0xfd] => Box::new(zstd::stream::read::Decoder::new(f)?),
        _ => Box::new(f),
    };
    let mut a = tar::Archive::new(input);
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
        if let Some(hidden) = name.strip_prefix(".wh.") {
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
fn inside(root: &Path, rel: &Path) -> bool {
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
        apply_layer(&blob, &root, &mut budget).unwrap();
        std::fs::write(
            &blob,
            zstd::encode_all(&layer(&[("func.yml", b"two"), (".wh.gone", b""), ("old/.wh..wh..opq", b"")])[..], 1).unwrap(),
        )
        .unwrap();
        apply_layer(&blob, &root, &mut budget).unwrap();
        assert_eq!(std::fs::read_to_string(root.join("func.yml")).unwrap(), "two");
        assert!(!root.join("gone").exists());
        assert!(root.join("old").is_dir() && !root.join("old/a").exists());
        assert!(root.join("keep/b").exists());
        // a whiteout can't reach outside
        std::fs::write(dir.path().join("outside"), b"").unwrap();
        std::fs::write(&blob, layer(&[("../.wh.outside", b"")])).unwrap();
        let _ = apply_layer(&blob, &root, &mut budget);
        assert!(dir.path().join("outside").exists());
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
        apply_layer(&blob, &root, &mut budget).unwrap();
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

    #[test]
    fn layers_are_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let blob = dir.path().join("blob");
        std::fs::write(&blob, layer(&[("a", &[0u8; 100][..]), ("b", b"x")])).unwrap();
        let mut budget = Budget { bytes: 50, entries: 10 };
        assert!(apply_layer(&blob, dir.path(), &mut budget).unwrap_err().to_string().contains("larger"));
        let mut budget = Budget { bytes: 1000, entries: 1 };
        assert!(apply_layer(&blob, dir.path(), &mut budget).unwrap_err().to_string().contains("too many"));
    }
}
