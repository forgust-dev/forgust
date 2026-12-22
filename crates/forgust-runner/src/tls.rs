//! How the runner reaches its server: never in clear (but on this
//! machine), and, when its token named the server's own
//! authority, trusting that one alone, with post-quantum key exchange only.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use forgust_runner_protocol::CA_PATH;
use forgust_runner_protocol::auth::{fingerprint, normalize_url};
use rustls::pki_types::CertificateDer;
use rustls::pki_types::pem::PemObject;

use crate::config::Config;

/// Refuse a plain `http://` server, whose jobs' tokens and secrets anyone on
/// the way could read.
pub fn check_url(url: &str) -> Result<()> {
    let u = reqwest::Url::parse(url).with_context(|| format!("the instance URL `{url}`"))?;
    match u.scheme() {
        "https" => Ok(()),
        "http" if is_loopback(&u) => Ok(()),
        "http" => bail!(
            "{url} is plain http: job tokens and secrets would cross the network in clear. Use the https URL Forgust shows with \
             the runner's token, or `forgust-runner trust` for a runner already registered"
        ),
        _ => bail!("the instance URL must start with https:// or http://: {url}"),
    }
}

fn is_loopback(u: &reqwest::Url) -> bool {
    let host = u.host_str().unwrap_or_default().trim_matches(['[', ']']);
    host == "localhost" || host.ends_with(".localhost") || host.parse::<std::net::IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

/// TLS to the server whose authority is `ca_pem`.
pub fn pinned(ca_pem: &[u8]) -> Result<rustls::ClientConfig> {
    let mut roots = rustls::RootCertStore::empty();
    for cert in CertificateDer::pem_slice_iter(ca_pem) {
        roots.add(cert.map_err(|e| anyhow::anyhow!("not PEM: {e}"))?)?;
    }
    if roots.is_empty() {
        bail!("no certificate in it");
    }
    // both ends are ours: nothing weaker than the hybrid is ever needed
    let provider = rustls::crypto::CryptoProvider {
        kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768],
        ..rustls::crypto::aws_lc_rs::default_provider()
    };
    Ok(rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])?
        .with_root_certificates(roots)
        .with_no_client_auth())
}

/// `ca_file`'s TLS; None without one (the system's authorities).
fn of(cfg: &Config) -> Result<Option<rustls::ClientConfig>> {
    let Some(file) = &cfg.ca_file else { return Ok(None) };
    let read = || pinned(&std::fs::read(file)?);
    read().with_context(|| format!("ca_file: {}", file.display())).map(Some)
}

/// What HTTP clients that talk to the server, and to no other host, start from.
pub(crate) fn server_client(cfg: &Config) -> Result<reqwest::ClientBuilder> {
    let b = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .user_agent(format!("forgust-runner/{}", crate::VERSION))
        .connect_timeout(Duration::from_secs(30));
    Ok(match of(cfg)? {
        Some(tls) => b.tls_backend_preconfigured(tls),
        None => b,
    })
}

/// The same for the WebSocket.
pub(crate) fn connector(cfg: &Config) -> Result<Option<tokio_tungstenite::Connector>> {
    Ok(of(cfg)?.map(|tls| tokio_tungstenite::Connector::Rustls(Arc::new(tls))))
}

/// The authority of the server at `url`, if its fingerprint is `expected`.
/// Asked over a connection that trusts anyone, so that says nothing: what
/// comes back is believed for its fingerprint alone.
pub async fn fetch_authority(url: &str, expected: &str) -> Result<String> {
    if !url.starts_with("https://") {
        bail!("this token is for Forgust's own TLS: use the https URL shown with it, not {url}");
    }
    let http = reqwest::Client::builder()
        .tls_danger_accept_invalid_certs(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(30))
        .build()?;
    let endpoint = format!("{}{CA_PATH}", normalize_url(url));
    let mut r = http.get(&endpoint).send().await.with_context(|| format!("contacting {endpoint}"))?;
    if !r.status().is_success() {
        bail!("{endpoint}: {}", r.status());
    }
    let mut pem = Vec::new();
    while let Some(chunk) = r.chunk().await? {
        pem.extend_from_slice(&chunk);
        if pem.len() > 64 * 1024 {
            bail!("{endpoint} is not a certificate");
        }
    }
    let certs = CertificateDer::pem_slice_iter(&pem).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow::anyhow!("{endpoint}: {e}"))?;
    match certs.as_slice() {
        // written again from the certificate checked, never as received: git
        // reads PEM its own way, and could find another authority in it
        [ca] if fingerprint(ca).eq_ignore_ascii_case(expected) => Ok(to_pem(ca)),
        _ => bail!(
            "{url} is not the server this runner's token comes from (its authority's fingerprint differs): \
             something on the way answers in its place, or the token is another instance's"
        ),
    }
}

fn to_pem(cert: &CertificateDer<'_>) -> String {
    use base64::Engine;
    let b64 = base64::engine::general_purpose::STANDARD.encode(cert);
    let lines: Vec<&str> = b64.as_bytes().chunks(64).filter_map(|l| std::str::from_utf8(l).ok()).collect();
    format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", lines.join("\n"))
}

/// `forgust-runner trust`: a registered runner moves to `url`, the server's own
/// TLS, whose authority has this fingerprint. Its key stays.
pub async fn trust(config_path: &Path, url: &str, fingerprint: &str) -> Result<()> {
    let url = normalize_url(url);
    let text = std::fs::read_to_string(config_path).with_context(|| format!("reading {}", config_path.display()))?;
    let mut cfg: toml::Table = toml::from_str(&text).with_context(|| format!("reading {}", config_path.display()))?;
    let pem = fetch_authority(url, fingerprint).await?;
    cfg.insert("url".into(), url.into());
    cfg.insert("ca_file".into(), save_authority(config_path, &pem)?.display().to_string().into());
    crate::key::write_private(config_path, toml::to_string_pretty(&cfg)?.as_bytes())
}

/// Keep `pem` next to the config; returns its path as the config names it.
pub(crate) fn save_authority(config_path: &Path, pem: &str) -> Result<std::path::PathBuf> {
    let name = Path::new("server-ca.pem");
    crate::key::write_private(&config_path.parent().unwrap_or(Path::new(".")).join(name), pem.as_bytes())?;
    Ok(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_http_only_on_this_machine() {
        for ok in ["https://forge.example", "http://localhost:8080", "http://127.0.0.1:1", "http://[::1]:8080"] {
            check_url(ok).unwrap();
        }
        for no in ["http://forge.example", "http://forgust:8080", "http://localhost.evil.example", "http://127.0.0.1@evil.example"] {
            assert!(check_url(no).is_err(), "{no}");
        }
        assert!(check_url("ftp://localhost").is_err());
    }

    #[test]
    fn an_authority_is_written_as_checked() {
        let cert = CertificateDer::from(vec![7u8; 100]);
        assert_eq!(CertificateDer::from_pem_slice(to_pem(&cert).as_bytes()).unwrap(), cert);
    }
}
