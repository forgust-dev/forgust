//! Wiring: build the state, the router and run the roles (ADR-0012).

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::Context;
use axum::Router;
use axum::extract::{MatchedPath, Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use forgust_storage::{LocalStorage, LocalStorageConfig};
use sqlx::Connection;
use sqlx::postgres::{PgConnectOptions, PgConnection, PgPoolOptions};
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::trace::TraceLayer;

use crate::auth::oidc::OidcClients;
use crate::blob::ObjectStoreBlobs;
use crate::config::Config;
use crate::error::ApiError;
use crate::events::InProcessBus;
use crate::jobs::GraphileQueue;
use crate::state::{AppState, HookConfig, Inner, RateLimiter, RepoLocks, ResponseCache};

/// The pool of the requests and the jobs: as many connections as a burst needs, given back to
/// the database within minutes of it (each holds caches of the schema and of its queries: some
/// megabytes, for as long as it lives). A connection idle a minute closes, but the pool takes the
/// one idle longest first, so a query now and then keeps them all in use: each lives five minutes
/// at most, and only as many as are in use at once are opened again.
pub async fn connect(cfg: &Config) -> anyhow::Result<sqlx::PgPool> {
    let pool = PgPoolOptions::new()
        .max_connections(cfg.database.max_connections)
        .acquire_timeout(Duration::from_secs(10))
        .idle_timeout(Duration::from_secs(60))
        .max_lifetime(Duration::from_secs(300));
    let options = match with_ca(&cfg.database.url, crate::tls::pem())? {
        Some(options) => options,
        None => cfg.database.url.parse().context("database.url")?,
    };
    let pool = match pool.connect_with(options.clone()).await {
        Ok(pool) => pool,
        // the pool tries again until its time is up, and keeps why to itself
        Err(sqlx::Error::PoolTimedOut) => return Err(why_unreachable(&options).await),
        Err(e) => return Err(e).with_context(|| unreachable_at(&options)),
    };
    // before migrations or anything else touches it
    supported_postgres(forgust_db::postgres_major(&pool).await?)?;
    Ok(pool)
}

fn unreachable_at(options: &PgConnectOptions) -> String {
    format!("cannot connect to PostgreSQL at {}:{} (database.url)", options.get_host(), options.get_port())
}

/// What one connection of its own says.
async fn why_unreachable(options: &PgConnectOptions) -> anyhow::Error {
    let why = match tokio::time::timeout(Duration::from_secs(5), PgConnection::connect_with(options)).await {
        Ok(Err(e)) => e.into(),
        Ok(Ok(_)) => anyhow::anyhow!("it answered only after 10 seconds"),
        Err(_) => anyhow::anyhow!("no answer"),
    };
    why.context(unreachable_at(options))
}

/// A PostgreSQL out of [`forgust_db::POSTGRES_MAJORS`] is refused: its migrations, queries and
/// backups are not tested there (the image's pg_dump refuses a newer server).
fn supported_postgres(major: i32) -> anyhow::Result<()> {
    let range = forgust_db::POSTGRES_MAJORS;
    anyhow::ensure!(
        range.contains(&major),
        "PostgreSQL {major} is not supported: Forgust runs on PostgreSQL {} to {}",
        range.start(),
        range.end()
    );
    Ok(())
}

/// The job worker's own pool, to the same database as `db`: four connections (one listens), for
/// its polling, its notifications and its heartbeat. On the pool of the requests, its polls, each
/// second, would use their connections in turn.
pub fn worker_pool(db: &sqlx::PgPool) -> sqlx::PgPool {
    let pool =
        PgPoolOptions::new().max_connections(4).acquire_timeout(Duration::from_secs(10)).connect_lazy_with((*db.connect_options()).clone());
    // closed with the requests' pool (a shutdown, a test's end): its connections, the
    // worker's LISTEN among them, would keep the database busy (a test's is never dropped)
    let (requests, worker) = (db.clone(), pool.clone());
    tokio::spawn(async move {
        requests.close_event().await;
        worker.close().await;
    });
    pool
}

/// The connection with `security.ca_file` trusted, unless the URL or
/// `PGSSLROOTCERT` already names the authorities to trust; `None` leaves the
/// URL as it is.
fn with_ca(url: &str, ca_pem: Option<Vec<u8>>) -> anyhow::Result<Option<sqlx::postgres::PgConnectOptions>> {
    let Some(pem) = ca_pem else { return Ok(None) };
    if names_root_cert(url) {
        return Ok(None);
    }
    Ok(Some(url.parse::<sqlx::postgres::PgConnectOptions>()?.ssl_root_cert_from_pem(pem)))
}

/// Whether a database URL, or the environment, already says which authorities to trust.
pub(crate) fn names_root_cert(url: &str) -> bool {
    std::env::var_os("PGSSLROOTCERT").is_some()
        || url::Url::parse(url).is_ok_and(|u| u.query_pairs().any(|(k, _)| k == "sslrootcert" || k == "ssl-root-cert" || k == "ssl-ca"))
}

pub async fn migrate(pool: &sqlx::PgPool) -> anyhow::Result<()> {
    forgust_db::migrate(pool).await?;
    crate::jobs::migrate(pool).await?;
    Ok(())
}

pub fn storage_for(cfg: &Config) -> Arc<LocalStorage> {
    let mut sc = LocalStorageConfig::new(cfg.repos_dir());
    sc.git_bin = cfg.storage.git_bin.clone();
    sc.catfile_pool_size = cfg.storage.catfile_pool_size;
    sc.max_processes = cfg.storage.max_git_processes;
    Arc::new(LocalStorage::new(sc))
}

pub async fn build_state(
    cfg: Config,
    pool: sqlx::PgPool,
    metrics: Option<metrics_exporter_prometheus::PrometheusHandle>,
) -> anyhow::Result<AppState> {
    crate::tls::init(&cfg)?;
    std::fs::create_dir_all(&cfg.server.data_dir)?;
    std::fs::create_dir_all(cfg.repos_dir())?;
    let run_dir = cfg.server.data_dir.join("run");
    std::fs::create_dir_all(&run_dir)?;
    let hooks_dir = cfg.server.data_dir.join("hooks");
    crate::hooks::install_hooks(&hooks_dir, cfg.server.hooks_exe.as_deref())?;
    check_git_version(&cfg.storage.git_bin)?;
    forgust_db::settings::seed_session_lifetime(&pool, cfg.security.session_ttl_hours).await?;
    let blobs = ObjectStoreBlobs::from_config(&cfg)?;
    let secret_storage = crate::secret_storage::SecretStorage::connect(&cfg.secret_storage).await?.map(Arc::new);
    let secrets = crate::services::data_keys::load(&cfg, &pool, secret_storage.as_deref()).await?;
    let images = cfg.security.image_proxy.then(|| crate::render::ImageProxy::new(secrets.clone(), &cfg.server.external_url));
    let oidc = OidcClients::new(cfg.oidc.clone())?;
    let storage = storage_for(&cfg);
    let runner_ca = Arc::new(crate::runner_tls::Authority::of(&cfg)?);
    if let Some(signer) = crate::services::commit_signing::Signer::new(&pool, secret_storage.as_ref()).await? {
        storage.sign_commits(Arc::new(signer));
    }
    let webauthn = match crate::auth::webauthn::build(&cfg) {
        Ok(w) => Some(Arc::new(w)),
        Err(why) => {
            tracing::warn!("security keys and passkeys are off: {why}");
            None
        }
    };
    let code_index =
        if cfg.code_search.enabled { Some(Arc::new(crate::code_search::CodeIndex::open(&cfg.code_index_dir())?)) } else { None };
    let mailer: Arc<dyn crate::services::notify::Mailer> = if !cfg.email.enabled() {
        Arc::new(crate::services::notify::NoMailer)
    } else if cfg.email.smtp_url == "memory:" {
        Arc::new(crate::services::notify::MemoryMailer::default())
    } else {
        Arc::new(crate::services::notify::SmtpMailer::new(&cfg.email.smtp_url, &cfg.email.from)?)
    };
    let ci_signer = crate::ci::oidc::Signer::new(&pool, secret_storage.as_deref()).await?;
    Ok(AppState(Arc::new(Inner {
        db: pool,
        process: crate::crypto::random_urlsafe(12),
        secret_storage,
        storage,
        blobs: Arc::new(blobs),
        events: Arc::new(InProcessBus::new(1024)),
        jobs: Arc::new(GraphileQueue),
        cache: ResponseCache::new(cfg.limits.cache_bytes),
        smart_view_maps: crate::state::smart_view_maps(),
        smart_view_lines: crate::state::smart_view_lines(),
        secrets,
        repo_locks: RepoLocks::default(),
        import_asks: Default::default(),
        hooks: HookConfig { hooks_dir, socket: socket_path(&run_dir), secret: crate::crypto::random_urlsafe(32) },
        metrics,
        highlighter: crate::render::Highlighter::new(),
        code_index,
        images,
        oidc,
        webauthn,
        mailer,
        setup_token: Mutex::new(None),
        login_limiter: RateLimiter::new(10, Duration::from_secs(60)),
        login_failures: RateLimiter::new(20, Duration::from_secs(600)),
        totp_failures: RateLimiter::new(5, Duration::from_secs(600)),
        login_ip_failures: RateLimiter::new(100, Duration::from_secs(600)),
        ci_signer,
        http_signature_keys: Default::default(),
        anon_heavy_reads: RateLimiter::new(cfg.limits.anonymous_heavy_reads_per_minute, Duration::from_secs(60)),
        audit_throttle: crate::state::AuditThrottle::new(Duration::from_secs(60)),
        forgust_runners: Default::default(),
        runner_ca,
        stopping: Default::default(),
        cfg,
    })))
}

/// git >= 2.54.1 is required: `last-modified` with `-z` and `--max-depth`
/// (2.54), and the fixes of October 2026's CVEs, `merge-tree`'s overflow
/// (CVE-2026-105437) among them. The image ships its own.
const MIN_GIT: (u32, u32, u32) = (2, 54, 1);

pub fn check_git_version(git: &std::path::Path) -> anyhow::Result<()> {
    let out = std::process::Command::new(git).arg("--version").output()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let ver = text.split_whitespace().nth(2).unwrap_or("");
    let (major, minor, patch) = MIN_GIT;
    anyhow::ensure!(git_version(ver) >= MIN_GIT, "git {ver} is too old: Forgust needs git {major}.{minor}.{patch} or newer");
    Ok(())
}

/// `2.47.3`, `2.98.0-rc1` or `2.50.1.windows.1` as numbers; 0 for what isn't one.
fn git_version(ver: &str) -> (u32, u32, u32) {
    let mut it = ver.split(['.', '-']).map(|x| x.parse::<u32>().unwrap_or(0));
    let mut next = || it.next().unwrap_or(0);
    (next(), next(), next())
}

/// Unix socket paths are limited to ~108 bytes; fall back to a short path in the
/// system temp dir (unique per data dir) when the data dir is deep.
fn socket_path(run_dir: &std::path::Path) -> std::path::PathBuf {
    let p = run_dir.join("internal.sock");
    if p.as_os_str().len() < 100 {
        return p;
    }
    use sha2::Digest;
    let h = hex::encode(sha2::Sha256::digest(run_dir.as_os_str().as_encoded_bytes()));
    std::env::temp_dir().join(format!("forgust-{}.sock", &h[..16]))
}

async fn health(State(state): State<AppState>) -> Response {
    match sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&state.db).await {
        Ok(_) => (StatusCode::OK, axum::Json(serde_json::json!({ "status": "ok" }))).into_response(),
        Err(e) => {
            // the reason goes to the log, not to whoever asks (it can name hosts and users)
            tracing::error!(error = %e, "health check: database unreachable");
            (StatusCode::SERVICE_UNAVAILABLE, axum::Json(serde_json::json!({ "status": "error", "database": "unreachable" })))
                .into_response()
        }
    }
}

/// `/metrics`: with `telemetry.metrics_token`, to whoever sends it. Without
/// one, only on an instance of this machine (`external_url` on localhost), to
/// a scraper on this host or a private network that connects directly: not
/// through a reverse proxy (one of `server.trusted_proxies`, or one that says
/// whom it forwards), which may not say so.
async fn metrics_endpoint(
    State(state): State<AppState>,
    axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<std::net::SocketAddr>,
    headers: axum::http::HeaderMap,
) -> Response {
    let want = &state.cfg.telemetry.metrics_token;
    if !want.is_empty() {
        let given = headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer "));
        if !given.is_some_and(|g| crate::crypto::eq_ct(g, want)) {
            return StatusCode::UNAUTHORIZED.into_response();
        }
    } else {
        let peer = peer.ip().to_canonical();
        let proxy = state.cfg.server.trusted_proxies.iter().any(|n| n.contains(&peer)) || crate::auth::forwarded(&headers);
        if !state.cfg.is_local() || proxy || !crate::auth::private_peer(peer) {
            return (StatusCode::FORBIDDEN, "set telemetry.metrics_token to read /metrics\n").into_response();
        }
    }
    match &state.metrics {
        Some(h) => {
            let mut text = h.render();
            // the projects that export their analytics (worked out by a scheduled job)
            match forgust_db::project_metrics::all(&state.db).await {
                Ok(rows) => text.push_str(&crate::services::project_metrics::render(&rows)),
                Err(e) => tracing::warn!(error = %e, "project metrics not read"),
            }
            ([(axum::http::header::CONTENT_TYPE, "text/plain; version=0.0.4")], text).into_response()
        }
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// Headers every response gets unless it set its own: no MIME sniffing, no
/// framing, no referrer to other sites, a locked-down CSP for anything that is
/// not the web app (API JSON, downloads), and HSTS behind https.
async fn security_headers(State(state): State<AppState>, req: Request, next: Next) -> Response {
    use axum::http::HeaderValue;
    use axum::http::header::*;
    let mut resp = next.run(req).await;
    let h = resp.headers_mut();
    h.entry(X_CONTENT_TYPE_OPTIONS).or_insert(HeaderValue::from_static("nosniff"));
    h.entry(X_FRAME_OPTIONS).or_insert(HeaderValue::from_static("DENY"));
    h.entry(REFERRER_POLICY).or_insert(HeaderValue::from_static("strict-origin-when-cross-origin"));
    h.entry(CONTENT_SECURITY_POLICY).or_insert(HeaderValue::from_static("default-src 'none'; frame-ancestors 'none'; sandbox"));
    if state.cfg.server.external_url.starts_with("https://") {
        h.entry(STRICT_TRANSPORT_SECURITY).or_insert(HeaderValue::from_static("max-age=31536000"));
    }
    resp
}

/// Request duration histogram by route (the speed targets are measured on these).
async fn track(req: Request, next: Next) -> Response {
    let route = req.extensions().get::<MatchedPath>().map(|m| m.as_str().to_string()).unwrap_or_else(|| "fallback".into());
    let method = req.method().to_string();
    let start = Instant::now();
    let resp = next.run(req).await;
    metrics::histogram!("forgust_http_request_duration_seconds", "route" => route, "method" => method, "status" => resp.status().as_u16().to_string())
        .record(start.elapsed().as_secs_f64());
    resp
}

/// A request whose handler panicked: a 500 like any other, rather than a dropped connection.
fn panicked(payload: Box<dyn std::any::Any + Send>) -> Response {
    let said = payload.downcast_ref::<String>().map(String::as_str).or(payload.downcast_ref::<&str>().copied());
    ApiError::Internal(anyhow::anyhow!("panicked: {}", said.unwrap_or("no message"))).into_response()
}

pub fn router(state: AppState) -> Router {
    let api = crate::api::router().layer(CompressionLayer::new());
    Router::new()
        .route("/health", get(health))
        .route("/metrics", get(metrics_endpoint))
        .nest("/api/v1", api)
        .nest("/api/v4", crate::v4::router())
        // the little of GitHub's API that jobs' actions find here
        .merge(crate::github_api::router())
        // Forgust runners: their own protocol
        .nest("/api/runner/v1", crate::ci::forgust_runner::router())
        // container registry: /v2/ and its token endpoint (ADR-0022)
        .merge(crate::registry::router())
        // OIDC discovery for CI id_tokens
        .merge(crate::ci::oidc::router())
        // the public keys of webhooks' signatures
        .merge(crate::services::message_signatures::router())
        // the MCP server and its OAuth sign-in (ADR-0025)
        .merge(crate::oauth::router())
        .route("/-/schemas/workflow.json", get(crate::web::workflow_schema))
        .fallback(crate::web::fallback)
        .layer(middleware::from_fn_with_state(state.clone(), security_headers))
        // Pages sites (their own hosts, their own headers): before anything else
        .layer(middleware::from_fn_with_state(state.clone(), crate::pages::by_host))
        .layer(CatchPanicLayer::custom(panicked))
        .layer(middleware::from_fn(track))
        .layer(middleware::from_fn_with_state(state.clone(), crate::auth::authz::read_or_write))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(tower_http::trace::DefaultMakeSpan::new().level(tracing::Level::INFO))
                .on_response(tower_http::trace::DefaultOnResponse::new().level(tracing::Level::DEBUG)),
        )
        .with_state(state)
}

/// When there is no user yet, print a one-time link to create the first admin.
pub async fn prepare_setup(state: &AppState) -> anyhow::Result<()> {
    if forgust_db::users::count_humans(&state.db).await? == 0 {
        let token = crate::crypto::random_urlsafe(24);
        tracing::warn!("no users yet: create the first administrator at {}/setup?token={token}", state.cfg.server.external_url);
        *state.setup_token.lock().unwrap() = Some(token);
    }
    Ok(())
}

pub struct Running {
    pub http: tokio::task::JoinHandle<()>,
    pub addr: std::net::SocketAddr,
    pub ssh_addr: Option<std::net::SocketAddr>,
}

/// Start the roles this process runs. Returns once listeners are bound.
pub async fn start(state: AppState) -> anyhow::Result<Running> {
    // its ports first: a server that cannot have them starts nothing, above all no worker that
    // would take jobs
    let listener = tokio::net::TcpListener::bind(&state.cfg.server.listen).await?;
    let ssh = if state.cfg.has_role("api") && !state.cfg.server.ssh_listen.is_empty() {
        Some(tokio::net::TcpListener::bind(&state.cfg.server.ssh_listen).await?)
    } else {
        None
    };
    crate::state::spawn_cache_invalidator(state.clone());
    if state.cfg.has_role("worker") {
        crate::jobs::start_worker(state.clone(), 8).await?;
    }
    // throttled audit events: the counts of bursts that stopped
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            tick.tick().await;
            // in a task of its own: a panic there does not end this loop
            let s = s.clone();
            if let Err(e) = tokio::spawn(async move { crate::services::flush_held_audit(&s).await }).await {
                tracing::error!(error = %e, "throttled audit events: will be tried again");
            }
        }
    });
    // The secret storage: its token renewed, a new data key taken into use
    let s = state.clone();
    tokio::spawn(async move {
        let mut tick = tokio::time::interval(crate::services::data_keys::TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tick.tick().await;
            if s.db.is_closed() {
                return;
            }
            // in a task of its own: a panic there does not end this loop
            let s = s.clone();
            let done = tokio::spawn(async move { crate::services::data_keys::tick(&s).await }).await;
            if let Err(e) = done.map_err(anyhow::Error::from).flatten() {
                tracing::warn!(error = format!("{e:#}"), "data keys: will be tried again");
            }
        }
    });
    // internal API for git hooks (Unix socket)
    let sock = state.hooks.socket.clone();
    let _ = std::fs::remove_file(&sock);
    let unix = tokio::net::UnixListener::bind(&sock)?;
    let internal = crate::hooks::internal_router(state.clone());
    tokio::spawn(async move {
        if let Err(e) = axum::serve(unix, internal).await {
            tracing::error!(error = %e, "internal API stopped");
        }
    });

    let mut ssh_addr = None;
    if let Some(ssh) = ssh {
        ssh_addr = Some(ssh.local_addr()?);
        let s = state.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::ssh::serve(s, ssh).await {
                tracing::error!(error = %e, "SSH server stopped");
            }
        });
    }
    prepare_setup(&state).await?;
    let addr = listener.local_addr()?;
    tracing::info!(%addr, url = %state.cfg.server.external_url, "HTTP listening");
    let stopping = state.stopping.clone();
    let (url, fingerprint) = (state.cfg.runner_tls_url(), state.runner_ca.fingerprint());
    tracing::info!(%url, %fingerprint, "TLS for runners, on the same port");
    for u in state.cfg.ci.runner_urls.iter().filter(|u| u.starts_with("http://")) {
        if !url::Url::parse(u).is_ok_and(|u| crate::oauth::is_loopback(&u)) {
            tracing::warn!(url = %u, "ci.runner_urls: runners are refused at a plain http URL; this server's port speaks https too");
        }
    }
    let listener = crate::runner_tls::Port::new(listener, state.runner_ca.clone(), &state.cfg)?;
    let app = crate::runner_tls::app(router(state.clone()), state);
    let http = tokio::spawn(async move {
        let shutdown = async move {
            let ctrl_c = tokio::signal::ctrl_c();
            let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).expect("signal handler");
            tokio::select! { _ = ctrl_c => {}, _ = term.recv() => {}, _ = stopping.cancelled() => {} }
            tracing::info!("shutting down");
            stopping.cancel();
        };
        if let Err(e) = axum::serve(listener, app.into_make_service_with_connect_info::<crate::runner_tls::Peer>())
            .with_graceful_shutdown(shutdown)
            .await
        {
            tracing::error!(error = %e, "HTTP server stopped");
        }
    });
    Ok(Running { http, addr, ssh_addr })
}

#[cfg(test)]
mod tls_tests {
    use super::*;

    #[test]
    fn the_database_trusts_ca_file_unless_it_names_its_own() {
        let pem = || Some(b"-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----\n".to_vec());
        assert!(with_ca("postgres://u:p@db/forgust?sslmode=verify-full", None).unwrap().is_none());
        assert!(with_ca("postgres://u:p@db/forgust?sslmode=verify-full", pem()).unwrap().is_some());
        assert!(with_ca("postgres://u:p@db/forgust?sslmode=verify-full&sslrootcert=/etc/db-ca.pem", pem()).unwrap().is_none());
    }
}

#[cfg(test)]
mod postgres_tests {
    #[test]
    fn only_the_supported_majors_run() {
        for major in [17, 18, 19] {
            assert!(super::supported_postgres(major).is_ok(), "{major}");
        }
        for major in [16, 20] {
            let e = super::supported_postgres(major).unwrap_err().to_string();
            assert_eq!(e, format!("PostgreSQL {major} is not supported: Forgust runs on PostgreSQL 17 to 19"));
        }
    }

    #[test]
    fn git_versions_are_compared_to_the_patch() {
        for old in ["2.39.5", "2.47.3", "2.54.0", "1.9", ""] {
            assert!(super::git_version(old) < super::MIN_GIT, "{old}");
        }
        for ok in ["2.54.1", "2.55.0", "2.56.1.windows.2", "2.98.0-rc1", "3.0.0"] {
            assert!(super::git_version(ok) >= super::MIN_GIT, "{ok}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn an_unreachable_database_says_where_and_why() {
        // a port nobody listens on: taken, then given back
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let options: PgConnectOptions = format!("postgres://forgust:hunter2@127.0.0.1:{port}/forgust").parse().unwrap();
        let said = format!("{:#}", why_unreachable(&options).await);
        assert!(said.contains(&format!("127.0.0.1:{port}")) && said.contains("refused") && !said.contains("hunter2"), "{said}");
    }

    #[tokio::test]
    async fn a_panic_is_a_500_that_does_not_say_why() {
        use tower::ServiceExt;
        async fn overflows() -> String {
            let most = std::hint::black_box(u32::MAX);
            (most + 1).to_string()
        }
        let app = Router::new().route("/", get(overflows)).layer(CatchPanicLayer::custom(panicked));
        let resp = app.oneshot(Request::new(axum::body::Body::empty())).await.unwrap();
        assert_eq!(resp.status(), 500);
        let body = axum::body::to_bytes(resp.into_body(), 1024).await.unwrap();
        assert_eq!(&body[..], br#"{"error":"internal","message":"internal error"}"#);
    }

    #[test]
    fn a_bad_sender_is_named() {
        let Err(e) = crate::services::notify::SmtpMailer::new("smtp://localhost", "not an address") else { panic!("taken") };
        assert!(e.to_string().contains("email.from (not an address)"), "{e}");
    }
}
