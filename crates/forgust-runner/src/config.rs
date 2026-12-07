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
    /// Given by the server at registration.
    pub runner_id: i64,
    /// The runner's private key; relative paths are next to the config file.
    pub key_file: PathBuf,
    /// Shown in the runner list.
    pub name: String,
    #[serde(default)]
    pub docker: Docker,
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
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PullPolicy {
    /// Pull before every job: tags that move are always current.
    Always,
    /// Pull only images the engine doesn't have.
    #[default]
    IfNotPresent,
    /// Never pull: images must be there already.
    Never,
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
        if cfg.key_file.is_relative()
            && let Some(dir) = path.parent()
        {
            cfg.key_file = dir.join(&cfg.key_file);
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
            runner_id: 4,
            key_file: "runner.key".into(),
            name: "ci-1".into(),
            docker: Docker { slots: 2, ..Docker::default() },
        };
        cfg.save(&path).unwrap();
        let loaded = Config::load(&path).unwrap();
        assert_eq!(loaded.key_file, dir.path().join("runner.key"));
        assert_eq!((loaded.runner_id, loaded.docker.slots), (4, 2));
    }

    #[test]
    fn missing_config_says_to_register() {
        let err = Config::load(Path::new("/nonexistent/config.toml")).unwrap_err();
        assert!(err.to_string().contains("register"), "{err}");
    }
}
