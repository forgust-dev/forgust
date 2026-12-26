//! Webhooks: signed with HMAC-SHA256 (`X-Forgust-Signature`, and as Standard
//! Webhooks says when the secret is one of its own) and by the instance's keys
//! ([`message_signatures`]), delivered by workers with retries, and
//! refused for private, loopback and link-local addresses (SSRF).

use std::net::{IpAddr, SocketAddr};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use forgust_db::projects::Project;
use hmac::{Hmac, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::error::{ApiError, ApiResult};
use crate::jobs::DeliverWebhook;
use crate::services::message_signatures;
use crate::services::stored_secrets::{self, Owner};
use crate::state::AppState;

/// `confidential_issue` and `confidential_note` carry what only a project's
/// members see (confidential issues, internal comments): a hook gets them only
/// when it asks for them.
pub const EVENTS: &[&str] =
    &["push", "merge_request", "issue", "confidential_issue", "note", "confidential_note", "release", "pipeline", "build"];

/// GitLab's `X-Gitlab-Event` for an event, for receivers written for GitLab.
pub fn gitlab_event(event: &str) -> &'static str {
    match event {
        "push" => "Push Hook",
        "merge_request" => "Merge Request Hook",
        "issue" => "Issue Hook",
        "confidential_issue" => "Confidential Issue Hook",
        "note" => "Note Hook",
        "confidential_note" => "Confidential Note Hook",
        "release" => "Release Hook",
        "pipeline" => "Pipeline Hook",
        "build" => "Job Hook",
        _ => "System Hook",
    }
}
pub const MAX_ATTEMPTS: i32 = 5;

/// Queue a delivery to every hook (project and ancestor groups) that wants `event`.
pub async fn emit(state: &AppState, p: &Project, event: &str, payload: Value) {
    let r: anyhow::Result<()> = async {
        let hooks = forgust_db::webhooks::for_event(&state.db, p.id, event).await?;
        if hooks.is_empty() {
            return Ok(());
        }
        let mut tx = state.db.begin().await?;
        for h in hooks {
            let id = forgust_db::webhooks::create_delivery(&mut *tx, h.id, event, &payload).await?;
            state.jobs.enqueue(&mut tx, DeliverWebhook { delivery_id: id }.request()).await?;
        }
        tx.commit().await?;
        Ok(())
    }
    .await;
    if let Err(e) = r {
        tracing::warn!(project = p.id, event, error = %e, "webhook not queued");
    }
}

/// [`emit`] `event` (`issue`, `note`), or its `confidential_` twin when only the
/// project's members may read the payload: a hook chooses to get those. The
/// payload's `event_type` names the one sent.
pub async fn emit_members_only(state: &AppState, p: &Project, event: &str, members_only: bool, mut payload: Value) {
    let event = if members_only { format!("confidential_{event}") } else { event.to_string() };
    payload["event_type"] = Value::from(event.as_str());
    emit(state, p, &event, payload).await;
}

pub fn validate_url(raw: &str) -> ApiResult<url::Url> {
    let u = url::Url::parse(raw).map_err(|_| ApiError::bad("invalid URL"))?;
    if !matches!(u.scheme(), "http" | "https") || u.host_str().is_none() || !u.username().is_empty() {
        return Err(ApiError::bad("webhook URLs must be http(s) without credentials"));
    }
    Ok(u)
}

fn is_internal(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (o[1] & 0xc0) == 64) // carrier-grade NAT 100.64/10
                || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
                || o[0] >= 240
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_internal(IpAddr::V4(v4));
            }
            let s = v6.segments();
            let embedded = |hi: u16, lo: u16| std::net::Ipv4Addr::new((hi >> 8) as u8, hi as u8, (lo >> 8) as u8, lo as u8);
            // IPv4 carried inside IPv6: NAT64 (64:ff9b::/96 and the local-use
            // 64:ff9b:1::/48), 6to4 (2002::/16) and Teredo (2001::/32, client
            // address inverted) reach the IPv4 address they embed
            if s[0] == 0x64 && s[1] == 0xff9b && (s[2..6] == [0, 0, 0, 0] || s[2] == 1) {
                return s[2] == 1 || is_internal(IpAddr::V4(embedded(s[6], s[7])));
            }
            if s[0] == 0x2002 {
                return is_internal(IpAddr::V4(embedded(s[1], s[2])));
            }
            if s[0] == 0x2001 && s[1] == 0 {
                return is_internal(IpAddr::V4(embedded(!s[6], !s[7])));
            }
            v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link local
                || (s[0] & 0xffc0) == 0xfec0 // site local (deprecated)
                || (s[0] == 0x100 && s[1..4] == [0, 0, 0]) // discard-only 100::/64
                || (s[0] == 0x2001 && s[1] == 0xdb8) // documentation
                || s[..6] == [0, 0, 0, 0, 0, 0] // IPv4-compatible ::a.b.c.d (deprecated)
        }
    }
}

/// Resolve the host and pin the request to the checked addresses, so DNS cannot
/// change between the check and the connection.
pub(crate) async fn safe_addrs(u: &url::Url, allow_local: bool) -> Result<Vec<SocketAddr>, String> {
    let host = u.host_str().ok_or("no host")?;
    let port = u.port_or_known_default().ok_or("no port")?;
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port)).await.map_err(|e| format!("DNS: {e}"))?.collect();
    if addrs.is_empty() {
        return Err("host did not resolve".into());
    }
    if !allow_local && addrs.iter().any(|a| is_internal(a.ip())) {
        return Err("refused: the host resolves to an internal address".into());
    }
    Ok(addrs)
}

/// Whether `u` may be requested without connecting inside: a host that's an
/// IP address must be a public one (names go through [`PublicResolver`]).
pub(crate) fn public_literal(u: &url::Url) -> bool {
    match u.host() {
        Some(url::Host::Ipv4(ip)) => !is_internal(IpAddr::V4(ip)),
        Some(url::Host::Ipv6(ip)) => !is_internal(IpAddr::V6(ip)),
        Some(url::Host::Domain(_)) => true,
        None => false,
    }
}

/// A DNS resolver for clients that may only reach public addresses: a name
/// that resolves to an internal one is refused, as by [`safe_addrs`]. It
/// covers every connection of the client (redirects, token realms); IP
/// addresses don't go through it: check them with [`public_literal`].
pub(crate) struct PublicResolver;

impl reqwest::dns::Resolve for PublicResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0)).await?.collect();
            if addrs.is_empty() || addrs.iter().any(|a| is_internal(a.ip())) {
                return Err(forgust_oci::REFUSED.into());
            }
            Ok(Box::new(addrs.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// `b` reaching public addresses only: names through [`PublicResolver`],
/// redirects to an internal address refused.
pub(crate) fn public_only(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    b.dns_resolver(std::sync::Arc::new(PublicResolver)).redirect(reqwest::redirect::Policy::custom(|attempt| {
        if attempt.previous().len() >= 10 {
            attempt.error("too many redirects")
        } else if !public_literal(attempt.url()) {
            attempt.error(forgust_oci::REFUSED)
        } else {
            attempt.follow()
        }
    }))
}

/// `resp`'s body, refused past `max_bytes` without reading the rest.
pub async fn read_capped(resp: reqwest::Response, max_bytes: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    let mut stream = resp.bytes_stream();
    use futures::StreamExt;
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|e| e.to_string())?;
        if body.len() + chunk.len() > max_bytes {
            return Err(format!("larger than {max_bytes} bytes"));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

/// An image for the Markdown image proxy: http(s) only, internal addresses
/// refused at every hop (up to 3 redirects), `image/*` only, at most `max_bytes`.
pub async fn fetch_image(state: &AppState, raw: &str, max_bytes: usize) -> Result<(String, Vec<u8>), String> {
    let mut url = validate_url(raw).map_err(|e| e.to_string())?;
    for _ in 0..4 {
        // its own switch, not `webhooks_allow_local`: that one trusts
        // Maintainers' webhooks, not every comment's images
        let addrs = safe_addrs(&url, state.cfg.features.image_proxy_allow_local).await?;
        let host = url.host_str().unwrap_or_default().to_string();
        let client = crate::tls::http_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| e.to_string())?;
        let resp = client
            .get(url.clone())
            .header("user-agent", concat!("Forgust-image-proxy/", env!("CARGO_PKG_VERSION")))
            .header("accept", "image/*")
            .send()
            .await
            .map_err(|e| e.to_string())?;
        if resp.status().is_redirection() {
            let loc = resp.headers().get("location").and_then(|v| v.to_str().ok()).ok_or("redirect without a location")?;
            url = validate_url(url.join(loc).map_err(|e| e.to_string())?.as_str()).map_err(|e| e.to_string())?;
            continue;
        }
        if !resp.status().is_success() {
            return Err(format!("HTTP {}", resp.status().as_u16()));
        }
        let ctype = resp.headers().get("content-type").and_then(|v| v.to_str().ok()).unwrap_or("").to_ascii_lowercase();
        let ctype = ctype.split(';').next().unwrap_or("").trim().to_string();
        if !ctype.starts_with("image/") {
            return Err(format!("not an image ({ctype})"));
        }
        if resp.content_length().is_some_and(|n| n as usize > max_bytes) {
            return Err(format!("larger than {max_bytes} bytes"));
        }
        let mut body = Vec::new();
        let mut stream = resp.bytes_stream();
        use futures::StreamExt;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|e| e.to_string())?;
            if body.len() + chunk.len() > max_bytes {
                return Err(format!("larger than {max_bytes} bytes"));
            }
            body.extend_from_slice(&chunk);
        }
        return Ok((ctype, body));
    }
    Err("too many redirects".into())
}

pub fn sign(secret: &str, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(secret.as_bytes()).expect("any key length works");
    mac.update(body);
    format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
}

/// What a Standard Webhooks secret starts with; the key follows, in base64.
const STANDARD_SECRET: &str = "whsec_";

/// The key of a Standard Webhooks secret (`whsec_` and 24 to 64 bytes in
/// base64); None for any other secret. A malformed one is an error: its
/// deliveries would go without the signature the receiver checks.
pub fn standard_key(secret: &str) -> ApiResult<Option<Vec<u8>>> {
    let Some(key) = secret.strip_prefix(STANDARD_SECRET) else { return Ok(None) };
    match STANDARD.decode(key) {
        Ok(key) if (24..=64).contains(&key.len()) => Ok(Some(key)),
        _ => Err(ApiError::bad("a whsec_ secret must be followed by 24 to 64 bytes in base64")),
    }
}

/// The `webhook-signature` of a delivery (<https://www.standardwebhooks.com>),
/// with the key of [`standard_key`].
pub fn sign_standard(key: &[u8], id: &str, timestamp: i64, body: &[u8]) -> String {
    let mut mac = <Hmac<Sha256> as hmac::KeyInit>::new_from_slice(key).expect("any key length works");
    mac.update(format!("{id}.{timestamp}.").as_bytes());
    mac.update(body);
    format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()))
}

/// The `webhook-id` of a delivery, the same for each attempt. Deliveries are
/// numbered from 1 on every instance: a hash of its address tells apart those
/// of two instances (the address itself has dots, which an id may not have).
fn message_id(external_url: &str, delivery_id: i64) -> String {
    let instance = hex::encode(&Sha256::digest(external_url.as_bytes())[..6]);
    format!("msg_{instance}_{delivery_id}")
}

/// Deliveries deleted per statement, and statements per cleanup: a backlog
/// (every delivery used to be kept) goes over several cleanups.
const PRUNE_BATCH: i64 = 5_000;
const PRUNE_BATCHES: usize = 100;

/// Delete the finished deliveries past those each hook's page lists
/// (`webhooks::KEPT_DELIVERIES`). Returns how many went.
pub async fn prune_deliveries(state: &AppState) -> anyhow::Result<u64> {
    let mut pruned = 0;
    for _ in 0..PRUNE_BATCHES {
        let n = forgust_db::webhooks::prune_deliveries(&state.db, PRUNE_BATCH).await?;
        pruned += n;
        if n < PRUNE_BATCH as u64 {
            break;
        }
    }
    Ok(pruned)
}

/// Deliver one queued delivery (worker). Returns Err to make the job retry.
pub async fn deliver(state: &AppState, delivery_id: i64) -> anyhow::Result<()> {
    let Some(d) = forgust_db::webhooks::pending_delivery(&state.db, delivery_id).await? else { return Ok(()) };
    let (event, payload) = (d.event, d.payload);
    let Some(hook) = forgust_db::webhooks::find(&state.db, d.webhook_id).await? else { return Ok(()) };
    // turned off since it was queued
    if !hook.enabled {
        let why = Some("not sent: the webhook is off");
        return Ok(forgust_db::webhooks::record_attempt(&state.db, delivery_id, false, true, None, why, 0).await?);
    }
    // a chat app gets one message, and nothing for what would only be noise
    let body = if hook.format == "generic" {
        serde_json::to_vec(&payload)?
    } else {
        match super::chat::render(&hook.format, &event, &payload) {
            Some(msg) => serde_json::to_vec(&msg)?,
            None => {
                forgust_db::webhooks::record_attempt(
                    &state.db,
                    delivery_id,
                    true,
                    false,
                    None,
                    Some("not sent: nothing to tell the channel"),
                    0,
                )
                .await?;
                return Ok(());
            }
        }
    };
    let start = Instant::now();
    // why a signature is missing, for the delivery log: the instance's keys can't be
    // read, or a malformed secret (older than the check on creation, or changed in
    // the secret storage). Sent all the same: the receiver may check another, or none
    let mut unsigned: Vec<String> = Vec::new();
    let attempt: Result<u16, String> = async {
        let url = validate_url(&hook.url).map_err(|e| e.to_string())?;
        let addrs = safe_addrs(&url, state.cfg.features.webhooks_allow_local).await?;
        let host = url.host_str().unwrap_or_default().to_string();
        let client = crate::tls::http_client()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(10))
            .resolve_to_addrs(&host, &addrs)
            .build()
            .map_err(|e| e.to_string())?;
        // the instance's keys sign the hook's id too: another project's hook can
        // send to the same receiver, with a signature as good
        let (hook_id, delivery) = (hook.id.to_string(), delivery_id.to_string());
        let headers = [
            ("content-type", "application/json"),
            ("x-forgust-event", &event),
            ("x-gitlab-event", gitlab_event(&event)),
            ("x-forgust-hook-id", &hook_id),
            ("x-forgust-delivery", &delivery),
        ];
        let mut req = client.post(url.clone()).header("user-agent", concat!("Forgust-Hookshot/", env!("CARGO_PKG_VERSION")));
        for (name, value) in headers {
            req = req.header(name, value);
        }
        // chat apps check nothing
        if hook.format == "generic" {
            match message_signatures::sign_post(state, &url, &headers, &body).await {
                Ok(signed) => {
                    for (name, value) in signed {
                        req = req.header(name, value);
                    }
                }
                Err(e) => unsigned.push(format!("no signature: {e:#}")),
            }
        }
        if let Some(sealed) = &hook.secret_enc {
            let owner = hook.project_id.map_or(Owner::Group, Owner::Project);
            let secret = stored_secrets::open(state, owner, sealed).await.map_err(|e| format!("secret: {e:#}"))?;
            req = req.header("x-forgust-signature", sign(&secret, &body));
            match standard_key(&secret) {
                Ok(Some(key)) => {
                    let id = message_id(&state.cfg.server.external_url, delivery_id);
                    // the attempt's time, not the event's: receivers refuse old ones
                    let timestamp = chrono::Utc::now().timestamp();
                    let signature = sign_standard(&key, &id, timestamp, &body);
                    req = req.header("webhook-id", id).header("webhook-timestamp", timestamp).header("webhook-signature", signature);
                }
                Ok(None) => {}
                Err(e) => unsigned.push(format!("no webhook-signature: {e}")),
            }
        }
        let resp = req.body(body.clone()).send().await.map_err(|e| e.to_string())?;
        Ok(resp.status().as_u16())
    }
    .await;
    let ms = start.elapsed().as_millis().min(i32::MAX as u128) as i32;
    let last = d.attempts + 1 >= MAX_ATTEMPTS;
    match attempt {
        Ok(code) if (200..300).contains(&code) => {
            let error = (!unsigned.is_empty()).then(|| unsigned.join("; "));
            forgust_db::webhooks::record_attempt(&state.db, delivery_id, true, false, Some(code as i32), error.as_deref(), ms).await?;
            metrics::counter!("forgust_webhook_deliveries_total", "result" => "delivered").increment(1);
            Ok(())
        }
        Ok(code) => {
            unsigned.insert(0, "non-2xx response".into());
            let error = unsigned.join("; ");
            forgust_db::webhooks::record_attempt(&state.db, delivery_id, false, last, Some(code as i32), Some(&error), ms).await?;
            metrics::counter!("forgust_webhook_deliveries_total", "result" => "failed").increment(1);
            if last { Ok(()) } else { anyhow::bail!("HTTP {code}") }
        }
        Err(e) => {
            let refused = e.starts_with("refused");
            forgust_db::webhooks::record_attempt(&state.db, delivery_id, false, last || refused, None, Some(&e), ms).await?;
            metrics::counter!("forgust_webhook_deliveries_total", "result" => "failed").increment(1);
            if last || refused { Ok(()) } else { anyhow::bail!(e) }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signature_unchanged() {
        // receivers check this header: the value from the previous hmac version
        assert_eq!(sign("whsec", b"{\"a\":1}"), "sha256=19373ef0e8c66f206e49d251e4402291615bbce6ef00922e94a47a213fb76ee1");
    }

    #[test]
    fn standard_signature_is_the_reference_one() {
        // from the tests of the Standard Webhooks libraries
        let key = standard_key("whsec_MfKQ9r8GKYqrTwjUPD8ILPZIo2LaLaSw").unwrap().unwrap();
        assert_eq!(
            sign_standard(&key, "msg_p5jXN8AQM9LWM0D4loKWxJek", 1614265330, b"{\"test\": 2432232314}"),
            "v1,g0hM9SsE+OTPJTGt/tmIKtSyZlE3uFJELVlNIOLJ1OE="
        );
    }

    #[test]
    fn standard_secrets_are_told_apart() {
        let of = |n: usize| format!("whsec_{}", STANDARD.encode(vec![7u8; n]));
        for n in [24, 32, 64] {
            assert_eq!(standard_key(&of(n)).unwrap(), Some(vec![7u8; n]));
        }
        for bad in [of(23), of(65), "whsec_".into(), "whsec_not base64".into()] {
            assert!(standard_key(&bad).is_err(), "{bad}");
        }
        assert_eq!(standard_key("hunter2").unwrap(), None);
    }

    #[test]
    fn message_ids_differ_between_instances() {
        let id = message_id("https://git.example.com", 42);
        assert!(id.starts_with("msg_") && id.ends_with("_42") && !id.contains('.'), "{id}");
        assert_ne!(id, message_id("https://forge.example.org", 42));
    }

    #[test]
    fn internal_addresses_are_refused() {
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(is_internal(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111", "64:ff9b::5db8:d822", "2002:5db8:d822::1"] {
            assert!(!is_internal(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn ipv4_inside_ipv6_is_checked_too() {
        for ip in [
            "64:ff9b::7f00:1",                      // NAT64 of 127.0.0.1
            "64:ff9b::a9fe:a9fe",                   // NAT64 of 169.254.169.254
            "64:ff9b:1::1",                         // local-use NAT64
            "2002:7f00:1::1",                       // 6to4 of 127.0.0.1
            "2002:a00:1::",                         // 6to4 of 10.0.0.1
            "2001:0:4136:e378:8000:63bf:80ff:fffe", // Teredo of 127.0.0.1
            "::7f00:1",                             // IPv4-compatible 127.0.0.1
            "2001:db8::1",
            "fec0::1",
        ] {
            assert!(is_internal(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn signature_is_hmac_sha256() {
        // RFC 4231 test case 2
        assert_eq!(
            sign("Jefe", b"what do ya want for nothing?"),
            "sha256=5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
        );
        assert!(validate_url("ftp://x").is_err());
        assert!(validate_url("https://user:pw@example.com").is_err());
        assert!(validate_url("https://example.com/hook").is_ok());
    }
}
