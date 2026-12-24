//! Principals and request authentication (ADR-0015).

pub mod authz;
pub mod oidc;
pub mod session;
pub mod webauthn;

use axum::extract::FromRequestParts;
use axum::http::request::Parts;
use axum_extra::extract::CookieJar;
use forgust_db::tokens::DeployToken;
use forgust_db::users::User;

use crate::crypto;
use crate::error::ApiError;
use crate::state::AppState;

/// The session cookie over plain http (development, a LAN demo).
pub const SESSION_COOKIE: &str = "forgust_session";
/// Over https: `__Host-` makes browsers refuse it unless it is Secure, set by
/// this host, for `/`, without a Domain, so a sibling subdomain (a Pages site,
/// say) can neither plant nor replace it.
pub const SECURE_SESSION_COOKIE: &str = "__Host-forgust_session";

/// The session cookie's name for this instance.
pub fn session_cookie_name(cfg: &crate::config::Config) -> &'static str {
    if cfg.secure_cookies() { SECURE_SESSION_COOKIE } else { SESSION_COOKIE }
}

/// The request's session cookie value, if any (only the name this instance uses).
pub fn session_cookie<'a>(cfg: &crate::config::Config, jar: &'a CookieJar) -> Option<&'a str> {
    jar.get(session_cookie_name(cfg)).map(|c| c.value())
}
pub const CSRF_HEADER: &str = "x-csrf-token";

/// Who is making the request.
/// The scope an impersonation session carries: `impersonated_by:<admin id>`.
pub const IMPERSONATED_BY: &str = "impersonated_by:";

#[derive(Debug, Clone)]
pub enum Principal {
    Anonymous,
    /// A human or bot user. `scopes` is None for browser sessions (full access).
    User {
        user: User,
        scopes: Option<Vec<String>>,
    },
    /// An SSH deploy key (git over SSH only).
    DeployKey {
        key_id: i64,
    },
    DeployToken {
        token: DeployToken,
    },
    /// A CI job token: acts for the triggering user, limited to its project.
    Job {
        token_id: i64,
        project_id: i64,
        user: User,
        /// Its pipeline is protected: only such a job touches protected tags.
        protected: bool,
    },
}

impl Principal {
    /// `user` acting through what a repository says (a pipeline's includes,
    /// triggers and artifacts from other projects): with their memberships
    /// alone, never an administrator's powers over every project.
    pub fn member(user: User) -> Self {
        Principal::User { user, scopes: Some(vec!["api".to_string()]) }
    }

    pub fn user(&self) -> Option<&User> {
        match self {
            Principal::User { user, .. } | Principal::Job { user, .. } => Some(user),
            _ => None,
        }
    }

    /// A signed-in human or bot user acting directly (not through a job).
    pub fn direct_user(&self) -> Option<&User> {
        match self {
            Principal::User { user, .. } => Some(user),
            _ => None,
        }
    }

    /// Sees internal projects: a signed-in person, not an external user or a bot.
    pub fn sees_internal(&self) -> bool {
        self.direct_user().is_some_and(|u| !u.is_bot() && !u.is_external)
    }

    /// Who is searching, for the rules `forgust_db::search` applies in SQL.
    pub fn search_viewer(&self) -> forgust_db::search::Viewer {
        forgust_db::search::Viewer { user_id: self.direct_user().map(|u| u.id), admin: self.is_admin(), internal: self.sees_internal() }
    }

    /// An administrator's powers over every project, group and user: from a
    /// browser session, or a token made for it (`admin_mode`), as for the admin
    /// API. A token with another scope (an `api` PAT, an MCP client) and a CI
    /// job act with the administrator's memberships only.
    pub fn is_admin(&self) -> bool {
        self.direct_user().is_some_and(|u| u.is_admin) && self.has_scope("admin_mode")
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Principal::Anonymous => "anonymous",
            Principal::User { user, .. } => user_kind(user),
            Principal::DeployKey { .. } => "deploy_key",
            Principal::DeployToken { .. } => "deploy_token",
            Principal::Job { .. } => "job",
        }
    }

    pub fn id(&self) -> Option<i64> {
        match self {
            Principal::Anonymous => None,
            Principal::User { user, .. } => Some(user.id),
            Principal::DeployKey { key_id } => Some(*key_id),
            Principal::DeployToken { token } => Some(token.id),
            Principal::Job { token_id, .. } => Some(*token_id),
        }
    }

    /// Refuse what hands out lasting access (keys, tokens, runners) to an
    /// administrator signed in as someone else.
    /// Credentials that outlive the request (deploy keys and tokens, runners)
    /// are made from the person's own browser session: not by a token (a
    /// leaked or short-lived one would leave a lasting way in), not by an
    /// administrator signed in as them.
    pub fn may_mint_credentials(&self) -> Result<(), ApiError> {
        if self.impersonator().is_some() {
            return Err(ApiError::forbidden("not while signed in as someone else: credentials stay theirs to create"));
        }
        if !matches!(self, Principal::User { scopes: None, .. }) {
            return Err(ApiError::forbidden("credentials can only be created from a signed-in browser session, not with a token"));
        }
        Ok(())
    }

    /// The administrator signed in as this user, if any.
    pub fn impersonator(&self) -> Option<i64> {
        match self {
            Principal::User { scopes: Some(s), .. } => s.iter().find_map(|x| x.strip_prefix(IMPERSONATED_BY)?.parse().ok()),
            _ => None,
        }
    }

    pub fn has_scope(&self, scope: &str) -> bool {
        match self {
            Principal::User { scopes: None, .. } => true,
            Principal::User { scopes: Some(s), .. } => {
                s.iter().any(|x| x == scope || (x == "api" && !matches!(scope, "sudo" | "admin_mode")))
            }
            Principal::DeployToken { token } => token.scopes.iter().any(|x| x == scope),
            _ => false,
        }
    }

    /// Serialized for git hooks: `kind:id`.
    /// A token's user is marked (`kind:id:token`): the hook then knows it acts
    /// without an administrator's powers.
    pub fn encode(&self) -> String {
        match self {
            Principal::User { scopes: Some(_), .. } if !self.has_scope("admin_mode") => {
                format!("{}:{}:token", self.kind(), self.id().unwrap_or(0))
            }
            _ => format!("{}:{}", self.kind(), self.id().unwrap_or(0)),
        }
    }
}

/// Resolve a token presented as a password or bearer token.
pub async fn principal_from_token(state: &AppState, token: &str) -> Result<Option<Principal>, ApiError> {
    Ok(match resolve_token(state, token).await? {
        Resolved::Live(p, _) => Some(p),
        Resolved::Refused(_) | Resolved::Unknown => None,
    })
}

/// What a presented token turned out to be.
#[expect(clippy::large_enum_variant)] // one per request, matched at once
pub(crate) enum Resolved {
    /// It works; a personal access token comes with its row, as it was before
    /// this use was recorded.
    Live(Principal, Option<forgust_db::tokens::AccessToken>),
    /// A personal access token of an active account, revoked or expired: its
    /// holder knows it was real, so the 401 may say why ([`Refusal::reason`]).
    Refused(Refusal),
    /// Never issued, deleted, of a blocked account: nothing to say.
    Unknown,
}

pub(crate) struct Refusal {
    token_id: i64,
    user_id: i64,
    revoked: bool,
}

impl Refusal {
    /// Why, for the 401 (`token revoked`, `token expired`), recorded against the
    /// token's owner (throttled): a revoked token still in use may have leaked.
    pub(crate) async fn reason(&self, state: &AppState, ip: Option<&str>) -> &'static str {
        let (reason, message) = if self.revoked { ("revoked", "token revoked") } else { ("expired", "token expired") };
        let details = serde_json::json!({ "reason": reason, "token_id": self.token_id });
        crate::services::audit_throttled(state, &Principal::Anonymous, "token_refused", Some(("user", self.user_id)), details, ip).await;
        message
    }
}

pub(crate) async fn resolve_token(state: &AppState, token: &str) -> Result<Resolved, ApiError> {
    let resolved = find_token(state, token).await?;
    if let Resolved::Live(p, _) = &resolved {
        requested_by(p);
    }
    Ok(resolved)
}

async fn find_token(state: &AppState, token: &str) -> Result<Resolved, ApiError> {
    let hash = crypto::token_hash(token);
    if token.starts_with(crypto::prefix::PERSONAL) {
        if let Some((t, user)) = forgust_db::tokens::find_pat_with_user(&state.db, &hash).await? {
            if !user.is_active() {
                return Ok(Resolved::Unknown);
            }
            if t.revoked || t.expired {
                return Ok(Resolved::Refused(Refusal { token_id: t.id, user_id: t.user_id, revoked: t.revoked }));
            }
            if forgust_db::tokens::unnoted(t.last_used_at, t.secret_used_at) {
                forgust_db::tokens::touch_pat(&state.db, t.id, &hash).await?;
            }
            return Ok(Resolved::Live(Principal::User { user, scopes: Some(t.scopes.clone()) }, Some(t)));
        }
    } else if token.starts_with(crypto::prefix::DEPLOY) {
        if let Some(token) = deploy_token(state, token, None).await? {
            return Ok(Resolved::Live(Principal::DeployToken { token }, None));
        }
    } else if token.starts_with(crypto::prefix::JOB)
        && let Some((t, user)) = forgust_db::tokens::find_job_token(&state.db, &hash).await?
    {
        // the job acts as its user: a blocked user's jobs lose access too
        if !user.is_active() {
            return Ok(Resolved::Unknown);
        }
        return Ok(Resolved::Live(Principal::Job { token_id: t.id, project_id: t.project_id, user, protected: t.protected }, None));
    }
    Ok(Resolved::Unknown)
}

/// The deploy token that works by this secret, its use noted. It goes with a `username` where one is sent:
/// with another, it is refused, which is no use of it.
pub(crate) async fn deploy_token(
    state: &AppState,
    token: &str,
    username: Option<&str>,
) -> Result<Option<forgust_db::tokens::DeployToken>, ApiError> {
    let hash = crypto::token_hash(token);
    let found = forgust_db::tokens::find_deploy_token(&state.db, &hash).await?;
    let Some(t) = found.filter(|t| username.is_none_or(|u| u == t.username)) else { return Ok(None) };
    if forgust_db::tokens::unnoted(t.last_used_at, t.secret_used_at) {
        forgust_db::tokens::touch_deploy_token(&state.db, t.id, &hash).await?;
    }
    Ok(Some(t))
}

/// The 401 for a token that did not resolve, saying why when it may.
async fn token_rejection(state: &AppState, parts: &Parts, resolved: Resolved) -> ApiError {
    match resolved {
        Resolved::Refused(r) => {
            let ip = ClientIp::of(state, &parts.headers, &parts.extensions).text();
            ApiError::TokenRefused(r.reason(state, ip.as_deref()).await)
        }
        Resolved::Live(..) | Resolved::Unknown => ApiError::Unauthorized,
    }
}

/// Sent by the web app on requests made within a minute of the person's last
/// click, key or scroll: only those keep a session from going idle. What a page
/// does by itself (polls, refetches after a live event, the event stream,
/// images) leaves the idle clock running.
pub const ACTIVE_HEADER: &str = "x-forgust-active";

/// Whether the person is behind this request (see [`ACTIVE_HEADER`]).
pub fn is_active(headers: &axum::http::HeaderMap) -> bool {
    headers.contains_key(ACTIVE_HEADER)
}

/// What follows `scheme` in an `Authorization` header, in any case (RFC 9110,
/// 11.1): GitHub's actions set git's header to `basic …`.
pub(crate) fn credentials<'a>(header: &'a str, scheme: &str) -> Option<&'a str> {
    let (given, rest) = header.split_once(' ')?;
    given.eq_ignore_ascii_case(scheme).then_some(rest)
}

fn header_token(headers: &axum::http::HeaderMap) -> Option<&str> {
    headers
        .get("private-token")
        .and_then(|v| v.to_str().ok())
        .or_else(|| headers.get(axum::http::header::AUTHORIZATION).and_then(|v| v.to_str().ok()).and_then(|v| v.strip_prefix("Bearer ")))
        .map(str::trim)
}

enum Credential {
    Token(Principal),
    Session { user: User, csrf: String, impersonator: Option<i64> },
}

async fn identify(parts: &Parts, state: &AppState) -> Result<Option<Credential>, ApiError> {
    if let Some(InProcess(p)) = parts.extensions.get::<InProcess>() {
        requested_by(p);
        return Ok(Some(Credential::Token(p.clone())));
    }
    if let Some(token) = header_token(&parts.headers) {
        return match resolve_token(state, token).await? {
            Resolved::Live(p, _) => Ok(Some(Credential::Token(p))),
            other => Err(token_rejection(state, parts, other).await),
        };
    }
    let jar = CookieJar::from_headers(&parts.headers);
    if let Some(c) = session_cookie(&state.cfg, &jar)
        && let Some((user, csrf, impersonator)) = session::lookup(state, c, is_active(&parts.headers)).await?
    {
        requested_as(user_kind(&user), Some(user.id));
        return Ok(Some(Credential::Session { user, csrf, impersonator }));
    }
    Ok(None)
}

/// Extractor: the request's principal (Anonymous when no credentials).
/// Sessions must send the CSRF header on unsafe methods; tokens need `api` (or
/// `read_api` for reads).
pub struct Viewer(pub Principal);

/// A principal the server hands to `/api/v1` itself: the MCP server's code
/// mode calls the API in-process as its caller, already authenticated. It
/// stands in for the token only: its scopes are checked as a token's. Only
/// server code sets request extensions: a client cannot send one.
#[derive(Clone)]
pub struct InProcess(pub Principal);

impl FromRequestParts<AppState> for Viewer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let read_only = authz::is_read(&parts.method);
        match identify(parts, state).await? {
            None => Ok(Viewer(Principal::Anonymous)),
            Some(Credential::Token(p)) => {
                let ok = if read_only { p.has_scope("read_api") || p.has_scope("api") } else { p.has_scope("api") };
                if !ok || matches!(p, Principal::DeployToken { .. } | Principal::Job { .. }) {
                    refused(state, parts, &p, "token_scope_refused", None).await;
                    return Err(ApiError::forbidden("token scope does not allow this request"));
                }
                Ok(Viewer(p))
            }
            Some(Credential::Session { user, csrf, impersonator }) => {
                if !read_only {
                    let sent = parts.headers.get(CSRF_HEADER).and_then(|v| v.to_str().ok()).unwrap_or("");
                    if !crypto::eq_ct(sent, &csrf) {
                        return Err(ApiError::forbidden("missing or invalid CSRF token"));
                    }
                }
                // an administrator signed in as this user: everything the user may do
                // through the API, nothing that mints credentials or changes the
                // account (those need an unscoped session), audited as the admin's
                let scopes = impersonator.map(|admin| vec!["api".to_string(), format!("{IMPERSONATED_BY}{admin}")]);
                let principal = Principal::User { user, scopes };
                // every change made while impersonating is in the audit log
                if impersonator.is_some() && !read_only {
                    crate::services::audit(
                        state,
                        &principal,
                        "impersonated_request",
                        None,
                        serde_json::json!({
                            "method": parts.method.as_str(),
                            "path": route_of(parts),
                        }),
                        None,
                    )
                    .await;
                }
                Ok(Viewer(principal))
            }
        }
    }
}

/// Extractor for the few routes CI jobs may call with GitLab's `JOB-TOKEN`
/// header (releases, uploads): that job's principal, otherwise as [`Viewer`].
pub struct JobOrViewer(pub Principal);

impl FromRequestParts<AppState> for JobOrViewer {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        if let Some(token) = parts.headers.get("job-token").and_then(|v| v.to_str().ok()) {
            return match principal_from_token(state, token.trim()).await? {
                Some(p @ Principal::Job { .. }) => Ok(JobOrViewer(p)),
                _ => Err(ApiError::Unauthorized),
            };
        }
        Viewer::from_request_parts(parts, state).await.map(|Viewer(p)| JobOrViewer(p))
    }
}

pub struct VersionShown;

impl FromRequestParts<AppState> for VersionShown {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        if forgust_db::settings::show_version_signed_out(&state.db).await? {
            return Ok(VersionShown);
        }
        let shown = match parts.headers.get("job-token").and_then(|v| v.to_str().ok()) {
            Some(token) => principal_from_token(state, token.trim()).await?.is_some(),
            None => identify(parts, state).await?.is_some(),
        };
        if shown { Ok(VersionShown) } else { Err(ApiError::Unauthorized) }
    }
}

/// Extractor: like [`Viewer`] but rejects anonymous requests.
pub struct SignedIn(pub User, pub Principal);

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let Viewer(p) = Viewer::from_request_parts(parts, state).await?;
        match p.direct_user() {
            Some(u) => Ok(SignedIn(u.clone(), p)),
            None => Err(ApiError::Unauthorized),
        }
    }
}

/// Extractor for the route where a personal access token describes itself:
/// its row, whatever its scopes (it reads only about itself). A browser
/// session has no token to describe (400); no credentials at all is a 401.
pub struct PersonalToken(pub forgust_db::tokens::AccessToken);

impl FromRequestParts<AppState> for PersonalToken {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let not_one = || ApiError::bad("this request is not made with a personal access token");
        let Some(token) = header_token(&parts.headers) else {
            return Err(if identify(parts, state).await?.is_some() { not_one() } else { ApiError::Unauthorized });
        };
        match resolve_token(state, token).await? {
            Resolved::Live(_, Some(t)) => Ok(PersonalToken(t)),
            Resolved::Live(_, None) => Err(not_one()),
            other => Err(token_rejection(state, parts, other).await),
        }
    }
}

/// Extractor: instance administrators only.
pub struct Admin(pub User, pub Principal);

impl FromRequestParts<AppState> for Admin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        let SignedIn(u, p) = SignedIn::from_request_parts(parts, state).await?;
        if !u.is_admin {
            refused(state, parts, &p, "admin_access_refused", Some("not_admin")).await;
            return Err(ApiError::forbidden("administrator access required"));
        }
        // as GitLab's admin mode: an administrator's token reaches the admin
        // API only when made for it (an `api` token given to some application,
        // an MCP client say, must not be able to create administrators)
        if matches!(&p, Principal::User { scopes: Some(_), .. }) && !p.has_scope("admin_mode") {
            refused(state, parts, &p, "admin_access_refused", Some("token_scope")).await;
            return Err(ApiError::forbidden("the admin API needs a token with the admin_mode scope (or a signed-in session)"));
        }
        Ok(Admin(u, p))
    }
}

/// The route a request matched (`/api/v1/users/{username}`), for the audit
/// log: never the path itself, which can name people.
fn route_of(parts: &Parts) -> &str {
    parts.extensions.get::<axum::extract::MatchedPath>().map_or("(no route)", |m| m.as_str())
}

/// A request refused for who made it, in the audit log (throttled): the
/// method and the route, and why when there is more than one reason.
async fn refused(state: &AppState, parts: &Parts, p: &Principal, action: &str, reason: Option<&str>) {
    let mut details = serde_json::json!({ "method": parts.method.as_str(), "path": route_of(parts) });
    if let Some(r) = reason {
        details["reason"] = r.into();
    }
    let ip = ClientIp::of(state, &parts.headers, &parts.extensions).text();
    let target = p.direct_user().map(|u| ("user", u.id));
    crate::services::audit_throttled(state, p, action, target, details, ip.as_deref()).await;
}

tokio::task_local! {
    /// Who makes the request being served, set by [`authz::read_or_write`].
    static REQUESTER: Requester;
}

/// The client of a request, and whom its credentials are (kind and id), once they are read.
struct Requester {
    ip: ClientIp,
    who: std::sync::OnceLock<(&'static str, Option<i64>)>,
}

impl Requester {
    fn new(ip: ClientIp) -> Self {
        Requester { ip, who: Default::default() }
    }
}

/// The request being served carries `principal`'s credentials.
pub(crate) fn requested_by(principal: &Principal) {
    requested_as(principal.kind(), principal.id());
}

fn requested_as(kind: &'static str, id: Option<i64>) {
    let _ = REQUESTER.try_with(|r| r.who.set((kind, id)));
}

/// The kind of a principal that is this user.
fn user_kind(user: &User) -> &'static str {
    if user.is_bot() { "bot" } else { "user" }
}

/// The address `principal` makes the request being served from, for the audit log. None outside a
/// request (a job, a git hook, SSH), and for anyone else: a request can also set off what another
/// person asked for before (their auto-merge, their job that waited for its turn).
pub fn request_ip(principal: &Principal) -> Option<String> {
    let theirs = |r: &Requester| r.who.get() == Some(&(principal.kind(), principal.id()));
    REQUESTER.try_with(|r| theirs(r).then(|| r.ip.text())).ok().flatten().flatten()
}

/// The client's address (rate limits, audit, sessions): the TCP peer or, when
/// the peer is one of `server.trusted_proxies`, the last `X-Forwarded-For` hop
/// a trusted proxy did not add. Headers from anyone else are ignored, since
/// the client writes them.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClientIp(pub Option<std::net::IpAddr>);

impl ClientIp {
    pub fn resolve(peer: Option<std::net::IpAddr>, headers: &axum::http::HeaderMap, trusted: &[ipnet::IpNet]) -> Option<std::net::IpAddr> {
        let trusts = |ip: &std::net::IpAddr| trusted.iter().any(|n| n.contains(ip));
        let mut ip = peer?.to_canonical();
        if !trusts(&ip) {
            warn_untrusted_proxy(ip, headers);
            return Some(ip);
        }
        // every proxy appends the address it saw: walk back from the nearest
        let xff: Vec<&str> = headers.get_all("x-forwarded-for").iter().filter_map(|v| v.to_str().ok()).collect();
        let xff = xff.join(",");
        if xff.trim().is_empty() {
            let real = headers.get("x-real-ip").and_then(|v| v.to_str().ok()).and_then(|v| v.trim().parse().ok());
            return Some(real.map_or(ip, |r: std::net::IpAddr| r.to_canonical()));
        }
        for hop in xff.rsplit(',') {
            let Ok(hop) = hop.trim().parse::<std::net::IpAddr>() else { break };
            ip = hop.to_canonical();
            if !trusts(&ip) {
                break;
            }
        }
        Some(ip)
    }

    pub fn of(state: &AppState, headers: &axum::http::HeaderMap, extensions: &axum::http::Extensions) -> Self {
        let peer = extensions.get::<axum::extract::ConnectInfo<std::net::SocketAddr>>().map(|c| c.0.ip());
        ClientIp(Self::resolve(peer, headers, &state.cfg.server.trusted_proxies))
    }

    /// Who the limits count as one client: an IPv4 address, or an IPv6 /64
    /// (one subscriber's network: its holder picks any address in it).
    pub fn client(&self) -> Option<String> {
        self.0.map(|ip| match ip {
            std::net::IpAddr::V4(v4) => v4.to_string(),
            std::net::IpAddr::V6(v6) => {
                let network = std::net::Ipv6Addr::from_bits(v6.to_bits() & (u128::MAX << 64));
                format!("{network}/64")
            }
        })
    }

    /// As stored in audit records and sessions.
    pub fn text(&self) -> Option<String> {
        self.0.map(|ip| ip.to_string())
    }
}

/// Whether a proxy says whom it forwards: the headers `ClientIp::resolve`
/// reads, and the standard one it does not.
pub(crate) fn forwarded(headers: &axum::http::HeaderMap) -> bool {
    ["x-forwarded-for", "x-real-ip", "forwarded"].iter().any(|h| headers.contains_key(*h))
}

/// A caller on this host or a private network: loopback, RFC 1918, carrier-grade
/// NAT, link-local, IPv6 unique-local.
pub(crate) fn private_peer(ip: std::net::IpAddr) -> bool {
    match ip.to_canonical() {
        std::net::IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_loopback() || v4.is_private() || v4.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => v6.is_loopback() || v6.is_unique_local() || v6.is_unicast_link_local(),
    }
}

/// Say once that a proxy forwards clients' addresses from a peer that
/// `trusted_proxies` does not list: every client then looks like that proxy
/// (one budget of failed sign-ins for all). A private peer only: a client on
/// the internet sending the header itself is no proxy of ours.
fn warn_untrusted_proxy(peer: std::net::IpAddr, headers: &axum::http::HeaderMap) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    if forwarded(headers) && private_peer(peer) {
        WARNED.call_once(|| {
            tracing::warn!(
                %peer,
                "a proxy server.trusted_proxies does not list forwards clients' addresses: every client looks like it (rate limits, audit); add its address"
            )
        });
    }
}

/// Anonymous visitors get a budget of expensive reads (blame, history,
/// archives) per client; signed-in users and unknown clients are not counted.
pub fn heavy_read_allowed(state: &AppState, p: &Principal, ip: ClientIp) -> crate::error::ApiResult<()> {
    if !matches!(p, Principal::Anonymous) {
        return Ok(());
    }
    match ip.client() {
        Some(client) if !state.anon_heavy_reads.allow(&client) => {
            Err(crate::error::ApiError::TooMany("too many requests from this address; sign in or try again in a minute".into()))
        }
        _ => Ok(()),
    }
}

/// A refused sign-in, in the log: what `deploy/fail2ban` bans addresses by, so
/// these words are a format (`forgust.conf` there reads them). Only for what a
/// guess looks like: not a token or a key that was real once, whose owner may
/// have forgotten it somewhere. Never what the client sent: a username could
/// spell this line with someone else's address.
pub fn sign_in_refused(ip: Option<std::net::IpAddr>, over: &'static str) {
    if let Some(ip) = ip {
        tracing::info!(target: "forgust::sign_in", "sign-in refused from {} over {over}", ip.to_canonical());
    }
}

/// Password guessing limits, shared by the web login and git over HTTP: 10
/// tries a minute per client and login, and 100 failures per 10 minutes per
/// client whatever the account. Longer logins than any username or address
/// are refused outright. The account's own limit is [`account_open`], once
/// the login names one.
pub fn login_allowed(state: &AppState, ip: ClientIp, login: &str) -> bool {
    let allowed = within_login_limits(state, ip, login);
    if !allowed {
        sign_in_refused(ip.0, "http");
    }
    allowed
}

fn within_login_limits(state: &AppState, ip: ClientIp, login: &str) -> bool {
    if login.len() > 255 {
        return false;
    }
    let login = login.to_lowercase();
    let client = ip.client();
    // an unknown client is no one in particular: no shared budget for all of them
    !client.as_deref().is_some_and(|c| state.login_ip_failures.exceeded(c))
        && state.login_limiter.allow(&format!("{}|{login}", client.unwrap_or_default()))
}

/// The account's limit: past 20 failures in 10 minutes (from anyone, by
/// username or address alike), only addresses it signed in from before may
/// keep trying. Someone guessing cannot lock its owner out.
pub async fn account_open(state: &AppState, ip: ClientIp, user_id: i64) -> Result<bool, ApiError> {
    if !state.login_failures.exceeded(&format!("acct|{user_id}")) {
        return Ok(true);
    }
    match ip.text() {
        Some(addr) => Ok(forgust_db::sessions::signed_in_from(&state.db, user_id, &addr).await?),
        None => Ok(false),
    }
}

/// Record the outcome of a password check `login_allowed` let through (the
/// account, when the login named one).
pub fn login_checked(state: &AppState, ip: ClientIp, login: &str, user_id: Option<i64>, ok: bool) {
    let login = login.to_lowercase();
    if ok {
        state.login_limiter.forget(&format!("{}|{login}", ip.client().unwrap_or_default()));
    } else {
        sign_in_refused(ip.0, "http");
        if let Some(id) = user_id {
            state.login_failures.allow(&format!("acct|{id}"));
        }
        if let Some(c) = ip.client() {
            state.login_ip_failures.allow(&c);
        }
    }
}

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, Self::Rejection> {
        Ok(ClientIp::of(state, &parts.headers, &parts.extensions))
    }
}

#[cfg(test)]
mod tests {
    use axum::http::HeaderMap;

    use super::{ClientIp, credentials};

    fn resolve(peer: &str, xff: Option<&str>) -> String {
        let mut h = HeaderMap::new();
        if let Some(x) = xff {
            h.insert("x-forwarded-for", x.parse().unwrap());
        }
        let trusted = ["127.0.0.0/8".parse().unwrap(), "10.0.0.0/8".parse().unwrap()];
        ClientIp::resolve(Some(peer.parse().unwrap()), &h, &trusted).unwrap().to_string()
    }

    #[test]
    fn a_scheme_is_read_in_any_case() {
        assert_eq!(credentials("Basic YTpi", "Basic"), Some("YTpi"));
        assert_eq!(credentials("basic YTpi", "Basic"), Some("YTpi"));
        assert_eq!(credentials("Bearer x", "Basic"), None);
        assert_eq!(credentials("Basic", "Basic"), None);
    }

    #[test]
    fn private_peers_are_this_host_and_private_networks() {
        for ip in ["127.0.0.1", "10.1.2.3", "172.17.0.1", "192.168.1.5", "100.64.0.1", "::1", "fd00::1", "fe80::1", "::ffff:10.0.0.1"] {
            assert!(super::private_peer(ip.parse().unwrap()), "{ip}");
        }
        // public, and the IPv6 forms that only carry an IPv4 address (6to4, NAT64)
        for ip in ["203.0.113.7", "8.8.8.8", "2001:db8::1", "2002:a00:1::1", "64:ff9b:1::a00:1", "2606:4700::1111"] {
            assert!(!super::private_peer(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn forwarded_headers_only_from_trusted_proxies() {
        // a client talking to us directly cannot pick its address
        assert_eq!(resolve("198.51.100.7", Some("1.2.3.4")), "198.51.100.7");
        // behind a proxy: the hop it saw, not what the client wrote before it
        assert_eq!(resolve("127.0.0.1", Some("1.2.3.4, 198.51.100.7")), "198.51.100.7");
        // through two trusted proxies
        assert_eq!(resolve("127.0.0.1", Some("1.2.3.4, 198.51.100.7, 10.0.0.5")), "198.51.100.7");
        // garbage stops the walk at the last good hop
        assert_eq!(resolve("127.0.0.1", Some("1.2.3.4, nonsense, 10.0.0.5")), "10.0.0.5");
        assert_eq!(resolve("127.0.0.1", None), "127.0.0.1");
        assert_eq!(resolve("::ffff:198.51.100.7", Some("1.2.3.4")), "198.51.100.7");
    }

    #[test]
    fn limits_count_an_ipv6_network_as_one_client() {
        let client = |ip: &str| ClientIp(Some(ip.parse().unwrap())).client().unwrap();
        assert_eq!(client("198.51.100.7"), "198.51.100.7");
        assert_eq!(client("2001:db8:1:2:aaaa:bbbb:cccc:dddd"), "2001:db8:1:2::/64");
        assert_eq!(client("2001:db8:1:2::1"), client("2001:db8:1:2:ffff:ffff:ffff:ffff"));
        assert_ne!(client("2001:db8:1:2::1"), client("2001:db8:1:3::1"));
        assert_eq!(ClientIp(None).client(), None);
    }
}
