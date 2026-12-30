//! A small client of the OCI distribution API, for what the server and the
//! runner pull themselves: image references, the `WWW-Authenticate`
//! challenge (a bearer token, anonymous or with credentials, or basic
//! auth), manifests and indexes (read within a limit, checked against their
//! digest), and blobs.

#![forbid(unsafe_code)]
// what a registry sends is not to be trusted
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::string_slice,
        clippy::unwrap_used
    )
)]

use anyhow::{Context, bail};
use futures::StreamExt;
use serde_json::Value;
use sha2::{Digest, Sha256};

pub const OCI_INDEX: &str = "application/vnd.oci.image.index.v1+json";
pub const OCI_MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";
pub const DOCKER_LIST: &str = "application/vnd.docker.distribution.manifest.list.v2+json";
pub const DOCKER_MANIFEST: &str = "application/vnd.docker.distribution.manifest.v2+json";
/// Every manifest kind this client reads, for `Accept`.
pub const MANIFEST_TYPES: &str = "application/vnd.oci.image.index.v1+json, application/vnd.oci.image.manifest.v1+json, \
     application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json";
/// Largest manifest read (Distribution's own limit).
pub const MAX_MANIFEST: usize = 4 << 20;
/// The most read of a repository's tags, all pages together (Docker Hub gives them all at once).
const MAX_TAGS: usize = 16 << 20;
/// The most pages of tags read.
const MAX_TAGS_PAGES: usize = 1000;

/// `sha256:<64 hex>`
pub fn valid_digest(d: &str) -> bool {
    d.strip_prefix("sha256:").is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()))
}

/// `sha256:<hex>` of `b`.
pub fn sha256_ref(b: &[u8]) -> String {
    format!("sha256:{}", hex::encode(Sha256::digest(b)))
}

/// The registry an image reference pulls from: its first part when that
/// names a host, else Docker Hub (`docker.io`).
pub fn registry_of(image: &str) -> &str {
    match image.split_once('/') {
        Some((first, _)) if first.contains(['.', ':']) || first == "localhost" => first,
        _ => "docker.io",
    }
}

/// A registry as Docker's `config.json` may name it
/// (`https://index.docker.io/v1/`, `registry.example.com`), as
/// [`registry_of`] does.
pub fn registry_key(key: &str) -> &str {
    let k = key.strip_prefix("https://").or_else(|| key.strip_prefix("http://")).unwrap_or(key);
    let k = k.split('/').next().unwrap_or(k);
    match k {
        "index.docker.io" | "registry-1.docker.io" | "registry.hub.docker.com" => "docker.io",
        k => k,
    }
}

/// An image reference: `registry/repository[:tag][@digest]`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// As [`registry_of`] names it.
    pub registry: String,
    /// Docker Hub's official images get their `library/`.
    pub repository: String,
    pub tag: Option<String>,
    pub digest: Option<String>,
}

impl ImageRef {
    pub fn parse(s: &str) -> anyhow::Result<Self> {
        let bad = || anyhow::anyhow!("`{s}` is not an image reference");
        if s.is_empty() || s.contains(|c: char| c.is_whitespace() || c == '?' || c == '#') {
            return Err(bad());
        }
        let registry = registry_of(s).to_owned();
        let rest = s.strip_prefix(registry.as_str()).and_then(|r| r.strip_prefix('/')).unwrap_or(s);
        let (rest, digest) = match rest.split_once('@') {
            Some((r, d)) if valid_digest(d) => (r, Some(d.to_owned())),
            Some(_) => return Err(anyhow::anyhow!("`{s}`: a digest is `sha256:` and 64 lowercase hex digits")),
            None => (rest, None),
        };
        let (repository, tag) = match rest.rsplit_once(':') {
            Some((r, t)) if !t.contains('/') => (r, Some(t.to_owned())),
            _ => (rest, None),
        };
        // the distribution spec's grammar, so what is checked (`ci.action_sources`)
        // is what is requested: no `%`, `.` or `..` a URL parser would rewrite
        let component = |p: &str| {
            let edge = |c: Option<u8>| c.is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
            edge(p.bytes().next())
                && edge(p.bytes().last())
                && p.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'.' | b'_' | b'-'))
                && !p.contains("..")
        };
        let tag_ok = |t: &str| {
            t.len() <= 128
                && t.bytes().next().is_some_and(|c| c.is_ascii_alphanumeric() || c == b'_')
                && t.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'_' | b'-'))
        };
        let host_ok = registry.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b':'));
        if repository.is_empty() || !repository.split('/').all(component) || !tag.as_deref().is_none_or(tag_ok) || !host_ok {
            return Err(bad());
        }
        let repository =
            if registry == "docker.io" && !repository.contains('/') { format!("library/{repository}") } else { repository.to_owned() };
        Ok(Self { registry, repository, tag, digest })
    }

    /// `registry/repository`: `alpine` is `docker.io/library/alpine`.
    pub fn name(&self) -> String {
        format!("{}/{}", self.registry, self.repository)
    }

    /// The whole reference, Docker Hub's short names spelled out and the tag
    /// `latest` when it has neither: what a rule of allowed sources reads.
    pub fn canonical(&self) -> String {
        let tag = match (&self.tag, &self.digest) {
            (Some(t), _) => format!(":{t}"),
            (None, Some(_)) => String::new(),
            (None, None) => ":latest".into(),
        };
        let digest = self.digest.as_deref().map(|d| format!("@{d}")).unwrap_or_default();
        format!("{}{tag}{digest}", self.name())
    }

    /// What `manifests/<…>` takes: the digest, else the tag (`latest` without one).
    pub fn reference(&self) -> &str {
        self.digest.as_deref().or(self.tag.as_deref()).unwrap_or("latest")
    }

    /// The registry's API host: Docker Hub's is not `docker.io`.
    pub fn api_host(&self) -> &str {
        if self.registry == "docker.io" { "registry-1.docker.io" } else { &self.registry }
    }
}

/// A manifest or an index, as the registry sent it.
#[derive(Debug, Clone)]
pub struct Manifest {
    pub media_type: String,
    pub body: Vec<u8>,
    /// Of `body`.
    pub digest: String,
}

impl Manifest {
    pub fn is_index(&self) -> bool {
        self.media_type == OCI_INDEX || self.media_type == DOCKER_LIST
    }

    pub fn json(&self) -> anyhow::Result<Value> {
        serde_json::from_slice(&self.body).context("the manifest is not JSON")
    }
}

/// A layer of an image manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layer {
    pub digest: String,
    pub size: u64,
    pub media_type: String,
}

/// The layers of an image manifest, in order.
pub fn layers(m: &Manifest) -> anyhow::Result<Vec<Layer>> {
    let doc = m.json()?;
    let mut out = Vec::new();
    for l in doc.get("layers").and_then(Value::as_array).context("a manifest without layers")? {
        let digest = l.get("digest").and_then(Value::as_str).filter(|d| valid_digest(d)).context("a layer without a sha256 digest")?;
        out.push(Layer {
            digest: digest.to_owned(),
            size: l.get("size").and_then(Value::as_u64).context("a layer without a size")?,
            media_type: l.get("mediaType").and_then(Value::as_str).unwrap_or_default().to_owned(),
        });
    }
    Ok(out)
}

/// The digest of the manifest an index gives for `os`/`arch` (`amd64`,
/// `arm64`…, as Go names them).
pub fn platform(index: &Manifest, os: &str, arch: &str) -> anyhow::Result<Option<String>> {
    let doc = index.json()?;
    Ok(doc.get("manifests").and_then(Value::as_array).into_iter().flatten().find_map(|m| {
        let of = |key: &str| m.get("platform")?.get(key)?.as_str();
        (of("os") == Some(os) && of("architecture") == Some(arch))
            .then(|| m.get("digest").and_then(Value::as_str).filter(|d| valid_digest(d)).map(str::to_owned))
            .flatten()
    }))
}

/// Go's name for this machine's architecture.
pub fn go_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "x86" => "386",
        "powerpc64" => "ppc64le",
        other => other,
    }
}

/// Credentials for one registry.
#[derive(Clone)]
pub struct Credentials {
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for Credentials {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Credentials").field("username", &self.username).finish_non_exhaustive()
    }
}

/// A client for one repository. The first request that is refused reads
/// the challenge, then every request carries what it asked for.
pub struct Client {
    http: reqwest::Client,
    base: String,
    repository: String,
    credentials: Option<Credentials>,
    auth: Option<String>,
    guard: Option<Guard>,
}

/// Whether a URL may be requested (the registry's, the token realm's);
/// refused: [`REFUSED`].
pub type Guard = std::sync::Arc<dyn Fn(&url::Url) -> bool + Send + Sync>;

/// The error of a URL its [`Guard`] refused.
pub const REFUSED: &str = "refused: an internal address";

impl Client {
    /// `base`: `https://host` (or `http://` for a registry without TLS).
    pub fn new(http: reqwest::Client, base: &str, repository: &str, credentials: Option<Credentials>) -> Self {
        Self { http, base: base.trim_end_matches('/').to_owned(), repository: repository.to_owned(), credentials, auth: None, guard: None }
    }

    /// Check each URL with `guard` before requesting it (the HTTP client's
    /// resolver and redirect policy cover names and redirects).
    pub fn with_guard(mut self, guard: Guard) -> Self {
        self.guard = Some(guard);
        self
    }

    fn check(&self, url: &url::Url) -> anyhow::Result<()> {
        match &self.guard {
            Some(g) if !g(url) => bail!(REFUSED),
            _ => Ok(()),
        }
    }

    /// For an image: `https://`, or `http://` when `plain_http` says so for its host.
    pub fn for_image(http: reqwest::Client, image: &ImageRef, plain_http: bool, credentials: Option<Credentials>) -> Self {
        let scheme = if plain_http { "http" } else { "https" };
        Self::new(http, &format!("{scheme}://{}", image.api_host()), &image.repository, credentials)
    }

    pub fn repository(&self) -> &str {
        &self.repository
    }

    async fn send(&mut self, method: reqwest::Method, path: &str, accept: &str) -> anyhow::Result<reqwest::Response> {
        let url = format!("{}/v2/{}/{path}", self.base, self.repository);
        self.check(&url::Url::parse(&url).context("not a URL")?)?;
        for _ in 0..2 {
            let mut req = self.http.request(method.clone(), &url).header(reqwest::header::ACCEPT, accept);
            if let Some(a) = &self.auth {
                req = req.header(reqwest::header::AUTHORIZATION, a);
            }
            let r = req.send().await.with_context(|| url.clone())?;
            if r.status() == reqwest::StatusCode::UNAUTHORIZED && self.auth.is_none() {
                let challenge = r.headers().get(reqwest::header::WWW_AUTHENTICATE).and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
                self.auth = Some(self.authorize(&challenge).await?);
                continue;
            }
            match r.status() {
                s if s.is_success() => return Ok(r),
                reqwest::StatusCode::UNAUTHORIZED | reqwest::StatusCode::FORBIDDEN => {
                    let who = if self.credentials.is_some() { "with the credentials given" } else { "without credentials" };
                    bail!("{url}: refused {who} ({})", r.status())
                }
                s => bail!("{url}: {s}"),
            }
        }
        bail!("{url}: refused")
    }

    /// The `Authorization` header a challenge asks for.
    async fn authorize(&self, challenge: &str) -> anyhow::Result<String> {
        let (scheme, params) = parse_challenge(challenge).context("the registry asked for credentials it didn't describe")?;
        if scheme == "basic" {
            let c = self.credentials.as_ref().context("the registry asks for credentials")?;
            return Ok(format!("Basic {}", basic(&c.username, &c.password)));
        }
        let realm = params.iter().find(|(k, _)| k == "realm").map(|(_, v)| v.clone()).context("no realm in the challenge")?;
        let mut url = url::Url::parse(&realm).context("the challenge's realm is no URL")?;
        {
            let mut q = url.query_pairs_mut();
            for (_, v) in params.iter().filter(|(k, _)| k == "service") {
                q.append_pair("service", v);
            }
            q.append_pair("scope", &format!("repository:{}:pull", self.repository));
        }
        self.check(&url)?;
        let mut req = self.http.get(url);
        if let Some(c) = &self.credentials {
            req = req.basic_auth(&c.username, Some(&c.password));
        }
        let r = req.send().await?;
        if !r.status().is_success() {
            bail!("token: {}", r.status());
        }
        let v: Value = r.json().await?;
        let token = ["token", "access_token"].iter().find_map(|k| v.get(k)?.as_str()).context("no token in the answer")?;
        Ok(format!("Bearer {token}"))
    }

    pub async fn get(&mut self, path: &str, accept: &str) -> anyhow::Result<reqwest::Response> {
        self.send(reqwest::Method::GET, path, accept).await
    }

    /// The manifest (or index) at `reference`, a tag or a digest; refused
    /// when it isn't the digest asked for.
    pub async fn manifest(&mut self, reference: &str) -> anyhow::Result<Manifest> {
        self.manifest_as(reference, MANIFEST_TYPES).await
    }

    /// [`Self::manifest`], asking for the types of `accept` only.
    pub async fn manifest_as(&mut self, reference: &str, accept: &str) -> anyhow::Result<Manifest> {
        let r = self.get(&format!("manifests/{reference}"), accept).await?;
        let media_type = r
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.split(';').next().unwrap_or(v).trim().to_owned())
            .unwrap_or_default();
        if r.content_length().is_some_and(|n| n > MAX_MANIFEST as u64) {
            bail!("manifest too large");
        }
        let body = read_up_to(r, MAX_MANIFEST).await?.context("manifest too large")?;
        let digest = sha256_ref(&body);
        if reference.starts_with("sha256:") && reference != digest {
            bail!("the registry sent another manifest than {reference}");
        }
        // a registry that names no type: the document's own field
        let media_type = if media_type.is_empty() || media_type == "application/json" {
            serde_json::from_slice::<Value>(&body).ok().and_then(|v| v.get("mediaType")?.as_str().map(str::to_owned)).unwrap_or(media_type)
        } else {
            media_type
        };
        Ok(Manifest { media_type, body, digest })
    }

    /// The digest a tag points at now: `Docker-Content-Digest` of a HEAD,
    /// else the manifest's own.
    pub async fn resolve(&mut self, tag: &str) -> anyhow::Result<String> {
        if let Ok(r) = self.send(reqwest::Method::HEAD, &format!("manifests/{tag}"), MANIFEST_TYPES).await
            && let Some(d) = r.headers().get("docker-content-digest").and_then(|v| v.to_str().ok()).filter(|d| valid_digest(d))
        {
            return Ok(d.to_owned());
        }
        Ok(self.manifest(tag).await?.digest)
    }

    /// All the repository's tags, in the registry's order.
    pub async fn tags(&mut self) -> anyhow::Result<Vec<String>> {
        let mut tags = Vec::new();
        let mut left = MAX_TAGS;
        // no page size at first: some registries then give everything. Those that page are
        // asked for larger pages, unless they refuse them
        let mut r = self.get("tags/list", "application/json").await?;
        let mut larger = true;
        for _ in 0..MAX_TAGS_PAGES {
            let next = r.headers().get(reqwest::header::LINK).and_then(|v| v.to_str().ok()).and_then(next_page);
            let body = read_up_to(r, left).await?.context("too many tags")?;
            left = left.saturating_sub(body.len());
            let doc: Value = serde_json::from_slice(&body).context("the list of tags is not JSON")?;
            // `null` for none
            tags.extend(doc.get("tags").and_then(Value::as_array).into_iter().flatten().filter_map(|t| t.as_str().map(str::to_owned)));
            let Some(query) = next else { return Ok(tags) };
            let page =
                if larger { self.get(&format!("tags/list?{}", with_page_size(&query)), "application/json").await.ok() } else { None };
            r = match page {
                Some(r) => r,
                None => {
                    larger = false;
                    self.get(&format!("tags/list?{query}"), "application/json").await?
                }
            };
        }
        bail!("too many tags")
    }

    /// A blob, to stream.
    pub async fn blob(&mut self, digest: &str) -> anyhow::Result<reqwest::Response> {
        self.get(&format!("blobs/{digest}"), "*/*").await
    }
}

/// A body, unless it is larger than `max`.
async fn read_up_to(r: reqwest::Response, max: usize) -> anyhow::Result<Option<Vec<u8>>> {
    let mut body = Vec::new();
    let mut chunks = r.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        body.extend_from_slice(&chunk?);
        if body.len() > max {
            return Ok(None);
        }
    }
    Ok(Some(body))
}

/// The query of the next page a `Link` names. Only the query: the next page is of the same
/// repository, whatever the address says.
fn next_page(link: &str) -> Option<String> {
    let next = link.split(',').find(|l| l.contains("rel=\"next\"") || l.contains("rel=next"))?;
    let address = next.split_once('<')?.1.split_once('>')?.0;
    Some(address.split_once('?')?.1.to_owned())
}

/// A page's query, for 1000 tags.
fn with_page_size(query: &str) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    out.extend_pairs(url::form_urlencoded::parse(query.as_bytes()).filter(|(k, _)| k != "n"));
    out.append_pair("n", "1000").finish()
}

/// `user:password` in base64, as HTTP Basic authentication sends it.
pub fn basic(user: &str, password: &str) -> String {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD.encode(format!("{user}:{password}"))
}

/// `Bearer realm="…",service="…"` as its scheme (lowercase) and pairs
/// (values quoted or not, commas inside quotes kept: `scope="a:pull,push"`).
pub fn parse_challenge(h: &str) -> Option<(String, Vec<(String, String)>)> {
    let h = h.trim();
    let (scheme, rest) = h.split_once(char::is_whitespace).unwrap_or((h, ""));
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "bearer" && scheme != "basic" {
        return None;
    }
    let mut out = Vec::new();
    let mut chars = rest.trim().chars().peekable();
    loop {
        while chars.next_if(|c| c.is_whitespace() || *c == ',').is_some() {}
        let key: String = std::iter::from_fn(|| chars.next_if(|c| *c != '=' && *c != ',')).collect();
        if key.trim().is_empty() {
            break;
        }
        chars.next_if_eq(&'=')?;
        let value: String = if chars.next_if_eq(&'"').is_some() {
            let mut v = String::new();
            loop {
                match chars.next()? {
                    '\\' => v.push(chars.next()?),
                    '"' => break,
                    c => v.push(c),
                }
            }
            v
        } else {
            std::iter::from_fn(|| chars.next_if(|c| *c != ',')).collect::<String>().trim().to_owned()
        };
        out.push((key.trim().to_ascii_lowercase(), value));
    }
    Some((scheme, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn images_are_named_in_full() {
        let d = format!("sha256:{}", "a".repeat(64));
        assert_eq!(ImageRef::parse("alpine:3").unwrap().canonical(), "docker.io/library/alpine:3");
        assert_eq!(ImageRef::parse("alpine").unwrap().canonical(), "docker.io/library/alpine:latest");
        assert_eq!(ImageRef::parse(&format!("ghcr.io/o/i@{d}")).unwrap().canonical(), format!("ghcr.io/o/i@{d}"));
        assert_eq!(ImageRef::parse(&format!("localhost:5000/i:1@{d}")).unwrap().canonical(), format!("localhost:5000/i:1@{d}"));
        assert_eq!(ImageRef::parse("o/i:1").unwrap().name(), "docker.io/o/i");
    }

    #[test]
    fn references_follow_the_name_grammar() {
        for bad in [
            "registry.example.com/functions-x/%2e%2e/other/f:1",
            "registry.example.com/functions-x/../other/f:1",
            "registry.example.com/functions-x/./f:1",
            "registry.example.com/Functions/f:1",
            "registry.example.com/f/-x:1",
            "registry.example.com/f/x.:1",
            "registry.example.com/f/x:%31",
            "registry.example.com/f/x:.1",
            "regi%73try.example.com/f/x:1",
        ] {
            assert!(ImageRef::parse(bad).is_err(), "{bad}");
        }
        assert!(ImageRef::parse("registry.example.com:5000/f/ruff_x.y-z:1.2_rc-1").is_ok());
        assert!(ImageRef::parse("alpine:3.20").is_ok());
    }

    const D: &str = "sha256:0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn references() {
        let r = ImageRef::parse("alpine:3").unwrap();
        assert_eq!(
            (r.registry.as_str(), r.repository.as_str(), r.reference(), r.api_host()),
            ("docker.io", "library/alpine", "3", "registry-1.docker.io")
        );
        let r = ImageRef::parse(&format!("localhost:5000/f/ruff:1@{D}")).unwrap();
        assert_eq!(
            (r.registry.as_str(), r.repository.as_str(), r.tag.as_deref(), r.reference()),
            ("localhost:5000", "f/ruff", Some("1"), D)
        );
        assert_eq!(ImageRef::parse("ghcr.io/o/x").unwrap().reference(), "latest");
        assert!(ImageRef::parse("ghcr.io/o/x@sha256:00").is_err());
        assert!(ImageRef::parse("ghcr.io/../x:1").is_err());
        assert!(ImageRef::parse("a b").is_err());
        assert_eq!(registry_key("https://index.docker.io/v1/"), "docker.io");
        assert_eq!(registry_of("library/alpine"), "docker.io");
        assert_eq!(registry_of("ghcr.io/o/i:1@sha256:ab"), "ghcr.io");
    }

    #[test]
    fn challenges() {
        let (s, p) = parse_challenge(r#"Bearer realm="https://auth.example/token",service="reg",scope="repository:a:pull,push""#).unwrap();
        assert_eq!(s, "bearer");
        assert_eq!(p[2], ("scope".into(), "repository:a:pull,push".into()));
        assert_eq!(parse_challenge("Basic realm=\"x\"").unwrap().0, "basic");
        assert_eq!(parse_challenge("Basic").unwrap(), ("basic".into(), vec![]));
        assert!(parse_challenge("Negotiate abc").is_none());
        // the scheme in another case, a value unquoted
        let (_, p) = parse_challenge(r#"bearer realm="https://r/token",service=r"#).unwrap();
        assert_eq!(p, [("realm".into(), "https://r/token".into()), ("service".into(), "r".into())]);
        assert_eq!(basic("gitlab-ci-token", "abc"), "Z2l0bGFiLWNpLXRva2VuOmFiYw==");
    }

    #[test]
    fn the_next_page_is_of_the_same_repository() {
        assert_eq!(next_page(r#"</v2/o/i/tags/list?last=1.2&n=100>; rel="next""#).as_deref(), Some("last=1.2&n=100"));
        assert_eq!(next_page(r#"<https://elsewhere.example/x?n=0&last=a%2Bb>; rel="next""#).as_deref(), Some("n=0&last=a%2Bb"));
        assert_eq!(with_page_size("n=0&last=a%2Bb"), "last=a%2Bb&n=1000");
        assert_eq!(next_page(r#"</v2/o/i/tags/list?last=1>; rel="prev""#), None);
    }

    #[test]
    fn indexes_and_layers() {
        let index = Manifest {
            media_type: OCI_INDEX.into(),
            body: format!(
                r#"{{"manifests":[{{"digest":"{D}","platform":{{"os":"linux","architecture":"arm64"}}}},{{"digest":"sha256:x","platform":{{"os":"linux","architecture":"amd64"}}}}]}}"#
            )
            .into_bytes(),
            digest: String::new(),
        };
        assert!(index.is_index());
        assert_eq!(platform(&index, "linux", "arm64").unwrap().as_deref(), Some(D));
        // a digest that isn't one is no answer
        assert_eq!(platform(&index, "linux", "amd64").unwrap(), None);
        let m = Manifest {
            media_type: OCI_MANIFEST.into(),
            body: format!(r#"{{"layers":[{{"digest":"{D}","size":3,"mediaType":"application/vnd.oci.image.layer.v1.tar+gzip"}}]}}"#)
                .into_bytes(),
            digest: String::new(),
        };
        assert_eq!(layers(&m).unwrap()[0].size, 3);
        assert!(valid_digest(D) && !valid_digest("sha256:AB"));
    }
}
