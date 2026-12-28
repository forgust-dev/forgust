//! The runner's config: one TOML file, written by `register`, plus
//! `FORGUST_RUNNER_*` variables (`__` for nesting, e.g.
//! `FORGUST_RUNNER_DOCKER__SLOTS=8`).

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use figment::Figment;
use figment::providers::{Env, Format, Toml};
use serde::{Deserialize, Serialize};

pub const DEFAULT_PATH: &str = "/etc/forgust-runner/config.toml";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    /// The Forgust instance, e.g. `https://forge.example.com`.
    pub url: String,
    /// The authority of the server's own TLS, saved at registration
    /// (next to the config file): trusted alone. Unset, the system's are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_file: Option<PathBuf>,
    /// Given by the server at registration.
    pub runner_id: i64,
    /// The runner's private key; relative paths are next to the config file.
    pub key_file: PathBuf,
    /// Shown in the runner list.
    pub name: String,
    #[serde(default)]
    pub docker: Docker,
    #[serde(default, skip_serializing_if = "Shell::is_default")]
    pub shell: Shell,
    #[serde(default, skip_serializing_if = "Microvm::is_default")]
    pub microvm: Microvm,
    #[serde(default, skip_serializing_if = "Cache::is_default")]
    pub cache: Cache,
    #[serde(default, skip_serializing_if = "Git::is_default")]
    pub git: Git,
    /// The Node that runs JavaScript actions (`VERSION`, `glibc/`, `musl/`);
    /// `../lib/forgust-runner/node` next to this binary when unset, as in
    /// the runner's image.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_dir: Option<PathBuf>,
}

/// Jobs' caches on this host, and shared through the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    /// Where they're kept; `cache/` next to the config file when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// Past this, the least recently used go.
    #[serde(default = "default_cache_max_mb")]
    pub max_size_mb: u64,
    /// Unused this long, they go.
    #[serde(default = "default_cache_max_age_days")]
    pub max_age_days: u32,
    /// Also restore from and save to the server, so every host is warm.
    #[serde(default = "yes")]
    pub shared: bool,
}

impl Cache {
    /// Where they're kept: `dir`, else a folder of the temporary directory.
    pub fn dir(&self) -> PathBuf {
        self.dir.clone().unwrap_or_else(|| std::env::temp_dir().join("forgust-runner-cache"))
    }
}

impl Default for Cache {
    fn default() -> Self {
        Self { dir: None, max_size_mb: default_cache_max_mb(), max_age_days: default_cache_max_age_days(), shared: true }
    }
}

impl Cache {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_cache_max_mb() -> u64 {
    20 * 1024
}

fn default_cache_max_age_days() -> u32 {
    14
}

fn yes() -> bool {
    true
}

/// The projects' git mirrors on this host, in `[cache] dir`'s `.mirrors`:
/// the runner fetches into them with its own `git`, and a job's checkout
/// starts from a copy of what it needs. No job ever writes to one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Git {
    /// Past this, the least recently used mirrors go; 0 turns them off.
    #[serde(default = "default_mirror_max_mb")]
    pub mirror_max_size_mb: u64,
    /// Unused this long, a mirror goes.
    #[serde(default = "default_cache_max_age_days")]
    pub mirror_max_age_days: u32,
}

impl Default for Git {
    fn default() -> Self {
        Self { mirror_max_size_mb: default_mirror_max_mb(), mirror_max_age_days: default_cache_max_age_days() }
    }
}

impl Git {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_mirror_max_mb() -> u64 {
    10 * 1024
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Docker {
    /// Jobs run at the same time; 0 turns the Docker executor off.
    #[serde(default = "default_slots")]
    pub slots: u32,
    /// The engine: `unix:///…`, `tcp://…`; `DOCKER_HOST` or the local socket
    /// when unset. Rootless Podman works through its Docker-compatible socket.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
    /// The step agent copied into each job; `forgust-runner-agent` next to
    /// this binary when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<PathBuf>,
    #[serde(default)]
    pub pull_policy: PullPolicy,
    /// Run jobs and services in this network mode (e.g. `host`) instead of a
    /// network of their own; services are then reached on `localhost`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_mode: Option<String>,
    /// CPUs per job container, e.g. `"2"` or `"0.5"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<String>,
    /// Memory per job container, in MiB.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u64>,
    /// Containers are made and started ahead for the images jobs used in
    /// this many seconds (as many as ran at once, up to `slots`), so the
    /// next jobs of those images start at once; 0 turns that off. Not on
    /// Podman.
    #[serde(default = "default_warm_idle_secs")]
    pub warm_idle_secs: u64,
    /// Where a checkout runs when the job's image has no git: an image with
    /// `sh`, `git` and `git-lfs`, run as root. The runner's own image at its
    /// version when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_image: Option<String>,
}

impl Default for Docker {
    fn default() -> Self {
        Self {
            slots: default_slots(),
            host: None,
            agent: None,
            pull_policy: PullPolicy::default(),
            network_mode: None,
            cpus: None,
            memory_mb: None,
            warm_idle_secs: default_warm_idle_secs(),
            git_image: None,
        }
    }
}

pub use forgust_runner_protocol::job::PullPolicy;

/// The shell executor: jobs without an image run on this host, as `user`,
/// each in a directory of its own under `dir`, removed after. No
/// isolation: for trusted code only.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Shell {
    /// Jobs at once; 0 (the default) turns the shell executor off.
    #[serde(default)]
    pub slots: u32,
    /// Who runs the steps: a user of this host, neither root nor the
    /// runner's own (the runner, root, switches to it). Required with slots.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    /// Where jobs' directories go; `builds` next to the config when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// The step agent; `forgust-runner-agent` next to this binary when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<PathBuf>,
}

impl Shell {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// The micro-VM executor: each job with an image runs in a virtual machine of
/// its own (Cloud Hypervisor, on `/dev/kvm`), instead of a container.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Microvm {
    /// Jobs at once; 0 (the default) turns it off.
    pub slots: u32,
    /// `cloud-hypervisor`, `pasta` and the guest's kernel (`vmlinux`);
    /// `../lib/forgust-runner-microvm` next to this binary when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bin_dir: Option<PathBuf>,
    /// Where the images' disks and the jobs' go; `microvm` next to the
    /// config when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dir: Option<PathBuf>,
    /// The step agent, static; `forgust-runner-agent` next to this binary
    /// when unset.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub agent: Option<PathBuf>,
    /// Of each VM.
    pub cpus: u32,
    pub memory_mb: u64,
    /// The most a job may write.
    pub disk_gb: u64,
    /// BuildKit, which builds the images of Docker actions.
    pub builder_image: String,
    /// As `[docker] git_image`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub git_image: Option<String>,
}

impl Default for Microvm {
    fn default() -> Self {
        Self {
            slots: 0,
            bin_dir: None,
            dir: None,
            agent: None,
            cpus: 2,
            memory_mb: 4096,
            disk_gb: 20,
            builder_image: "docker.io/moby/buildkit:v0.35.2@sha256:806a47f64ca083ba5729962932a9a5221cce2caf09948e20e671161835091f0c".into(),
            git_image: None,
        }
    }
}

impl Microvm {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

fn default_warm_idle_secs() -> u64 {
    600
}

fn default_slots() -> u32 {
    std::thread::available_parallelism().map(|n| n.get() as u32).unwrap_or(1).clamp(1, 4)
}

impl Config {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.exists() {
            anyhow::bail!("no config at {}: run `forgust-runner register` first", path.display());
        }
        let mut cfg: Config = Figment::new()
            .merge(Toml::file(path))
            .merge(Env::prefixed("FORGUST_RUNNER_").split("__").ignore(&["config", "token", "log"]))
            .extract()
            .with_context(|| format!("reading {}", path.display()))?;
        if let Some(dir) = path.parent() {
            if cfg.key_file.is_relative() {
                cfg.key_file = dir.join(&cfg.key_file);
            }
            if let Some(ca) = cfg.ca_file.as_mut().filter(|c| c.is_relative()) {
                *ca = dir.join(&*ca);
            }
            // an absolute one stays as it is
            let under = |d: &mut Option<PathBuf>, name: &str| *d = Some(dir.join(d.as_deref().unwrap_or(Path::new(name))));
            under(&mut cfg.cache.dir, "cache");
            under(&mut cfg.shell.dir, "builds");
            under(&mut cfg.microvm.dir, "microvm");
        }
        Ok(cfg)
    }

    /// Write the config, readable by its owner only (it names the key).
    pub fn save(&self, path: &Path) -> Result<()> {
        let text = toml::to_string_pretty(self)?;
        crate::key::write_private(path, text.as_bytes()).with_context(|| format!("writing {}", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_then_load_resolves_the_key_next_to_the_config() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let cfg = Config {
            url: "https://forge.example".into(),
            ca_file: None,
            runner_id: 4,
            key_file: "runner.key".into(),
            name: "ci-1".into(),
            docker: Docker { slots: 2, ..Docker::default() },
            shell: Shell::default(),
            microvm: Microvm::default(),
            cache: Cache::default(),
            git: Git::default(),
            node_dir: None,
        };
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.key_file, dir.path().join("runner.key"));
        assert_eq!(loaded.cache.dir, Some(dir.path().join("cache")));
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains("[cache]") && !text.contains("[git]") && !text.contains("[shell]") && !text.contains("[microvm]"),
            "defaults aren't written"
        );
        assert_eq!(loaded.shell.dir, Some(dir.path().join("builds")));
        assert_eq!((loaded.git.mirror_max_size_mb, loaded.docker.warm_idle_secs), (10 * 1024, 600));
        assert_eq!((loaded.runner_id, loaded.docker.slots), (4, 2));
    }

    #[test]
    fn missing_config_says_to_register() {
        let err = Config::load(Path::new("/nonexistent/config.toml")).unwrap_err();
        assert!(err.to_string().contains("register"), "{err}");
    }
}
