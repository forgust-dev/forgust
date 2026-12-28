//! `forgust-runner register`: make a key, register its public half, write
//! the config.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use forgust_runner_protocol::auth::{normalize_url, split_token};
use forgust_runner_protocol::message::Platform;
use forgust_runner_protocol::register::{RegisterError, RegisterRequest, RegisterResponse};

use crate::config::{Cache, Config, Docker, Shell};
use crate::key::RunnerKey;

/// What the config says beside which runner this is: where jobs run, and
/// where their caches are kept.
#[derive(Default)]
pub struct Setup {
    pub docker: Docker,
    pub shell: Shell,
    pub cache: Cache,
}

/// [`register_as`], its jobs in Docker, unless there is a config already.
pub async fn register(config_path: &Path, url: &str, token: &str, name: Option<String>) -> Result<Config> {
    if config_path.exists() {
        anyhow::bail!("{} already exists: this host is registered. Remove it to register again", config_path.display());
    }
    register_as(config_path, url, token, name, Setup::default()).await
}

/// Make a key, register its public half with `token` (which it spends), and
/// write the config, `setup` in it. Once registered, they replace the key
/// and the config there, if any.
pub async fn register_as(config_path: &Path, url: &str, token: &str, name: Option<String>, setup: Setup) -> Result<Config> {
    let url = normalize_url(url).to_owned();
    crate::tls::check_url(&url)?;
    let (token, fingerprint) = split_token(token);
    let authority = match &fingerprint {
        Some(fp) if url.starts_with("https://") => Some(crate::tls::fetch_authority(&url, fp).await?),
        // none, or on this machine, in clear
        _ => None,
    };
    let key = RunnerKey::generate()?;
    let name = name.unwrap_or_else(host_name);
    let key_file = PathBuf::from("runner.key");
    let key_path = config_path.parent().unwrap_or(Path::new(".")).join(&key_file);

    // The key is saved before the server binds it (it spends the token): a
    // directory we can't write fails now, not once the token is gone. Saved
    // beside the key in use, if any, which is replaced only once registered.
    let pending = key_path.with_extension("key.new");
    key.save(&pending).with_context(|| format!("saving the runner's key to {}", pending.display()))?;
    let resp = match send(&url, &token, &key, &name, authority.as_deref()).await {
        Ok(resp) => resp,
        Err(e) => {
            let _ = std::fs::remove_file(&pending);
            return Err(e);
        }
    };
    // registered: the key is kept whatever happens next
    let RegisterResponse { runner_id } =
        resp.json().await.with_context(|| format!("reading the server's answer (the key is in {})", pending.display()))?;
    let registered = |what: &str| format!("runner {runner_id} is registered, but {what}");
    std::fs::rename(&pending, &key_path)
        .with_context(|| registered(&format!("its key is in {}: move it to {}", pending.display(), key_path.display())))?;

    // saved relative to the config (the pair can move together), returned as the path in use
    let ca_file = match &authority {
        Some(pem) => Some(
            crate::tls::save_authority(config_path, pem)
                .with_context(|| registered(&format!("the server's certificate was not saved (key in {})", key_path.display())))?,
        ),
        None => None,
    };
    let mut cfg = Config {
        url,
        ca_file,
        runner_id,
        key_file,
        name,
        docker: setup.docker,
        shell: setup.shell,
        cache: setup.cache,
        git: Default::default(),
        node_dir: None,
        microvm: Default::default(),
    };
    cfg.save(config_path)
        .with_context(|| registered(&format!("its config was not written (key in {}, `runner_id = {runner_id}`)", key_path.display())))?;
    cfg.key_file = key_path;
    cfg.ca_file = cfg.ca_file.map(|c| config_path.parent().unwrap_or(Path::new(".")).join(c));
    Ok(cfg)
}

/// Register `key`'s public half with the server; returns its answer, once it accepted.
async fn send(url: &str, token: &str, key: &RunnerKey, name: &str, authority: Option<&str>) -> Result<reqwest::Response> {
    let req = RegisterRequest {
        token: token.to_owned(),
        public_key: key.public_key(),
        name: name.to_owned(),
        runner_version: crate::VERSION.to_owned(),
        platform: Platform::current(),
    };
    let endpoint = format!("{url}{}", forgust_runner_protocol::REGISTER_PATH);
    // never followed elsewhere: the token is in the body
    let mut http = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(pem) = authority {
        http = http.tls_backend_preconfigured(crate::tls::pinned(pem.as_bytes())?);
    }
    let resp = http.build()?.post(&endpoint).json(&req).send().await.with_context(|| format!("contacting {endpoint}"))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let message = resp.json::<RegisterError>().await.map(|e| e.message).unwrap_or_default();
        anyhow::bail!("registration refused ({status}): {message}");
    }
    Ok(resp)
}

fn host_name() -> String {
    std::fs::read_to_string("/proc/sys/kernel/hostname")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "forgust-runner".to_owned())
}
