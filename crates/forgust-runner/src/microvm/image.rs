//! The jobs' images as disks: pulled from their registry, unpacked by a VM
//! into an ext4 file, once per digest, and read-only from then on.
//!
//! The VM unpacks them as root of its own: files keep their owners without
//! the runner being root, and nothing of an image is written on this host's
//! file systems but as that one file.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use anyhow::{Context, Result, bail};
use forgust_oci::ImageRef;
use forgust_runner_protocol::job::{Image, PullPolicy};
use forgust_runner_protocol::vm::{self, ToGuest};
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use super::vmm::{Disk, Parts, Spec, Vm};
use crate::agent_session::is_root;
use crate::executor::Log;
use crate::functions::{Functions, download, inflated, layers_of, short};
use crate::transfer::copy_chunks;

/// The size an image's disk says it has: the file holds only what's written.
pub(super) const IMAGE_DISK: u64 = 64 << 30;
/// Most bytes an image's configuration takes.
const MAX_CONFIG: u64 = 4 << 20;
const MAX_LAYERS: usize = 256;
const DISK: &str = "disk.ext4";
const META: &str = "image.json";

/// An image on this host.
pub(super) struct ImageDisk {
    pub(super) disk: PathBuf,
    pub(super) meta: Meta,
    /// The image's, as its registry has it (empty for one built here).
    pub(super) digest: String,
}

/// A disk being made, the VM that makes it in the same folder; gone if it isn't kept.
pub(super) struct Incoming(tempfile::TempDir);

impl Incoming {
    pub(super) fn path(&self) -> &Path {
        self.0.path()
    }

    pub(super) fn disk(&self) -> PathBuf {
        self.path().join(DISK)
    }
}

struct Builder<'a> {
    vm: Vm,
    _one: tokio::sync::SemaphorePermit<'a>,
}

/// What of an image's configuration its jobs need.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(super) struct Meta {
    pub(super) env: Vec<(String, String)>,
    pub(super) user: Option<String>,
    pub(super) entrypoint: Vec<String>,
    pub(super) cmd: Vec<String>,
    pub(super) directory: Option<String>,
    pub(super) volumes: Vec<String>,
}

impl Meta {
    pub(super) fn of(config: &[u8]) -> Result<Self> {
        let doc: serde_json::Value = serde_json::from_slice(config).context("the image's configuration is not JSON")?;
        let c = &doc["config"];
        let env = c["Env"].as_array().into_iter().flatten().filter_map(|e| e.as_str()?.split_once('='));
        let words = |k: &str| c[k].as_array().into_iter().flatten().filter_map(|w| Some(w.as_str()?.to_owned())).collect();
        Ok(Self {
            env: env.map(|(k, v)| (k.to_owned(), v.to_owned())).collect(),
            user: c["User"].as_str().filter(|u| !is_root(u)).map(str::to_owned),
            entrypoint: words("Entrypoint"),
            cmd: words("Cmd"),
            directory: c["WorkingDir"].as_str().filter(|d| !d.is_empty()).map(str::to_owned),
            volumes: c["Volumes"].as_object().into_iter().flat_map(|v| v.keys().cloned()).collect(),
        })
    }

    /// What a service of the image runs, as an engine puts it together: its
    /// own entrypoint leaves the image's command out, an empty one doesn't.
    pub(super) fn argv(&self, entrypoint: Option<&[String]>, command: Option<&[String]>) -> Vec<String> {
        let replaced = entrypoint.is_some_and(|e| !e.is_empty());
        let command = command.filter(|c| !c.is_empty()).unwrap_or(if replaced { &[] } else { &self.cmd });
        [entrypoint.unwrap_or(&self.entrypoint), command].concat()
    }
}

pub(super) struct Images {
    dir: PathBuf,
    max_age: Duration,
    /// Held while a disk is found, or goes.
    finding: Mutex<()>,
    /// The VMs that make disks at once: each has its memory beside the jobs'.
    builders: tokio::sync::Semaphore,
}

impl Images {
    /// The images in `dir`; those unused for `max_age` go, and what a crash left.
    pub(super) fn new(dir: PathBuf, max_age: Duration) -> Result<Self> {
        std::fs::create_dir_all(&dir).with_context(|| format!("creating {}", dir.display()))?;
        let images = Self { dir, max_age, finding: Mutex::default(), builders: tokio::sync::Semaphore::new(2) };
        images.sweep(true)?;
        Ok(images)
    }

    /// The disks unused for `max_age` go; as the runner is `starting`, what a
    /// crash left too. A VM that has one open keeps it until its end.
    fn sweep(&self, starting: bool) -> Result<()> {
        // a job has found its disks well before its VM opens them
        let max_age = if starting { self.max_age } else { self.max_age.max(Duration::from_secs(86400)) };
        let old = |p: &Path| {
            let used = std::fs::metadata(p.join(META)).and_then(|m| m.modified()).ok();
            used.is_none_or(|t| SystemTime::now().duration_since(t).is_ok_and(|age| age > max_age))
        };
        let _finding = self.finding.lock().unwrap_or_else(|e| e.into_inner());
        let mut gone = vec![];
        for e in std::fs::read_dir(&self.dir)?.flatten() {
            let (path, name) = (e.path(), e.file_name().to_string_lossy().into_owned());
            // one being made, or being removed
            if name.starts_with('.') {
                if starting {
                    gone.push(path);
                }
            } else if old(&path) {
                // never found half removed
                let aside = self.dir.join(format!(".old-{name}"));
                if std::fs::rename(&path, &aside).is_ok() {
                    gone.push(aside);
                }
            }
        }
        crate::remove_in_background(gone);
        Ok(())
    }

    /// The disk kept in `dir`, which counts as used now.
    fn have(&self, dir: &Path, digest: &str) -> Option<ImageDisk> {
        let _finding = self.finding.lock().unwrap_or_else(|e| e.into_inner());
        let (disk, meta) = (dir.join(DISK), dir.join(META));
        let image = serde_json::from_slice(&std::fs::read(&meta).ok()?).ok()?;
        if !disk.is_file() {
            return None;
        }
        let _ = std::fs::File::options().write(true).open(meta).and_then(|f| f.set_modified(SystemTime::now()));
        Some(ImageDisk { disk, meta: image, digest: digest.to_owned() })
    }

    /// `image`'s disk, made unless this host has it; `own_registry`, the
    /// server's, for a job's image.
    pub(super) async fn get(
        &self,
        image: &Image,
        own_registry: Option<&str>,
        (functions, parts): (&Functions, &Parts),
        log: &Log,
    ) -> Result<ImageDisk> {
        // the others are the same here: a tag's digest is asked for each time
        let never = image.pull_policy == Some(PullPolicy::Never);
        let arch = forgust_oci::go_arch();
        if let Some(p) = image.platform.as_deref().filter(|p| *p != format!("linux/{arch}")) {
            bail!("this runner's VMs run linux/{arch} images, not {p}");
        }
        let name = ImageRef::parse(&image.name)?;
        if name.digest.is_none() && never {
            bail!("the pull policy `never` needs an image named by its digest here");
        }
        let mut client = functions.client(&name, image.credentials.clone(), own_registry);
        let digest = match &name.digest {
            Some(d) => d.clone(),
            None => client.resolve(name.reference()).await?,
        };
        let dir = self.dir.join(digest.replace(':', "-"));
        if let Some(have) = self.have(&dir, &digest) {
            log.line(&format!("Using image {}", image.name));
            return Ok(have);
        }
        if never {
            bail!("it isn't on this runner, and its pull policy is `never`");
        }
        let _pull = functions.pulling(&format!("vm:{digest}")).await;
        // another job made it while this one waited
        if let Some(have) = self.have(&dir, &digest) {
            return Ok(have);
        }
        log.line(&format!("Pulling image {} ({})", image.name, short(&digest)));
        let manifest = client.manifest(&digest).await?;
        let (manifest, layers) = layers_of(&mut client, manifest, MAX_LAYERS, IMAGE_DISK).await?;
        let incoming = self.incoming()?;
        let at = |name: &str| incoming.path().join(name);

        let doc = manifest.json()?;
        let config = &doc["config"];
        let size = config["size"].as_u64().filter(|s| *s <= MAX_CONFIG).context("its configuration has no size, or is too large")?;
        let config = config["digest"].as_str().filter(|d| forgust_oci::valid_digest(d)).context("it has no configuration")?;
        download(&mut client, config, size, &at("config")).await.context("its configuration")?;
        let meta = Meta::of(&std::fs::read(at("config"))?)?;

        // the next layers come while one is unpacked
        let (tx, mut downloaded) = mpsc::channel(1);
        let downloading = async {
            let tx = tx;
            for (i, l) in layers.iter().enumerate() {
                let blob = at(&format!("layer{i}"));
                download(&mut client, &l.digest, l.size, &blob).await.with_context(|| format!("layer {}", short(&l.digest)))?;
                if tx.send((l, blob)).await.is_err() {
                    break;
                }
            }
            Ok(())
        };
        let unpacking = async {
            let mut next = downloaded.recv().await;
            let builder = self.builder(&incoming, parts).await?;
            while let Some((l, blob)) = next {
                let from = blob.clone();
                let send = |tx| tokio::task::spawn_blocking(move || copy_chunks(&mut inflated(&from).map_err(std::io::Error::other)?, &tx));
                builder.vm.unpack("/", true, send).await.with_context(|| format!("layer {}", short(&l.digest)))?;
                let _ = std::fs::remove_file(blob);
                next = downloaded.recv().await;
            }
            builder.vm.ask(&ToGuest::Finish).await
        };
        // the first error: a download that fails ends the other too
        futures::future::try_join(downloading, unpacking).await?;
        self.keep(incoming, &dir, &meta, &digest).await
    }

    /// The runner's Node as a disk, made unless this host has it.
    pub(super) async fn node(&self, node: &crate::node::NodeRuntime, functions: &Functions, parts: &Parts) -> Result<PathBuf> {
        let dir = self.dir.join(format!("node-{}", node.digest));
        let _one = functions.pulling(&format!("vm:node-{}", node.digest)).await;
        if let Some(have) = self.have(&dir, "") {
            return Ok(have.disk);
        }
        let incoming = self.incoming()?;
        let builder = self.builder(&incoming, parts).await?;
        builder.vm.unpack("/", false, |tx| node.archive(tx)).await?;
        builder.vm.ask(&ToGuest::Finish).await?;
        drop(builder);
        Ok(self.keep(incoming, &dir, &Meta::default(), "").await?.disk)
    }

    /// A folder for a disk being made.
    pub(super) fn incoming(&self) -> Result<Incoming> {
        self.sweep(false)?;
        Ok(Incoming(tempfile::Builder::new().prefix(".incoming-").tempdir_in(&self.dir)?))
    }

    /// Held by a VM that makes a disk: once few enough others do.
    pub(super) async fn one_builder(&self) -> Result<tokio::sync::SemaphorePermit<'_>> {
        Ok(self.builders.acquire().await?)
    }

    /// The VM that fills `incoming`'s disk with what it is sent.
    async fn builder(&self, incoming: &Incoming, parts: &Parts) -> Result<Builder<'_>> {
        let _one = self.one_builder().await?;
        empty_disk(&incoming.disk(), IMAGE_DISK).await?;
        let disks = vec![Disk { path: incoming.disk(), read_only: false }];
        let vm = Vm::start(parts, incoming.path(), &Spec { mode: vm::MODE_BUILD, cpus: 2, memory_mb: 1024, disks, node: None })?;
        Ok(Builder { vm, _one })
    }

    /// The image built here as `tag`, if this runner has it.
    pub(super) fn kept(&self, tag: &str) -> Option<ImageDisk> {
        self.have(&self.built(tag), "")
    }

    pub(super) async fn keep_as(&self, incoming: Incoming, tag: &str, meta: &Meta) -> Result<ImageDisk> {
        self.keep(incoming, &self.built(tag), meta, "").await
    }

    fn built(&self, tag: &str) -> PathBuf {
        self.dir.join(format!("built-{}", tag.replace([':', '/'], "-")))
    }

    /// The disk made in `incoming` is whole: kept as `dir`.
    async fn keep(&self, incoming: Incoming, dir: &Path, meta: &Meta, digest: &str) -> Result<ImageDisk> {
        for left in std::fs::read_dir(incoming.path())?.flatten().filter(|f| f.file_name() != DISK) {
            let _ = std::fs::remove_file(left.path());
        }
        // written out before a job reads it: Cloud Hypervisor's reads wait on the writeback (RUN-4 round 2)
        tokio::fs::File::open(incoming.disk()).await?.sync_all().await?;
        std::fs::write(incoming.path().join(META), serde_json::to_vec(meta)?)?;
        // one that can't be read (an earlier version's)
        let _ = std::fs::remove_dir_all(dir);
        std::fs::rename(incoming.0.keep(), dir).with_context(|| format!("keeping {}", dir.display()))?;
        self.have(dir, digest).context("the image's disk is gone")
    }
}

/// An empty ext4 of `size` bytes, sparse, without a journal (it lives as
/// long as its VM, or is read-only).
pub(super) async fn empty_disk(path: &Path, size: u64) -> Result<()> {
    std::fs::File::create_new(path)?.set_len(size)?;
    let out = tokio::process::Command::new("mke2fs")
        .env("PATH", super::tools_path())
        .args(["-q", "-F", "-t", "ext4", "-m", "0", "-O", "^has_journal", "-E", "lazy_itable_init=1,nodiscard,root_owner=0:0"])
        .arg(path)
        .kill_on_drop(true)
        .output()
        .await
        .context("running mke2fs (e2fsprogs)")?;
    anyhow::ensure!(out.status.success(), "mke2fs: {}", String::from_utf8_lossy(&out.stderr).trim());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_images_configuration_gives_what_its_jobs_need() {
        let m = Meta::of(br#"{"config":{"User":"app","Env":["PATH=/a:/b","X=1=2","broken"],"WorkingDir":"/data","Volumes":{"/v":{}}}}"#)
            .unwrap();
        assert_eq!(m.env, [("PATH".into(), "/a:/b".into()), ("X".into(), "1=2".to_string())]);
        assert_eq!((m.user.as_deref(), m.directory.as_deref()), (Some("app"), Some("/data")));
        assert_eq!(m.volumes, ["/v"]);
        assert_eq!(Meta::of(br#"{"config":{"User":"0:0","Entrypoint":null}}"#).unwrap(), Meta::default());
        assert_eq!(Meta::of(b"{}").unwrap(), Meta::default());
    }

    #[test]
    fn a_disk_unused_for_long_goes_and_one_half_there_isnt_found() {
        let d = tempfile::tempdir().unwrap();
        let make = |name: &str, days: u64| {
            let dir = d.path().join(name);
            std::fs::create_dir(&dir).unwrap();
            std::fs::write(dir.join(DISK), "").unwrap();
            std::fs::write(dir.join(META), serde_json::to_vec(&Meta::default()).unwrap()).unwrap();
            let used = SystemTime::now() - Duration::from_secs(days * 86400);
            std::fs::File::options().write(true).open(dir.join(META)).unwrap().set_modified(used).unwrap();
            dir
        };
        let images = Images::new(d.path().to_owned(), Duration::from_secs(3 * 86400)).unwrap();
        let (old, used, making) = (make("old", 5), make("used", 5), make(".incoming-x", 5));
        assert!(images.have(&used, "").is_some());
        images.sweep(false).unwrap();
        assert!(!old.exists() && used.exists() && making.exists());
        std::fs::remove_file(used.join(DISK)).unwrap();
        assert!(images.have(&used, "").is_none());
    }

    #[test]
    fn a_services_command_is_put_together_as_an_engine_does() {
        let v = |w: &[&str]| w.iter().map(|w| w.to_string()).collect::<Vec<_>>();
        let m = Meta { entrypoint: v(&["entry"]), cmd: v(&["cmd"]), ..Meta::default() };
        assert_eq!(m.argv(None, None), v(&["entry", "cmd"]));
        assert_eq!(m.argv(None, Some(&v(&["mine"]))), v(&["entry", "mine"]));
        assert_eq!(m.argv(Some(&v(&["other"])), None), v(&["other"]));
        assert_eq!(m.argv(Some(&[]), None), v(&["cmd"]));
        assert_eq!(m.argv(Some(&v(&["other"])), Some(&v(&["mine"]))), v(&["other", "mine"]));
    }
}
