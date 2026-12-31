//! HTTP for importers: JSON over a pinned connection to the source, `Link`
//! pagination, and patience with rate limits.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use reqwest::{Method, StatusCode};
use serde::de::DeserializeOwned;
use url::Url;

use super::model::{Result, SourceError};

/// Longest single wait for a rate limit to reset (GitHub and gitlab.com reset
/// hourly); beyond that the job is retried later.
const MAX_WAIT: Duration = Duration::from_secs(65 * 60);
const PER_PAGE: usize = 100;
/// The most of a page [`Http::first`] reads.
const MAX_FIRST: usize = 8 << 20;
/// The most of one answer that is read: a source is any address someone typed, and may never end.
pub const MAX_BODY: usize = 64 << 20;
/// The most of a whole list, all its pages, an import reads.
pub const IMPORT_LIST: usize = 1 << 30;
/// The same while a form is filled in: the groups or the projects to choose from.
pub const FORM_LIST: usize = 64 << 20;
/// Safety stop for runaway pagination.
const MAX_PAGES: usize = 2000;

#[derive(Clone)]
pub struct Http {
    client: reqwest::Client,
    api: Url,
    pub addrs: Vec<SocketAddr>,
    /// When a rate-limit wait ends (epoch seconds), 0 when not waiting.
    pub waiting: Arc<tokio::sync::watch::Sender<i64>>,
    /// The page-size query parameter: `per_page` (GitLab, GitHub) or `limit` (Gitea).
    page_param: &'static str,
    /// The most a list may hold, in bytes, all its pages together.
    max_list: usize,
}

/// Why a request failed, down to its cause (a refused certificate, a closed
/// port): reqwest's own message stops at "error sending request". Without the
/// URL, which may be a signed one.
pub fn failure(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut out = e.to_string();
    let mut cause = std::error::Error::source(&e);
    while let Some(c) = cause {
        let said = c.to_string();
        if !out.ends_with(&said) {
            out.push_str(": ");
            out.push_str(&said);
        }
        cause = c.source();
    }
    out
}

/// An answer's body, refused past `max` bytes.
pub async fn body(mut resp: reqwest::Response, max: usize) -> Result<Vec<u8>> {
    let path = resp.url().path().to_string();
    let mut out = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| SourceError::Transient(format!("{path}: {}", failure(e))))? {
        if out.len() + chunk.len() > max {
            return Err(SourceError::Other(format!("{path}: the answer is too large")));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

/// `body`, read as JSON.
pub fn parsed<T: DeserializeOwned>(path: &str, body: &[u8]) -> Result<T> {
    serde_json::from_slice(body).map_err(|e| SourceError::Other(format!("{path}: unexpected answer: {e}")))
}

/// The source's URL after the SSRF check: http(s), no credentials, and the
/// addresses it resolved to (pinned for the API client and for git).
pub async fn checked_url(raw: &str, allow_local: bool) -> Result<(Url, Vec<SocketAddr>)> {
    let u = Url::parse(raw.trim()).map_err(|_| SourceError::Refused("invalid URL".into()))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() || !u.username().is_empty() || u.password().is_some() {
        return Err(SourceError::Refused("the URL must be http(s), without credentials".into()));
    }
    let addrs = crate::services::webhooks::safe_addrs(&u, allow_local).await.map_err(SourceError::Refused)?;
    Ok((u, addrs))
}

impl Http {
    /// `api` is the API root (`https://gitlab.example.com/api/v4/`); `auth` the
    /// headers that carry the token.
    pub fn new(api: Url, addrs: Vec<SocketAddr>, auth: HeaderMap, max_list: usize) -> Result<Http> {
        let host = api.host_str().unwrap_or_default().to_string();
        let mut headers = auth;
        headers.insert(reqwest::header::USER_AGENT, HeaderValue::from_static("Forgust-importer"));
        headers.insert(reqwest::header::ACCEPT, HeaderValue::from_static("application/json"));
        let client = crate::tls::http_client()
            .resolve_to_addrs(&host, &addrs)
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(120))
            .default_headers(headers)
            .build()
            .map_err(|e| SourceError::Other(e.to_string()))?;
        Ok(Http { client, api, addrs, waiting: Arc::new(tokio::sync::watch::Sender::new(0)), page_param: "per_page", max_list })
    }

    /// Ask for pages with `name` instead of `per_page`.
    pub fn page_param(mut self, name: &'static str) -> Http {
        self.page_param = name;
        self
    }

    pub fn header(name: &'static str, value: &str) -> Result<HeaderMap> {
        let mut h = HeaderMap::new();
        let mut v = HeaderValue::from_str(value).map_err(|_| SourceError::Refused("the token has invalid characters".into()))?;
        v.set_sensitive(true);
        h.insert(HeaderName::from_static(name), v);
        Ok(h)
    }

    pub fn url(&self, path: &str) -> Result<Url> {
        self.api.join(path.trim_start_matches('/')).map_err(|e| SourceError::Other(e.to_string()))
    }

    /// One request, waiting out rate limits (429, or 403 with an exhausted quota).
    async fn send(&self, method: Method, url: Url) -> Result<reqwest::Response> {
        self.send_with(method, url, true).await
    }

    /// Like [`Http::get`], but a rate limit is an error at once instead of a
    /// wait: for lookups the import can do without.
    pub async fn get_no_wait<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().extend_pairs(query);
        let resp = self.send_with(Method::GET, url.clone(), false).await?;
        parsed(url.path(), &body(resp, MAX_BODY).await?)
    }

    /// The first page of a list, `n` items at most, and whether it has another: asked once, whatever
    /// the answer (a limit, an error). For what a form suggests, which nobody waits for.
    pub async fn first<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)], n: usize) -> Result<(T, bool)> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().extend_pairs(query).append_pair(self.page_param, &n.to_string());
        let failed = |e| SourceError::Transient(format!("{}: {}", url.path(), failure(e)));
        let resp = self.client.get(url.clone()).send().await.map_err(failed)?;
        match resp.status() {
            s if s.is_success() => {}
            StatusCode::NOT_FOUND => return Err(SourceError::NotFound(url.path().to_string())),
            s => return Err(SourceError::Refused(format!("{}: {s}", url.path()))),
        }
        let more = next_link(resp.headers()).is_some();
        let page = parsed(url.path(), &body(resp, MAX_FIRST).await?)?;
        Ok((page, more))
    }

    async fn send_with(&self, method: Method, url: Url, wait_out_limits: bool) -> Result<reqwest::Response> {
        let mut tries = 0;
        loop {
            tries += 1;
            let resp = match self.client.request(method.clone(), url.clone()).send().await {
                Ok(r) => r,
                Err(e) if tries < 4 && (e.is_timeout() || e.is_connect()) => {
                    tokio::time::sleep(Duration::from_secs(2 * tries)).await;
                    continue;
                }
                Err(e) => return Err(SourceError::Transient(format!("{}: {}", url.path(), failure(e)))),
            };
            let status = resp.status();
            // GitHub: 403 once the quota is spent, or with retry-after (secondary limits)
            let limited = status == StatusCode::TOO_MANY_REQUESTS
                || (status == StatusCode::FORBIDDEN
                    && (resp.headers().get("x-ratelimit-remaining").and_then(|v| v.to_str().ok()) == Some("0")
                        || resp.headers().contains_key("retry-after")));
            if limited && !wait_out_limits {
                return Err(SourceError::Transient(format!("rate limited by the source on {}", url.path())));
            }
            if limited {
                let wait = wait_for(resp.headers());
                let which =
                    resp.headers().get("ratelimit-name").and_then(|v| v.to_str().ok()).map(|n| format!(", {n}")).unwrap_or_default();
                if tries >= 4 || wait > MAX_WAIT {
                    return Err(SourceError::Transient(format!(
                        "rate limited by the source on {}{which} (try again in {}s)",
                        url.path(),
                        wait.as_secs()
                    )));
                }
                tracing::info!(path = url.path(), wait_secs = wait.as_secs(), "import: rate limited{which}, waiting");
                let until = chrono::Utc::now().timestamp() + wait.as_secs() as i64;
                self.waiting.send_if_modified(|v| (until > *v).then(|| *v = until).is_some());
                tokio::time::sleep(wait).await;
                self.waiting.send_if_modified(|v| (*v == until).then(|| *v = 0).is_some());
                continue;
            }
            if status.is_server_error() && tries < 4 {
                tokio::time::sleep(Duration::from_secs(3 * tries)).await;
                continue;
            }
            return match status {
                s if s.is_success() => Ok(resp),
                StatusCode::UNAUTHORIZED => Err(SourceError::Refused("the source wants a token it accepts (401)".into())),
                StatusCode::FORBIDDEN => Err(SourceError::Refused(format!("the token may not read {} (403)", url.path()))),
                StatusCode::NOT_FOUND => Err(SourceError::NotFound(url.path().to_string())),
                s if s.is_redirection() => Err(SourceError::Refused(format!(
                    "the source redirected to {} (use the address it redirects to)",
                    resp.headers().get("location").and_then(|v| v.to_str().ok()).unwrap_or("another URL")
                ))),
                s if s.is_server_error() => Err(SourceError::Transient(format!("{}: {s}", url.path()))),
                s => Err(SourceError::Other(format!("{}: {s}", url.path()))),
            };
        }
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<T> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().extend_pairs(query);
        let resp = self.send(Method::GET, url.clone()).await?;
        parsed(url.path(), &body(resp, MAX_BODY).await?)
    }

    /// Raw body (files), None when not found.
    pub async fn get_text(&self, path: &str, query: &[(&str, &str)]) -> Result<Option<String>> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().extend_pairs(query);
        match self.send(Method::GET, url).await {
            Ok(r) => Ok(Some(String::from_utf8_lossy(&body(r, MAX_BODY).await?).into_owned())),
            Err(SourceError::NotFound(_)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Every page of a list, following `Link: <…>; rel="next"` (a server may
    /// serve fewer per page than asked: the links say where the rest is).
    pub async fn all<T: DeserializeOwned>(&self, path: &str, query: &[(&str, &str)]) -> Result<Vec<T>> {
        let mut url = self.url(path)?;
        let per = PER_PAGE.to_string();
        url.query_pairs_mut().extend_pairs(query).append_pair(self.page_param, &per);
        let mut out = Vec::new();
        let mut left = self.max_list;
        for _ in 0..MAX_PAGES {
            let resp = self.send(Method::GET, url.clone()).await?;
            let next = next_link(resp.headers());
            let page = body(resp, left.min(MAX_BODY)).await?;
            left -= page.len();
            out.extend(parsed::<Vec<T>>(url.path(), &page)?);
            match next {
                // only follow links on the same host (pinned client)
                Some(n) if n.host_str() == self.api.host_str() => url = n,
                _ => return Ok(out),
            }
        }
        Ok(out)
    }

    /// How many items a list has, from one small page: `X-Total` (GitLab),
    /// `X-Total-Count` (Gitea) or the `last` page of a one-per-page list (GitHub).
    pub async fn count(&self, path: &str, query: &[(&str, &str)]) -> Result<Option<i64>> {
        let mut url = self.url(path)?;
        url.query_pairs_mut().extend_pairs(query).append_pair(self.page_param, "1");
        let resp = match self.send(Method::GET, url).await {
            Ok(r) => r,
            Err(SourceError::NotFound(_) | SourceError::Refused(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        let total = ["x-total", "x-total-count"].iter().find_map(|k| resp.headers().get(*k)?.to_str().ok()?.parse().ok());
        if let Some(t) = total {
            return Ok(Some(t));
        }
        if let Some(last) = link(resp.headers(), "last") {
            return Ok(last.query_pairs().find(|(k, _)| k == "page").and_then(|(_, v)| v.parse().ok()));
        }
        let items: Vec<serde_json::Value> = parsed("", &body(resp, MAX_BODY).await?).unwrap_or_default();
        Ok(Some(items.len() as i64))
    }
}

fn wait_for(h: &HeaderMap) -> Duration {
    let num = |k: &str| h.get(k).and_then(|v| v.to_str().ok()).and_then(|v| v.parse::<u64>().ok());
    if let Some(s) = num("retry-after") {
        return Duration::from_secs(s.max(1));
    }
    // GitHub and GitLab: epoch seconds when the quota resets
    if let Some(reset) = num("x-ratelimit-reset").or(num("ratelimit-reset")) {
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_secs();
        return Duration::from_secs(reset.saturating_sub(now).max(1) + 1);
    }
    Duration::from_secs(60)
}

fn link(h: &HeaderMap, rel: &str) -> Option<Url> {
    let raw = h.get("link")?.to_str().ok()?;
    raw.split(',').find_map(|part| {
        let (target, params) = part.split_once(';')?;
        let is_rel = params.split(';').any(|p| {
            let p = p.trim();
            p == format!("rel=\"{rel}\"") || p == format!("rel={rel}")
        });
        if !is_rel {
            return None;
        }
        Url::parse(target.trim().trim_start_matches('<').trim_end_matches('>')).ok()
    })
}

fn next_link(h: &HeaderMap) -> Option<Url> {
    link(h, "next")
}

/// git's setting sending `user:token` as Basic auth (GitLab, GitHub, Gitea and
/// Forgejo take a token as the password whatever the user name).
pub fn basic_auth(user: &str, token: &str) -> (String, String) {
    use base64::Engine;
    let basic = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{token}"));
    ("http.extraHeader".to_string(), format!("Authorization: Basic {basic}"))
}

/// A repository for git to fetch from or push to: its address after the SSRF
/// check, and git's settings for it (`auth`, the checked addresses it is pinned
/// to, the instance's CA bundle).
pub async fn git_remote(raw: &str, allow_local: bool, auth: Vec<(String, String)>) -> Result<(Url, Vec<(String, String)>)> {
    let (url, addrs) = checked_url(raw, allow_local).await?;
    let mut cfg = auth;
    cfg.extend(pin(&url, &addrs));
    if let Some(bundle) = crate::tls::bundle_file().map_err(|e| SourceError::Other(e.to_string()))? {
        cfg.push(("http.sslCAInfo".into(), bundle.display().to_string()));
    }
    Ok((url, cfg))
}

/// A repository-wide list grouped by the issue or pull request it belongs to.
pub type ByNumber<T> = Arc<HashMap<i64, Vec<T>>>;

/// The number at the end of an issue or pull request URL.
pub fn number_of(url: Option<&str>) -> Option<i64> {
    url?.trim_end_matches('/').rsplit('/').next()?.parse().ok()
}

/// A repository-wide list (every comment), oldest first, grouped by the item
/// it belongs to; read once, page by page, instead of a request per item
/// (callers wait for the first read).
pub async fn by_number<T: DeserializeOwned>(
    http: &Http,
    cache: &tokio::sync::Mutex<HashMap<String, ByNumber<T>>>,
    path: String,
    query: &[(&str, &str)],
    number: impl Fn(&T) -> Option<i64>,
) -> Result<ByNumber<T>> {
    let mut cache = cache.lock().await;
    if let Some(hit) = cache.get(&path) {
        return Ok(hit.clone());
    }
    let mut by: HashMap<i64, Vec<T>> = HashMap::new();
    for item in http.all::<T>(&path, query).await? {
        if let Some(n) = number(&item) {
            by.entry(n).or_default().push(item);
        }
    }
    let by = Arc::new(by);
    cache.insert(path, by.clone());
    Ok(by)
}

/// A path segment as it goes in an API URL (`group%2Fproject` on GitLab).
pub fn urlencode(s: &str) -> String {
    percent_encoding::utf8_percent_encode(s, percent_encoding::NON_ALPHANUMERIC).to_string()
}

/// The `http.curloptResolve` entry pinning git to the checked addresses: one
/// entry listing them all (curl keeps only the last entry per host and port),
/// IPv4 first.
pub fn pin(web: &Url, addrs: &[SocketAddr]) -> Vec<(String, String)> {
    let (Some(host), Some(port)) = (web.host_str(), web.port_or_known_default()) else { return Vec::new() };
    if addrs.is_empty() {
        return Vec::new();
    }
    let mut ips: Vec<std::net::IpAddr> = addrs.iter().map(|a| a.ip()).collect();
    ips.sort_by_key(|ip| ip.is_ipv6());
    ips.dedup();
    let list: Vec<String> = ips
        .iter()
        .map(|ip| match ip {
            std::net::IpAddr::V6(v6) => format!("[{v6}]"),
            ip => ip.to_string(),
        })
        .collect();
    vec![("http.curloptResolve".to_string(), format!("{host}:{port}:{}", list.join(",")))]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pins() {
        let u = url::Url::parse("https://gitlab.example.com/").unwrap();
        // one entry (curl keeps the last per host:port), IPv4 first
        let p = pin(&u, &["[2001:db8::1]:443".parse().unwrap(), "10.0.0.5:443".parse().unwrap()]);
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].1, "gitlab.example.com:443:10.0.0.5,[2001:db8::1]");
    }

    #[test]
    fn parses_link_headers() {
        let mut h = HeaderMap::new();
        h.insert(
            "link",
            HeaderValue::from_static(r#"<https://api.github.com/repos/a/b/issues?page=2>; rel="next", <https://api.github.com/repos/a/b/issues?page=34>; rel="last""#),
        );
        assert_eq!(next_link(&h).unwrap().as_str(), "https://api.github.com/repos/a/b/issues?page=2");
        assert_eq!(link(&h, "last").unwrap().query_pairs().find(|(k, _)| k == "page").unwrap().1, "34");
        assert!(link(&h, "prev").is_none());
    }

    #[tokio::test]
    async fn a_failed_request_says_its_cause() {
        // a port nobody listens on: taken, then let go
        let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap();
        let e = reqwest::Client::new().get(format!("http://{addr}/x?signature=secret")).send().await.unwrap_err();
        let said = failure(e);
        assert!(said.contains("refused"), "{said}");
        assert!(!said.contains("secret"), "{said}");
    }

    #[test]
    fn rate_limit_waits() {
        let mut h = HeaderMap::new();
        h.insert("retry-after", HeaderValue::from_static("7"));
        assert_eq!(wait_for(&h), Duration::from_secs(7));
        assert_eq!(wait_for(&HeaderMap::new()), Duration::from_secs(60));
    }

    /// GitHub's spent quota (403, remaining 0) is waited out, and the wait is
    /// published while it lasts.
    #[tokio::test]
    async fn waits_out_a_spent_quota() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let app = axum::Router::new().fallback(move || {
            let seen = seen.clone();
            async move {
                if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                    (StatusCode::FORBIDDEN, [("x-ratelimit-remaining", "0"), ("retry-after", "1")], "{}")
                } else {
                    (StatusCode::OK, [("x-ratelimit-remaining", "59"), ("content-type", "application/json")], "[1, 2]")
                }
            }
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Http::new(Url::parse(&format!("http://{addr}/api/")).unwrap(), vec![addr], HeaderMap::new(), IMPORT_LIST).unwrap();
        let mut waiting = http.waiting.subscribe();
        let watcher = tokio::spawn(async move {
            let mut seen = Vec::new();
            while waiting.changed().await.is_ok() {
                seen.push(*waiting.borrow_and_update());
                if seen.len() == 2 {
                    break;
                }
            }
            seen
        });
        let got: Vec<i64> = http.get("items", &[]).await.unwrap();
        assert_eq!(got, vec![1, 2]);
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        let seen = watcher.await.unwrap();
        assert!(seen[0] > chrono::Utc::now().timestamp() - 5, "{seen:?}");
        assert_eq!(seen[1], 0, "cleared once the wait is over");
    }

    /// A source that never stops answering, in one body or page after page, is given up on.
    #[tokio::test]
    async fn an_endless_answer_is_refused() {
        let app = axum::Router::new()
            .route(
                "/api/endless",
                axum::routing::get(|| async {
                    let spaces =
                        futures::stream::repeat_with(|| Ok::<_, std::io::Error>(axum::body::Bytes::from_static(&[b' '; 64 << 10])));
                    axum::body::Body::from_stream(spaces)
                }),
            )
            .route(
                "/api/pages",
                axum::routing::get(|h: HeaderMap| async move {
                    let host = h["host"].to_str().unwrap();
                    ([("link", format!("<http://{host}/api/pages>; rel=\"next\""))], format!("[\"{}\"]", "x".repeat(1000)))
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let http = Http::new(Url::parse(&format!("http://{addr}/api/")).unwrap(), vec![addr], HeaderMap::new(), 10_000).unwrap();
        let too_large = |e: SourceError| assert!(e.to_string().contains("the answer is too large"), "{e}");
        too_large(http.get::<Vec<String>>("endless", &[]).await.unwrap_err());
        too_large(http.get_no_wait::<Vec<String>>("endless", &[]).await.unwrap_err());
        too_large(http.get_text("endless", &[]).await.unwrap_err());
        too_large(http.count("endless", &[]).await.unwrap_err());
        too_large(http.all::<String>("endless", &[]).await.unwrap_err());
        too_large(http.all::<String>("pages", &[]).await.unwrap_err());
    }
}
