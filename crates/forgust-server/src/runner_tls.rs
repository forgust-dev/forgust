//! TLS on the server's own port, beside plain http, for runners and their jobs
//! to reach Forgust encrypted without a reverse proxy. The two are told apart
//! by a connection's first byte: a TLS handshake's never starts a request.
//!
//! The certificate comes from an authority this instance makes on first start
//! (`<data_dir>/runner-ca.pem`), or from `server.runner_ca`. A runner's token carries the authority's
//! fingerprint, so the runner knows it from its first connection on. The
//! certificate itself lives in memory and is made again every month.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use axum::extract::connect_info::Connected;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, header};
use axum::middleware::Next;
use axum::response::Response;
use axum::serve::{IncomingStream, Listener};
use rcgen::{BasicConstraints, CertificateParams, DnType, ExtendedKeyUsagePurpose, IsCa, Issuer, KeyPair, KeyUsagePurpose};
use rustls::ServerConfig;
use rustls_pki_types::pem::PemObject;
use rustls_pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_rustls::TlsAcceptor;
use tokio_rustls::server::TlsStream;
use tokio_util::either::Either;

use crate::config::Config;
use crate::state::AppState;

const CA_FILE: &str = "runner-ca.pem";
const CERT_DAYS: i64 = 90;
const RENEW_EVERY: Duration = Duration::from_secs(30 * 86_400);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// The first byte of a TLS connection: a handshake record.
const TLS_HANDSHAKE: u8 = 0x16;

/// On a request that came over this server's own TLS.
#[derive(Debug, Clone, Copy)]
pub struct OverTls;

/// The instance's authority, which signs its port's certificates.
pub struct Authority {
    cert_pem: String,
    cert: CertificateDer<'static>,
    key_pem: String,
}

impl std::fmt::Debug for Authority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Authority").field("fingerprint", &self.fingerprint()).finish_non_exhaustive()
    }
}

impl Authority {
    /// The configuration's, else the data directory's.
    pub fn of(cfg: &Config) -> anyhow::Result<Self> {
        match cfg.server.runner_ca.trim() {
            "" => Self::load_or_create(&cfg.server.data_dir),
            pem => Self::parse(&format!("{}\n", pem.replace("\r\n", "\n"))).context("server.runner_ca"),
        }
    }

    /// The one of `data_dir`, made on first start.
    fn load_or_create(data_dir: &Path) -> anyhow::Result<Self> {
        let path = data_dir.join(CA_FILE);
        if !path.exists() {
            create(&path).with_context(|| format!("creating {}", path.display()))?;
        }
        Self::parse(&std::fs::read_to_string(&path)?).with_context(|| format!("reading {}", path.display()))
    }

    fn parse(pem: &str) -> anyhow::Result<Self> {
        const END: &str = "-----END CERTIFICATE-----\n";
        let at = pem.find(END).context("no certificate in it")? + END.len();
        let (cert_pem, key_pem) = pem.split_at(at);
        let cert = CertificateDer::from_pem_slice(cert_pem.as_bytes()).map_err(|e| anyhow::anyhow!("the certificate: {e}"))?;
        let key = KeyPair::from_pem(key_pem).context("the key")?;
        // the certificate holds its public half as it is
        anyhow::ensure!(cert.windows(key.public_key_raw().len()).any(|w| w == key.public_key_raw()), "the key is another certificate's");
        Ok(Self { cert_pem: cert_pem.to_owned(), cert, key_pem: key_pem.to_owned() })
    }

    /// Its certificate (public).
    pub fn pem(&self) -> &str {
        &self.cert_pem
    }

    pub fn fingerprint(&self) -> String {
        forgust_runner_protocol::auth::fingerprint(&self.cert)
    }

    /// A new certificate for `names` (hosts and IP addresses).
    fn server_config(&self, names: &[String]) -> anyhow::Result<ServerConfig> {
        let key = KeyPair::generate()?;
        let mut params = CertificateParams::new(names.to_vec())?;
        params.distinguished_name.push(DnType::CommonName, "Forgust");
        let now = time::OffsetDateTime::now_utc();
        // a day back: clocks differ
        params.not_before = now - time::Duration::days(1);
        params.not_after = now + time::Duration::days(CERT_DAYS);
        params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        params.use_authority_key_identifier_extension = true;
        let issuer = Issuer::from_ca_cert_der(&self.cert, KeyPair::from_pem(&self.key_pem)?)?;
        let cert = params.signed_by(&key, &issuer)?;
        let key = PrivateKeyDer::try_from(key.serialize_der()).map_err(|e| anyhow::anyhow!("{e}"))?;
        // the provider is named: the workspace has two, and no default. Its
        // key exchanges start with X25519MLKEM768; the classical ones stay for
        // the git and curl of jobs' images (a runner takes no other than the first).
        let mut cfg = ServerConfig::builder_with_provider(Arc::new(rustls::crypto::aws_lc_rs::default_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])?
            .with_no_client_auth()
            .with_single_cert(vec![cert.der().clone(), self.cert.clone()], key)?;
        cfg.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(cfg)
    }
}

/// Whole or not at all, and the first one wins: processes sharing the data
/// directory may start together.
fn create(path: &Path) -> anyhow::Result<()> {
    use std::io::Write;
    let key = KeyPair::generate()?;
    let mut params = CertificateParams::default();
    // named apart: two instances' authorities may be trusted by one host
    params.distinguished_name.push(DnType::CommonName, format!("Forgust runners {}", hex::encode(rand::random::<[u8; 4]>())));
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(30 * 365);
    params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
    params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
    let cert = params.self_signed(&key)?;
    let dir = path.parent().context("no directory")?;
    std::fs::create_dir_all(dir)?;
    // 0600, as tempfile makes them
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(cert.pem().replace("\r\n", "\n").as_bytes())?;
    tmp.write_all(key.serialize_pem().as_bytes())?;
    tmp.as_file().sync_all()?;
    match tmp.persist_noclobber(path) {
        Ok(_) => Ok(()),
        Err(e) if e.error.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(e.error.into()),
    }
}

/// Every name this server is reached at.
fn names(cfg: &Config) -> Vec<String> {
    let host = |u: &str| url::Url::parse(u).ok().and_then(|u| u.host_str().map(|h| h.trim_matches(['[', ']']).to_owned()));
    let mut out: Vec<String> = ["localhost", "127.0.0.1", "::1"].map(str::to_owned).to_vec();
    out.extend(host(&cfg.runner_tls_url()));
    out.extend(host(&cfg.server.external_url));
    out.extend(cfg.ci.runner_urls.iter().filter_map(|u| host(u)));
    out.sort();
    out.dedup();
    out
}

type Io = Either<TlsStream<TcpStream>, TcpStream>;

/// The server's port. Each connection is looked at, and its handshake done, on
/// a task of its own: a slow client holds up nobody.
pub struct Port {
    ready: mpsc::Receiver<(Io, SocketAddr)>,
    addr: SocketAddr,
}

impl Port {
    pub fn new(tcp: TcpListener, ca: Arc<Authority>, cfg: &Config) -> anyhow::Result<Self> {
        let addr = tcp.local_addr()?;
        let names = names(cfg);
        let current = Arc::new(RwLock::new(Arc::new(ca.server_config(&names).context("the runners' TLS certificate")?)));
        let (tx, ready) = mpsc::channel(64);
        let (renewed, closed) = (current.clone(), tx.clone());
        tokio::spawn(async move {
            loop {
                tokio::select! {
                    () = tokio::time::sleep(RENEW_EVERY) => {}
                    () = closed.closed() => return,
                }
                match ca.server_config(&names) {
                    Ok(c) => *renewed.write().unwrap_or_else(|e| e.into_inner()) = Arc::new(c),
                    Err(e) => tracing::error!(error = %e, "the runners' TLS certificate not renewed"),
                }
            }
        });
        tokio::spawn(async move {
            // axum's own: it goes on after an error, waiting when it must
            let mut tcp = tcp;
            loop {
                let (conn, peer) = tokio::select! {
                    c = Listener::accept(&mut tcp) => c,
                    () = tx.closed() => return,
                };
                // small answers in a row (to a runner, or of a page's requests) don't
                // wait for the acknowledgement of the one before
                if let Err(e) = conn.set_nodelay(true) {
                    tracing::debug!(error = %e, "TCP_NODELAY not set");
                }
                let (tx, current) = (tx.clone(), current.clone());
                tokio::spawn(async move {
                    let mut first = [0u8; 1];
                    let tls = match tokio::time::timeout(HANDSHAKE_TIMEOUT, conn.peek(&mut first)).await {
                        Ok(Ok(0) | Err(_)) => return,
                        Ok(Ok(_)) => first[0] == TLS_HANDSHAKE,
                        // opened ahead, by a browser or a proxy: left to http
                        Err(_) => false,
                    };
                    let io = if tls {
                        let acceptor = TlsAcceptor::from(current.read().unwrap_or_else(|e| e.into_inner()).clone());
                        match tokio::time::timeout(HANDSHAKE_TIMEOUT, acceptor.accept(conn)).await {
                            Ok(Ok(c)) => Either::Left(c),
                            Ok(Err(e)) => return tracing::debug!(%peer, error = %e, "TLS handshake"),
                            Err(_) => return tracing::debug!(%peer, "TLS handshake too slow"),
                        }
                    } else {
                        Either::Right(conn)
                    };
                    let _ = tx.send((io, peer)).await;
                });
            }
        });
        Ok(Self { ready, addr })
    }
}

impl Listener for Port {
    type Io = Io;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.ready.recv().await {
            Some(c) => c,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<SocketAddr> {
        Ok(self.addr)
    }
}

/// Who is at the other end, and whether over TLS, as `serve` gives it: [`mark`]
/// makes it the `ConnectInfo<SocketAddr>` the handlers read.
#[derive(Clone)]
pub struct Peer(SocketAddr, bool);

impl Connected<IncomingStream<'_, Port>> for Peer {
    fn connect_info(stream: IncomingStream<'_, Port>) -> Self {
        Peer(*stream.remote_addr(), matches!(stream.io(), Either::Left(_)))
    }
}

/// `app` as [`Port`] serves it.
pub fn app(app: Router, state: AppState) -> Router {
    app.layer(axum::middleware::from_fn_with_state(state, mark))
}

async fn mark(State(state): State<AppState>, ConnectInfo(Peer(peer, tls)): ConnectInfo<Peer>, mut req: Request, next: Next) -> Response {
    req.extensions_mut().insert(ConnectInfo(peer));
    if !tls {
        return next.run(req).await;
    }
    req.extensions_mut().insert(OverTls);
    let url = url_for(&state.cfg, &req);
    let mut res = next.run(req).await;
    // the registry's token service, here too: at a plain `external_url`, a
    // client would send its password in clear
    let external = &state.cfg.server.external_url;
    if url != *external
        && let Some(v) = res.headers().get(header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok())
        && let Some(rest) = v.strip_prefix(&format!("Bearer realm=\"{external}/"))
        && let Ok(v) = HeaderValue::from_str(&format!("Bearer realm=\"{url}/{rest}"))
    {
        res.headers_mut().insert(header::WWW_AUTHENTICATE, v);
    }
    res
}

/// The URL whoever sent `req` should send its next requests to, credentials in
/// them: `external_url`, but where it asked when that was over this server's
/// own TLS and `external_url` is plain http.
pub fn url_for(cfg: &Config, req: &Request) -> String {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok());
    match host.filter(|_| req.extensions().get::<OverTls>().is_some() && cfg.server.external_url.starts_with("http://")) {
        Some(host) => format!("https://{host}"),
        None => cfg.server.external_url.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_authority_is_made_once_and_kept_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let a = Authority::load_or_create(dir.path()).unwrap();
        create(&dir.path().join(CA_FILE)).unwrap();
        let b = Authority::load_or_create(dir.path()).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        assert!(!a.pem().contains("PRIVATE"));
        assert_eq!(std::fs::metadata(dir.path().join(CA_FILE)).unwrap().permissions().mode() & 0o777, 0o600);
        a.server_config(&["forge.example".into(), "10.0.0.1".into()]).unwrap();
    }

    #[test]
    fn the_configuration_may_hold_the_authority() {
        let (dir, elsewhere) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let a = Authority::load_or_create(dir.path()).unwrap();
        let mut cfg = Config::default();
        cfg.server.data_dir = elsewhere.path().into();
        // as an environment variable or a secret storage may give it
        cfg.server.runner_ca = std::fs::read_to_string(dir.path().join(CA_FILE)).unwrap().trim().replace('\n', "\r\n");
        let b = Authority::of(&cfg).unwrap();
        assert_eq!(a.fingerprint(), b.fingerprint());
        b.server_config(&["forge.example".into()]).unwrap();
        assert!(!elsewhere.path().join(CA_FILE).exists());

        cfg.server.runner_ca = format!("{}{}", a.pem(), KeyPair::generate().unwrap().serialize_pem());
        assert!(format!("{:#}", Authority::of(&cfg).unwrap_err()).contains("another certificate's"));
    }
}
