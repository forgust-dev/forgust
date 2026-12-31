//! The certificate authorities of `security.ca_file`: trusted, on top of the
//! usual ones, by every TLS connection the server opens.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use anyhow::Context;
use base64::Engine;
use rustls_pki_types::CertificateDer;
use rustls_pki_types::pem::PemObject;

use crate::config::Config;

struct Extra {
    certs: Vec<CertificateDer<'static>>,
    bundle: PathBuf,
}

static EXTRA: OnceLock<Option<Extra>> = OnceLock::new();
static BUNDLE: OnceLock<PathBuf> = OnceLock::new();

/// Read `security.ca_file`, once per process (later calls keep the first). Before
/// any client is built: one built earlier would not know these authorities.
pub fn init(cfg: &Config) -> anyhow::Result<()> {
    set_provider();
    if EXTRA.get().is_some() {
        return Ok(());
    }
    let file = &cfg.security.ca_file;
    if file.as_os_str().is_empty() {
        let _ = EXTRA.set(None);
        return Ok(());
    }
    let certs = parse(&std::fs::read(file).with_context(|| format!("security.ca_file: reading {}", file.display()))?)
        .with_context(|| format!("security.ca_file: {}", file.display()))?;
    // a certificate rustls refuses would otherwise fail every request, later
    with(reqwest::Client::builder(), &certs).build().with_context(|| format!("security.ca_file: {}", file.display()))?;
    // absolute: git reads it from inside a repository
    let bundle = std::path::absolute(cfg.server.data_dir.join("run").join("ca-bundle.pem"))?;
    let _ = EXTRA.set(Some(Extra { certs, bundle }));
    Ok(())
}

/// aws-lc, which has post-quantum key exchange, for the TLS that names no provider. Without a
/// default, rustls panics there (Postgres' `sslmode=verify-ca`) if a dependency brings ring too.
fn set_provider() {
    // an error: it is set already
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

fn parse(pem: &[u8]) -> anyhow::Result<Vec<CertificateDer<'static>>> {
    let certs = CertificateDer::pem_slice_iter(pem).collect::<Result<Vec<_>, _>>().map_err(|e| anyhow::anyhow!("not PEM: {e}"))?;
    anyhow::ensure!(!certs.is_empty(), "no certificate (PEM) in it");
    Ok(certs)
}

/// The extra authorities; none without `security.ca_file`.
pub fn certs() -> &'static [CertificateDer<'static>] {
    EXTRA.get().and_then(Option::as_ref).map(|e| e.certs.as_slice()).unwrap_or_default()
}

fn with(builder: reqwest::ClientBuilder, certs: &[CertificateDer<'_>]) -> reqwest::ClientBuilder {
    builder.tls_certs_merge(certs.iter().filter_map(|c| reqwest::Certificate::from_der(c).ok()))
}

/// What every HTTP client of the server starts from, in place of
/// `reqwest::Client::builder()`.
pub fn http_client() -> reqwest::ClientBuilder {
    with(reqwest::Client::builder(), certs())
}

/// The extra authorities as PEM; `None` without `security.ca_file`.
pub fn pem() -> Option<Vec<u8>> {
    let certs = certs();
    (!certs.is_empty()).then(|| to_pem(certs).into_bytes())
}

/// A file holding the system's authorities and the extra ones, for programs that
/// take one file in place of their defaults (git, pg_dump); `None` without
/// `security.ca_file`.
pub fn bundle_file() -> anyhow::Result<Option<&'static Path>> {
    let Some(extra) = EXTRA.get().and_then(Option::as_ref) else { return Ok(None) };
    if let Some(path) = BUNDLE.get() {
        return Ok(Some(path));
    }
    let mut pem = to_pem(&rustls_native_certs::load_native_certs().certs);
    pem.push_str(&to_pem(&extra.certs));
    let dir = extra.bundle.parent().context("security.ca_file: no directory for the bundle")?;
    std::fs::create_dir_all(dir)?;
    // written aside then renamed: another process of this instance may be reading it
    let tmp = extra.bundle.with_extension(format!("pem.{}", std::process::id()));
    std::fs::write(&tmp, pem)?;
    std::fs::rename(&tmp, &extra.bundle)?;
    Ok(Some(BUNDLE.get_or_init(|| extra.bundle.clone())))
}

fn to_pem(certs: &[CertificateDer<'_>]) -> String {
    let mut out = String::new();
    for cert in certs {
        out.push_str("-----BEGIN CERTIFICATE-----\n");
        let b64 = base64::engine::general_purpose::STANDARD.encode(cert);
        for line in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).unwrap_or_default());
            out.push('\n');
        }
        out.push_str("-----END CERTIFICATE-----\n");
    }
    out
}

/// A self-signed authority, for tests.
#[cfg(test)]
pub(crate) fn test_ca() -> Vec<CertificateDer<'static>> {
    parse(
        b"-----BEGIN CERTIFICATE-----\n\
MIIBizCCATGgAwIBAgIUbJK4hqgtSFpElhjOtgBG88KCa4wwCgYIKoZIzj0EAwIw\n\
GjEYMBYGA1UEAwwPRm9yZ3VzdCB0ZXN0IENBMCAXDTI2MTExNTEzNTkxNloYDzIx\n\
MjYxMDIyMTM1OTE2WjAaMRgwFgYDVQQDDA9Gb3JndXN0IHRlc3QgQ0EwWTATBgcq\n\
hkjOPQIBBggqhkjOPQMBBwNCAATkNJdZ1mM+xBluvr4Dm6UioU2a3NoOnW7Kb4F2\n\
kwN264vw90XRJ5kd+xZAL/IEdDY88uGi8tQfLF2fP633+0eFo1MwUTAdBgNVHQ4E\n\
FgQUQGM1amv0C0NG13w2MmlufVuhLcAwHwYDVR0jBBgwFoAUQGM1amv0C0NG13w2\n\
MmlufVuhLcAwDwYDVR0TAQH/BAUwAwEB/zAKBggqhkjOPQQDAgNIADBFAiAJQ2Jl\n\
Ms2v7WUFZhUGeXZLNk219frEm8HpefVAYJF5hAIhAOVTbOY4w6eOUjjNPESxyMYS\n\
1GYybHk8dI4Z3h6XZaT8\n\
-----END CERTIFICATE-----\n",
    )
    .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pem_round_trip() {
        let certs = vec![CertificateDer::from(vec![1u8; 100]), CertificateDer::from(vec![2u8; 7])];
        assert_eq!(parse(to_pem(&certs).as_bytes()).unwrap(), certs);
    }

    #[test]
    fn clients_accept_the_authorities() {
        assert!(with(reqwest::Client::builder(), &test_ca()).build().is_ok());
        assert!(with(reqwest::Client::builder(), &[CertificateDer::from(vec![1u8; 100])]).build().is_err());
    }

    #[test]
    fn a_file_without_certificates_is_refused() {
        assert!(parse(b"").is_err());
        assert!(parse(b"-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----\n").is_err());
    }
}

/// The connections whose TLS other crates make, to a server that takes no key
/// exchange but the post-quantum one.
#[cfg(test)]
mod post_quantum_tests {
    use std::sync::Arc;
    use std::time::Duration;

    use rustls_pki_types::PrivateKeyDer;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::task::JoinHandle;

    /// Its port, its certificate (for `localhost`), and how the first handshake went. Postgres'
    /// clients ask for TLS first.
    async fn server(postgres: bool) -> (u16, rcgen::Certificate, JoinHandle<std::io::Result<()>>) {
        let key = rcgen::KeyPair::generate().unwrap();
        let cert = rcgen::CertificateParams::new(vec!["localhost".to_string()]).unwrap().self_signed(&key).unwrap();
        let provider = rustls::crypto::CryptoProvider {
            kx_groups: vec![rustls::crypto::aws_lc_rs::kx_group::X25519MLKEM768],
            ..rustls::crypto::aws_lc_rs::default_provider()
        };
        let config = rustls::ServerConfig::builder_with_provider(Arc::new(provider))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone()], PrivateKeyDer::try_from(key.serialize_der()).unwrap())
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let handshake = tokio::spawn(async move {
            let (mut tcp, _) = listener.accept().await?;
            if postgres {
                tcp.read_exact(&mut [0; 8]).await?;
                tcp.write_all(b"S").await?;
            }
            tokio_rustls::TlsAcceptor::from(Arc::new(config)).accept(tcp).await.map(drop)
        });
        (port, cert, handshake)
    }

    async fn done(handshake: JoinHandle<std::io::Result<()>>) {
        tokio::time::timeout(Duration::from_secs(10), handshake).await.unwrap().unwrap().unwrap();
    }

    #[tokio::test]
    async fn the_database() {
        use sqlx::Connection;
        super::set_provider();
        for mode in ["require", "verify-ca", "verify-full"] {
            let (port, cert, handshake) = server(true).await;
            let url = format!("postgres://forgust@localhost:{port}/forgust?sslmode={mode}");
            let options = url.parse::<sqlx::postgres::PgConnectOptions>().unwrap().ssl_root_cert_from_pem(cert.pem().into_bytes());
            // the server leaves once the handshake is over
            assert!(sqlx::PgConnection::connect_with(&options).await.is_err());
            done(handshake).await;
        }
    }

    #[tokio::test]
    async fn the_mail_server() {
        use lettre::transport::smtp::client::{Certificate, Tls, TlsParameters};
        type Smtp = lettre::AsyncSmtpTransport<lettre::Tokio1Executor>;
        let (port, cert, handshake) = server(false).await;
        let trusted = Certificate::from_der(cert.der().to_vec()).unwrap();
        let tls = TlsParameters::builder("localhost".into()).add_root_certificate(trusted).build().unwrap();
        let smtp: Smtp = Smtp::builder_dangerous("localhost").port(port).tls(Tls::Wrapper(tls)).build();
        assert!(smtp.test_connection().await.is_err());
        done(handshake).await;
    }
}
