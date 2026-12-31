//! Git over SSH with our own server (russh): key lookup by fingerprint, connection
//! limits, then hand off to git (ADR-0012). Commands: git-upload-pack,
//! git-receive-pack, git-upload-archive, git-lfs-authenticate.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use anyhow::Context as _;
use bytes::Bytes;
use chrono::Utc;
use russh::Preferred;
use russh::keys::PrivateKey;
use russh::keys::ssh_key::{Algorithm, HashAlg, LineEnding, PublicKey};
use russh::server::{Auth, ChannelOpenHandle, Handle, Msg, PublicKeyOffer, Server as _, Session, VerifiedPublicKey};
use russh::{Channel, ChannelId};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;

use crate::api::user::weak_key;
use crate::auth::Principal;
use crate::auth::authz::{ProjectAction, can_project};
use crate::crypto;
use crate::state::AppState;
use forgust_storage::{GitService, ServiceOptions};

/// A new Ed25519 key.
pub(crate) fn new_key() -> anyhow::Result<PrivateKey> {
    let mut seed = [0u8; 32];
    rand::TryRng::try_fill_bytes(&mut rand::rngs::SysRng, &mut seed)?;
    Ok(PrivateKey::from(russh::keys::ssh_key::private::Ed25519Keypair::from_seed(&seed)))
}

/// The host keys made in the data directory. The client chooses: the one it knows, or its
/// favourite type on first contact, still Ed25519 for OpenSSH 10.6 unless told otherwise.
const HOST_KEYS: [(&str, Algorithm); 2] =
    [("ssh_host_ed25519_key", Algorithm::Ed25519), ("ssh_host_mldsa44_ed25519_key", Algorithm::MlDsa44Ed25519)];

/// The key in the file `path`, made of type `algorithm` when there is none.
pub fn load_or_create_host_key(path: &Path, algorithm: Algorithm) -> anyhow::Result<PrivateKey> {
    if !path.exists() {
        create_host_key(path, algorithm).with_context(|| format!("making the SSH host key {}", path.display()))?;
    }
    PrivateKey::read_openssh_file(path).with_context(|| format!("the SSH host key {}", path.display()))
}

/// Whole or not at all, and the first one wins: processes sharing the data
/// directory may start together.
fn create_host_key(path: &Path, algorithm: Algorithm) -> anyhow::Result<()> {
    use std::io::Write;
    let key = PrivateKey::random(&mut rand::rng(), algorithm)?.to_openssh(LineEnding::LF)?;
    let dir = path.parent().context("no directory")?;
    std::fs::create_dir_all(dir)?;
    // 0600, as tempfile makes them
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(key.as_bytes())?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error.into()),
    }
}

/// The keys of `server.ssh_host_key`, one after the other. Two of a type are refused:
/// clients would only ever see the first.
fn parse_host_keys(pem: &str) -> anyhow::Result<Vec<PrivateKey>> {
    let mut keys: Vec<PrivateKey> = Vec::new();
    for block in pem.split_inclusive("-----END OPENSSH PRIVATE KEY-----").map(str::trim).filter(|b| !b.is_empty()) {
        let key = PrivateKey::from_openssh(block)?;
        anyhow::ensure!(keys.iter().all(|k| k.algorithm() != key.algorithm()), "two {} keys", key.algorithm());
        keys.push(key);
    }
    Ok(keys)
}

/// The configured keys and no other (servers that share them must show the same ones),
/// or those of the data directory.
fn host_keys(configured: &str, data_dir: &Path) -> anyhow::Result<Vec<PrivateKey>> {
    if !configured.trim().is_empty() {
        return parse_host_keys(configured).context("server.ssh_host_key");
    }
    HOST_KEYS.into_iter().map(|(file, algorithm)| load_or_create_host_key(&data_dir.join(file), algorithm)).collect()
}

/// Failed sign-in attempts before a connection is closed, and keys a client may
/// offer: each offer is looked up, and russh neither delays nor counts the
/// offers it accepts.
const MAX_AUTH_ATTEMPTS: usize = 10;

/// `ssh-rsa`: an RSA key signing with SHA-1, which OpenSSH turned off in 8.8.
/// The same key signs in with `rsa-sha2-256` or `-512` (RFC 8332).
fn is_sha1_rsa(alg: &Algorithm) -> bool {
    matches!(alg, Algorithm::Rsa { hash: None })
}

/// One answer for a project that is missing and one the key cannot read.
const NOT_FOUND: &str = "The project you were looking for could not be found or you don't have permission to view it.";

pub async fn serve(state: AppState, listener: tokio::net::TcpListener) -> anyhow::Result<()> {
    let keys = host_keys(&state.cfg.server.ssh_host_key, &state.cfg.server.data_dir)?;
    // for admins to publish, or compare with what a client shows
    for key in &keys {
        tracing::info!(algorithm = %key.algorithm(), fingerprint = %key.fingerprint(HashAlg::Sha256), "SSH host key");
    }
    // it takes no struct literal (`#[non_exhaustive]`)
    let mut config = russh::server::Config::default();
    config.keys = keys;
    config.auth_rejection_time = Duration::from_millis(500);
    config.auth_rejection_time_initial = Some(Duration::ZERO);
    config.inactivity_timeout = Some(Duration::from_secs(600));
    config.max_auth_attempts = MAX_AUTH_ATTEMPTS;
    config.methods = russh::MethodSet::from(&[russh::MethodKind::PublicKey][..]);
    // server-sig-algs lists what a key may sign with: not ssh-rsa
    config.preferred =
        Preferred { key: Preferred::DEFAULT.key.iter().filter(|a| !is_sha1_rsa(a)).cloned().collect(), ..Preferred::DEFAULT };
    let config = Arc::new(config);
    tracing::info!(addr = %listener.local_addr()?, "SSH listening");
    let mut server = SshServer { state, active: Arc::new(AtomicUsize::new(0)) };
    server.run_on_socket(config, &listener).await?;
    Ok(())
}

#[derive(Clone)]
struct SshServer {
    state: AppState,
    active: Arc<AtomicUsize>,
}

impl russh::server::Server for SshServer {
    type Handler = Conn;

    fn new_client(&mut self, peer: Option<std::net::SocketAddr>) -> Conn {
        let n = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        Conn {
            state: self.state.clone(),
            active: self.active.clone(),
            over_limit: n > self.state.cfg.limits.ssh_max_connections,
            peer,
            offers: 0,
            sign_in: SignIn::Untried,
            principal: None,
            key: None,
            channels: HashMap::new(),
        }
    }
}

struct ChannelState {
    env: Vec<(String, String)>,
    stdin: Option<mpsc::Sender<Vec<u8>>>,
}

/// How a connection's attempts to sign in went, for the log when it ends: a
/// client tries its keys in turn, so only then is one refused.
#[derive(Clone, Copy, PartialEq, Eq)]
enum SignIn {
    /// It never tried (a port scan, a health check).
    Untried,
    Refused,
    /// It signed in, or was turned down for no guess of its own: with a key
    /// known here that no longer signs in (expired, too weak), or by a server
    /// that is full or failing.
    Fine,
}

pub struct Conn {
    state: AppState,
    active: Arc<AtomicUsize>,
    over_limit: bool,
    peer: Option<std::net::SocketAddr>,
    /// Keys offered so far.
    offers: usize,
    sign_in: SignIn,
    principal: Option<Principal>,
    /// The key that signed in (its fingerprint), looked up again for each command.
    key: Option<String>,
    channels: HashMap<ChannelId, ChannelState>,
}

impl Drop for Conn {
    fn drop(&mut self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
        if self.sign_in == SignIn::Refused {
            crate::auth::sign_in_refused(self.peer.map(|p| p.ip()), "ssh");
        }
    }
}

fn reject() -> Auth {
    Auth::Reject { proceed_with_methods: None, partial_success: false }
}

/// Parse `git-upload-pack 'group/project.git'` into (command, path).
pub fn parse_command(cmd: &str) -> Option<(String, String)> {
    let cmd = cmd.trim();
    let (name, rest) = cmd.split_once(' ')?;
    let mut path = rest.trim();
    // git-lfs-authenticate <path> <operation>
    let mut extra = "";
    if name == "git-lfs-authenticate" {
        let mut parts = path.rsplitn(2, ' ');
        extra = parts.next()?;
        path = parts.next()?.trim();
    }
    let path = path.trim_matches(|c| c == '\'' || c == '"').trim_start_matches('/');
    let path = path.trim_suffix(".git").trim_end_matches('/');
    if path.is_empty() || path.contains("..") || path.contains('\'') {
        return None;
    }
    let name = if extra.is_empty() { name.to_string() } else { format!("{name} {extra}") };
    Some((name, path.to_string()))
}

impl Conn {
    /// An attempt to sign in, before it is looked at.
    fn tried(&mut self) {
        self.sign_in = match self.sign_in {
            _ if self.over_limit => SignIn::Fine,
            SignIn::Untried => SignIn::Refused,
            other => other,
        };
    }

    async fn send_error(&self, handle: &Handle, channel: ChannelId, msg: &str) {
        let _ = handle.extended_data(channel, 1, Bytes::from(format!("Forgust: {msg}\n"))).await;
        let _ = handle.exit_status_request(channel, 1).await;
        let _ = handle.eof(channel).await;
        let _ = handle.close(channel).await;
    }

    async fn exec(&mut self, channel: ChannelId, command: String, session: &mut Session) -> anyhow::Result<()> {
        let handle = session.handle();
        let Some(principal) = self.principal.clone() else {
            self.send_error(&handle, channel, "not authenticated").await;
            return Ok(());
        };
        // a connection outlives its sign-in: the key and the account as they
        // are now, for each command (key removed or expired since, account
        // blocked, no longer an administrator)
        let key = match &self.key {
            Some(fp) => forgust_db::ssh_keys::find_by_fingerprint(&self.state.db, fp).await?.filter(|k| k.for_auth()),
            None => None,
        };
        let principal = match (key, principal) {
            (Some(_), Principal::User { user, scopes }) => forgust_db::users::find(&self.state.db, user.id)
                .await?
                .filter(|u| u.is_active())
                .map(|user| Principal::User { user, scopes }),
            (Some(_), other) => Some(other),
            (None, _) => None,
        };
        let Some(principal) = principal else {
            self.principal = None;
            self.send_error(&handle, channel, "not authenticated").await;
            return Ok(());
        };
        let Some((cmd, path)) = parse_command(&command) else {
            self.send_error(&handle, channel, "only git commands are supported").await;
            return Ok(());
        };
        let Some((project, moved)) = crate::git_http::find_project(&self.state, &path).await? else {
            self.send_error(&handle, channel, NOT_FOUND).await;
            return Ok(());
        };

        if let Some(op) = cmd.strip_prefix("git-lfs-authenticate ") {
            return self.lfs_authenticate(&handle, channel, &principal, &project, op).await;
        }
        let service = match GitService::from_name(&cmd) {
            Some(s) => s,
            None => {
                self.send_error(&handle, channel, "unknown command").await;
                return Ok(());
            }
        };
        let ip = self.peer.map(|p| p.ip().to_string());
        let action = if service == GitService::ReceivePack { ProjectAction::Push } else { ProjectAction::ReadCode };
        let allowed = match can_project(&self.state, &principal, action, &project).await {
            Ok(a) => a,
            Err(crate::error::ApiError::TwoFactorRequired) => {
                self.send_error(&handle, channel, "two-factor authentication is required by this organization").await;
                return Ok(());
            }
            Err(e) => return Err(anyhow::anyhow!("{e}")),
        };
        if !allowed {
            let visible = can_project(&self.state, &principal, ProjectAction::ReadCode, &project).await.unwrap_or(false);
            let msg = if visible && project.archived() {
                crate::auth::authz::ARCHIVED
            } else if visible {
                "You are not allowed to push code to this project."
            } else {
                NOT_FOUND
            };
            if visible {
                crate::services::audit_push_refused(&self.state, &principal, project.id, msg, "ssh", ip.as_deref()).await;
            }
            self.send_error(&handle, channel, msg).await;
            return Ok(());
        }
        if let Principal::DeployKey { key_id } = &principal {
            forgust_db::ssh_keys::touch_deploy_key(&self.state.db, *key_id, project.id).await?;
        }
        if service != GitService::ReceivePack {
            crate::services::audit_repository_read(&self.state, &principal, &project, "ssh", ip.as_deref()).await;
        }
        // any command on an old path (a fetch has no hook to say it): the remote to set
        if let Some(new) = &moved {
            let notice = crate::hooks::moved_notice(&self.state.cfg.ssh_clone_url(new)).join("\n") + "\n";
            let _ = handle.extended_data(channel, 1, Bytes::from(notice)).await;
        }

        let env = self.channels.get(&channel).map(|c| c.env.clone()).unwrap_or_default();
        let git_protocol = env.iter().find(|(k, _)| k == "GIT_PROTOCOL").map(|(_, v)| v.clone());
        let mut opts = ServiceOptions { git_protocol, ..Default::default() };
        if service == GitService::ReceivePack {
            opts.hooks_path = Some(self.state.hooks.hooks_dir.clone());
            opts.env = crate::hooks::hook_env(&self.state, project.id, &principal, "ssh");
        }
        metrics::counter!("forgust_git_requests_total", "service" => service.name(), "transport" => "ssh").increment(1);
        let lock = if service == GitService::ReceivePack { Some(self.state.repo_locks.get(project.id).read_owned().await) } else { None };
        let mut proc = self.state.storage.spawn_service(project.id, service, opts).await?;

        // client → git stdin
        let (tx, mut rx) = mpsc::channel::<Vec<u8>>(32);
        if let Some(c) = self.channels.get_mut(&channel) {
            c.stdin = Some(tx);
        }
        let mut stdin = proc.stdin.take().expect("stdin");
        tokio::spawn(async move {
            while let Some(buf) = rx.recv().await {
                if stdin.write_all(&buf).await.is_err() {
                    break;
                }
            }
            let _ = stdin.shutdown().await;
        });

        // git stderr → SSH extended data
        if let Some(mut err) = proc.stderr.take() {
            let h = handle.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                while let Ok(n) = err.read(&mut buf).await {
                    if n == 0 || h.extended_data(channel, 1, Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                        break;
                    }
                }
            });
        }

        // git stdout → SSH data, then exit status and close
        let mut stdout = std::mem::replace(&mut proc.stdout, Box::pin(tokio::io::empty()));
        tokio::spawn(async move {
            let mut buf = vec![0u8; 32 * 1024];
            loop {
                match stdout.read(&mut buf).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if handle.data(channel, Bytes::copy_from_slice(&buf[..n])).await.is_err() {
                            break;
                        }
                    }
                }
            }
            let code = proc.wait().await.ok().and_then(|s| s.code()).unwrap_or(1) as u32;
            drop(lock);
            let _ = handle.exit_status_request(channel, code).await;
            let _ = handle.eof(channel).await;
            let _ = handle.close(channel).await;
        });
        Ok(())
    }

    /// Hand git-lfs an HTTP endpoint and a short-lived token.
    async fn lfs_authenticate(
        &self,
        handle: &Handle,
        channel: ChannelId,
        principal: &Principal,
        project: &forgust_db::projects::Project,
        op: &str,
    ) -> anyhow::Result<()> {
        let write = op == "upload";
        let action = if write { ProjectAction::Push } else { ProjectAction::ReadCode };
        // the token is asked for before a push, whatever it sends: its use is what is audited (`lfs`)
        let ok = match crate::auth::authz::asking(can_project(&self.state, principal, action, project)).await {
            Ok(ok) => ok,
            Err(crate::error::ApiError::TwoFactorRequired) => {
                self.send_error(handle, channel, "two-factor authentication is required by this organization").await;
                return Ok(());
            }
            Err(_) => false,
        };
        if !ok {
            // an upload refused on a project the key can read says so; a project
            // it cannot read answers as a missing one
            let readable = write && can_project(&self.state, principal, ProjectAction::ReadCode, project).await.unwrap_or(false);
            self.send_error(handle, channel, if readable { "access denied" } else { NOT_FOUND }).await;
            return Ok(());
        }
        let token = crypto::random_token(crypto::prefix::LFS_SSH);
        forgust_db::tokens::create_lfs_ssh_token(
            &self.state.db,
            &crypto::token_hash(&token),
            project.id,
            principal.kind(),
            principal.id().unwrap_or(0),
            write,
            Utc::now() + chrono::Duration::minutes(30),
        )
        .await?;
        let basic = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("lfs:{token}"));
        let body = json!({
            "href": format!("{}/info/lfs", self.state.cfg.http_clone_url(&project.full_path)),
            "header": { "Authorization": format!("Basic {basic}") },
            "expires_in": 1800
        });
        let _ = handle.data(channel, Bytes::from(format!("{body}\n"))).await;
        let _ = handle.exit_status_request(channel, 0).await;
        let _ = handle.eof(channel).await;
        let _ = handle.close(channel).await;
        Ok(())
    }
}

impl russh::server::Handler for Conn {
    type Error = anyhow::Error;

    // what OpenSSH starts with, to hear which methods there are
    async fn auth_none(&mut self, _user: &str) -> Result<Auth, Self::Error> {
        self.tried();
        Ok(reject())
    }

    async fn auth_password(&mut self, _user: &str, _password: &str) -> Result<Auth, Self::Error> {
        self.tried();
        Ok(reject())
    }

    async fn auth_publickey_offered(&mut self, user: &str, offer: PublicKeyOffer<'_>) -> Result<Auth, Self::Error> {
        self.tried();
        if user != "git" || self.over_limit {
            return Ok(reject());
        }
        // each offer is a lookup: past a client's few keys, it is making them up
        self.offers += 1;
        if self.offers > MAX_AUTH_ATTEMPTS {
            return Ok(reject());
        }
        let fp = offer.public_key.fingerprint(HashAlg::Sha256).to_string();
        let known = forgust_db::ssh_keys::find_including_expired(&self.state.db, &fp).await.inspect_err(|_| self.sign_in = SignIn::Fine)?;
        if known.is_some() {
            self.sign_in = SignIn::Fine;
        }
        if is_sha1_rsa(offer.algorithm) {
            tracing::debug!(peer = ?self.peer, "SSH key offered with ssh-rsa (SHA-1)");
            return Ok(reject());
        }
        // added before such keys were refused (a short RSA key)
        if let Some(why) = weak_key(offer.public_key) {
            tracing::debug!(peer = ?self.peer, why, "weak SSH key offered");
            return Ok(reject());
        }
        // a key for signing only is turned down before the client signs with it
        // (a security key would ask for a touch for nothing); any other goes on
        if known.is_some_and(|k| !k.for_auth()) {
            tracing::debug!(peer = ?self.peer, %fp, "SSH key is for signing only");
            return Ok(reject());
        }
        Ok(Auth::Accept)
    }

    async fn auth_publickey(&mut self, user: &str, verified: VerifiedPublicKey<'_>) -> Result<Auth, Self::Error> {
        let key: &PublicKey = verified.public_key;
        if user != "git" || self.over_limit || is_sha1_rsa(verified.algorithm) || weak_key(key).is_some() {
            return Ok(reject());
        }
        let fp = key.fingerprint(HashAlg::Sha256).to_string();
        let found = forgust_db::ssh_keys::find_by_fingerprint(&self.state.db, &fp).await.inspect_err(|_| self.sign_in = SignIn::Fine)?;
        let Some(k) = found else {
            tracing::debug!(peer = ?self.peer, %fp, "unknown SSH key");
            return Ok(reject());
        };
        if !k.for_auth() {
            tracing::debug!(peer = ?self.peer, %fp, "SSH key is for signing only");
            return Ok(reject());
        }
        forgust_db::ssh_keys::touch(&self.state.db, k.id).await?;
        self.principal = match (k.kind.as_str(), k.user_id) {
            ("user", Some(uid)) => match forgust_db::users::find(&self.state.db, uid).await? {
                Some(u) if u.is_active() => Some(Principal::User { user: u, scopes: None }),
                _ => None,
            },
            ("deploy", _) => Some(Principal::DeployKey { key_id: k.id }),
            _ => None,
        };
        self.key = self.principal.is_some().then_some(fp);
        Ok(if self.principal.is_some() { Auth::Accept } else { reject() })
    }

    async fn channel_open_session(
        &mut self,
        channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        self.channels.insert(channel.id(), ChannelState { env: Vec::new(), stdin: None });
        reply.accept().await;
        Ok(())
    }

    async fn env_request(&mut self, channel: ChannelId, name: &str, value: &str, _session: &mut Session) -> Result<(), Self::Error> {
        if name == "GIT_PROTOCOL"
            && value.len() < 256
            && let Some(c) = self.channels.get_mut(&channel)
        {
            c.env.push((name.to_string(), value.to_string()));
        }
        Ok(())
    }

    async fn shell_request(&mut self, channel: ChannelId, session: &mut Session) -> Result<(), Self::Error> {
        let name = match &self.principal {
            Some(p) => p.user().map(|u| format!("@{}", u.username)).unwrap_or_else(|| "deploy key".into()),
            None => "anonymous".into(),
        };
        session.data(channel, Bytes::from(format!("Welcome to Forgust, {name}!\r\n")))?;
        session.exit_status_request(channel, 0)?;
        session.eof(channel)?;
        session.close(channel)?;
        Ok(())
    }

    async fn exec_request(&mut self, channel: ChannelId, data: &[u8], session: &mut Session) -> Result<(), Self::Error> {
        let command = String::from_utf8_lossy(data).to_string();
        session.channel_success(channel)?;
        if let Err(e) = self.exec(channel, command, session).await {
            tracing::warn!(error = %e, "SSH exec failed");
            self.send_error(&session.handle(), channel, "internal error").await;
        }
        Ok(())
    }

    async fn data(&mut self, channel: ChannelId, data: &[u8], _session: &mut Session) -> Result<(), Self::Error> {
        if let Some(tx) = self.channels.get(&channel).and_then(|c| c.stdin.clone()) {
            let _ = tx.send(data.to_vec()).await;
        }
        Ok(())
    }

    async fn channel_eof(&mut self, channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        if let Some(c) = self.channels.get_mut(&channel) {
            c.stdin = None; // closes git's stdin
        }
        Ok(())
    }

    async fn channel_close(&mut self, channel: ChannelId, _session: &mut Session) -> Result<(), Self::Error> {
        self.channels.remove(&channel);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ssh_commands() {
        assert_eq!(parse_command("git-upload-pack 'acme/api.git'"), Some(("git-upload-pack".into(), "acme/api".into())));
        assert_eq!(parse_command("git-receive-pack '/acme/sub/api.git'"), Some(("git-receive-pack".into(), "acme/sub/api".into())));
        assert_eq!(
            parse_command("git-lfs-authenticate acme/api.git upload"),
            Some(("git-lfs-authenticate upload".into(), "acme/api".into()))
        );
        assert_eq!(parse_command("git-upload-pack '../etc'"), None);
    }

    fn algorithms(keys: &[PrivateKey]) -> Vec<Algorithm> {
        keys.iter().map(|k| k.algorithm()).collect()
    }

    #[test]
    fn a_post_quantum_host_key_joins_the_one_there_was() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let old = load_or_create_host_key(&dir.path().join("ssh_host_ed25519_key"), Algorithm::Ed25519).unwrap();
        let keys = host_keys("", dir.path()).unwrap();
        assert_eq!(algorithms(&keys), [Algorithm::Ed25519, Algorithm::MlDsa44Ed25519]);
        assert_eq!(keys[0].public_key(), old.public_key());
        for (file, _) in HOST_KEYS {
            assert_eq!(std::fs::metadata(dir.path().join(file)).unwrap().permissions().mode() & 0o777, 0o600, "{file}");
        }
        // the same ones at the next start
        let again = host_keys("", dir.path()).unwrap();
        assert!(keys.iter().zip(&again).all(|(a, b)| a.public_key() == b.public_key()));
        // another process made it first: its key stays
        let path = dir.path().join("ssh_host_mldsa44_ed25519_key");
        create_host_key(&path, Algorithm::MlDsa44Ed25519).unwrap();
        assert_eq!(load_or_create_host_key(&path, Algorithm::MlDsa44Ed25519).unwrap().public_key(), keys[1].public_key());
    }

    #[test]
    fn configured_host_keys_are_the_only_ones() {
        let dir = tempfile::tempdir().unwrap();
        let pem = |a| PrivateKey::random(&mut rand::rng(), a).unwrap().to_openssh(LineEnding::LF).unwrap().to_string();
        let (ed, ml) = (pem(Algorithm::Ed25519), pem(Algorithm::MlDsa44Ed25519));
        let of = |pem: &str| host_keys(pem, dir.path());
        assert_eq!(algorithms(&of(&ed).unwrap()), [Algorithm::Ed25519]);
        let both = [Algorithm::Ed25519, Algorithm::MlDsa44Ed25519];
        assert_eq!(algorithms(&of(&format!("{ed}{ml}")).unwrap()), both);
        assert_eq!(algorithms(&of(&format!("\n{}\r\n\r\n{ml}\n", ed.trim().replace('\n', "\r\n"))).unwrap()), both);
        assert!(format!("{:#}", of(&format!("{ed}{}", pem(Algorithm::Ed25519))).unwrap_err()).contains("two ssh-ed25519 keys"));
        assert!(of(&format!("{ed}garbage")).is_err() && of("garbage").is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "nothing is written");
    }
}
