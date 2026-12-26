//! The versions of an image an administrator may choose for the instance's own jobs (Renovate,
//! the scanners, the reviewer): the tags its registry has, asked only when they press the
//! button, never in the background. The registry is the one the image names, so an air-gapped
//! install asks its own mirror; images of this instance's registry are read here, without a
//! request. The image stays a text: one no registry answers for can still be typed.

use std::time::Duration;

use anyhow::Context;
use forgust_oci::{Client, Credentials, ImageRef};

use crate::auth::Principal;
use crate::error::{ApiError, ApiResult};
use crate::services::stored_secrets::{Owner, open};
use crate::state::AppState;

/// The most versions given, the newest first (renovate/renovate has some 48,000 tags).
const MAX_VERSIONS: usize = 500;
/// How long a registry has to give all its tags.
const TIMEOUT: Duration = Duration::from_secs(45);

/// The versions of `image`, the newest first, and whether older ones were left out.
/// `renovate`: asked with the credentials its runs pull with, when it is of the same registry.
pub async fn list(state: &AppState, principal: &Principal, image: &str, renovate: bool) -> ApiResult<(Vec<String>, bool)> {
    let image = ImageRef::parse(image.trim()).map_err(|e| ApiError::bad(e.to_string()))?;
    let tags = if crate::registry::is_ours(state, &image) {
        crate::registry::tag_names(state, principal, &image)
            .await
            .map_err(ApiError::Internal)?
            .ok_or_else(|| ApiError::bad(format!("this instance's registry has no image {}", image.name())))?
    } else {
        let credentials = if renovate { renovate_credentials(state, &image.registry).await? } else { None };
        let asked = tokio::time::timeout(TIMEOUT, ask(&image, credentials)).await;
        asked
            .unwrap_or_else(|_| Err(anyhow::anyhow!("no answer within {} seconds", TIMEOUT.as_secs())))
            .map_err(|e| ApiError::bad(format!("{} did not give its versions: {e:#}", image.registry)))?
    };
    Ok(choose(tags, image.tag.as_deref()))
}

async fn ask(image: &ImageRef, credentials: Option<Credentials>) -> anyhow::Result<Vec<String>> {
    let http = crate::tls::http_client()
        .connect_timeout(Duration::from_secs(10))
        .user_agent(concat!("forgust/", env!("CARGO_PKG_VERSION")))
        .build()
        .context("no HTTP client")?;
    Client::for_image(http, image, loopback(&image.registry), credentials).tags().await
}

/// A registry on this machine speaks http, as Docker has it.
fn loopback(registry: &str) -> bool {
    url::Url::parse(&format!("http://{registry}")).is_ok_and(|u| crate::oauth::is_loopback(&u))
}

/// The credentials Renovate's image is pulled with, for the registry they were saved for only.
async fn renovate_credentials(state: &AppState, registry: &str) -> ApiResult<Option<Credentials>> {
    let saved = super::renovate::config(state).await.map_err(ApiError::Internal)?.image;
    if !forgust_oci::registry_of(&saved).eq_ignore_ascii_case(registry) {
        return Ok(None);
    }
    let Some((username, sealed)) = forgust_db::renovate::image_pull(&state.db).await? else { return Ok(None) };
    let password = open(state, Owner::Instance, &sealed).await.map_err(|e| ApiError::bad(format!("{e:#}")))?;
    Ok(Some(Credentials { username, password }))
}

/// The words a pre-release's suffix starts with.
const PRE_RELEASES: [&str; 6] = ["rc", "alpha", "beta", "pre", "preview", "dev"];
/// A tag of one number this large is a date or a build, not a version.
const NO_VERSION: u64 = 10_000;

/// A tag that is a version: `v44.1.0-rc.1-alpine3.20` is 44.1.0 with a `v`, a pre-release, of
/// the variant `-alpine`. In this order, the newest is the greatest.
#[derive(PartialEq, Eq, PartialOrd, Ord)]
struct Version {
    numbers: Vec<u64>,
    /// Not a pre-release.
    stable: bool,
    /// The suffix's own: `rc.1` before `rc.2`, `alpine3.20` before `alpine3.21`.
    suffix_numbers: Vec<u64>,
    /// The suffix without its numbers nor what says a pre-release.
    variant: String,
    v: bool,
}

impl Version {
    fn parse(tag: &str) -> Option<Self> {
        let rest = tag.strip_prefix('v').unwrap_or(tag);
        let end = rest.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(rest.len());
        let (numbers, suffix) = rest.split_at(end);
        let numbers = numbers.split('.').map(|n| n.parse().ok()).collect::<Option<Vec<u64>>>()?;
        let first = suffix.trim_start_matches(['-', '.', '_']);
        let word = &first[..first.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(first.len())];
        let stable = !PRE_RELEASES.contains(&word.to_ascii_lowercase().as_str());
        // a pre-release's variant is what follows it
        let variant = if stable { suffix } else { first.find('-').map_or("", |at| &first[at..]) };
        Some(Version {
            numbers,
            stable,
            suffix_numbers: suffix.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).collect(),
            variant: variant.chars().filter(|c| !c.is_ascii_digit() && *c != '.').collect(),
            v: rest.len() < tag.len(),
        })
    }

    fn is_date_or_build(&self) -> bool {
        matches!(self.numbers[..], [n] if n >= NO_VERSION)
    }
}

/// The tags to choose from, the newest version first: those of the `current` tag's variant
/// (`-full`, `-alpine3.20`; pre-releases when it is one), else the plain versions, else, for an
/// image without any, its tags by name without the signatures. And whether some were left out.
fn choose(tags: Vec<String>, current: Option<&str>) -> (Vec<String>, bool) {
    let versions: Vec<(Version, &String)> = tags.iter().filter_map(|t| Version::parse(t).map(|v| (v, t))).collect();
    let of = |variant: &str, pre_releases: bool, v: Option<bool>, dates: bool| {
        let mut found: Vec<_> = versions
            .iter()
            .filter(|(x, _)| x.variant == variant && (x.stable || pre_releases) && (dates || !x.is_date_or_build()))
            .collect();
        // with a `v` or without: as asked, else as most are
        let v = v.unwrap_or_else(|| found.iter().filter(|(x, _)| x.v).count() * 2 > found.len());
        found.retain(|(x, _)| x.v == v);
        found.sort_unstable_by(|a, b| b.cmp(a));
        found.into_iter().map(|(_, t)| (*t).clone()).collect::<Vec<_>>()
    };
    let mut out = match current.and_then(Version::parse) {
        Some(c) => of(&c.variant, !c.stable, Some(c.v), c.is_date_or_build()),
        None => Vec::new(),
    };
    for (pre_releases, dates) in [(false, false), (true, true)] {
        if out.is_empty() {
            out = of("", pre_releases, None, dates);
        }
    }
    if out.is_empty() {
        out = tags.into_iter().filter(|t| !t.starts_with("sha256-")).collect();
        out.sort_unstable();
    }
    let more = out.len() > MAX_VERSIONS;
    out.truncate(MAX_VERSIONS);
    (out, more)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chosen(tags: &[&str], current: Option<&str>) -> Vec<String> {
        choose(tags.iter().map(|t| t.to_string()).collect(), current).0
    }

    #[test]
    fn the_newest_versions_of_the_same_variant_come_first() {
        let tags =
            ["0.9.0", "0.10.0", "0.10", "0.10.0-full", "0.9.0-full", "1.0.0-rc.1", "latest", "v0.11.0", "sha256-ab.sig", "7experimental"];
        assert_eq!(chosen(&tags, Some("0.9.0")), ["0.10.0", "0.10", "0.9.0"]);
        assert_eq!(chosen(&tags, Some("latest")), ["0.10.0", "0.10", "0.9.0"]);
        assert_eq!(chosen(&tags, None), ["0.10.0", "0.10", "0.9.0"]);
        assert_eq!(chosen(&tags, Some("0.1.0-full")), ["0.10.0-full", "0.9.0-full"]);
        assert_eq!(chosen(&["v1.2.0", "v1.10.0", "main"], None), ["v1.10.0", "v1.2.0"]);
        // no version at all: the names
        assert_eq!(chosen(&["main", "edge", "sha256-ab.sig"], Some("edge")), ["edge", "main"]);
    }

    #[test]
    fn a_variant_and_a_pre_release_go_on_to_the_next_versions() {
        let tags = ["1.0.0-rc.2", "1.0.0-rc.10", "1.0.0", "1.1.0", "1.2-alpine3.20", "1.3-alpine3.21", "1.3-alpine3.9"];
        assert_eq!(chosen(&tags, Some("1.0.0-rc.2")), ["1.1.0", "1.0.0", "1.0.0-rc.10", "1.0.0-rc.2"]);
        assert_eq!(chosen(&tags, Some("1.0.0")), ["1.1.0", "1.0.0"]);
        assert_eq!(chosen(&tags, Some("1.2-alpine3.20")), ["1.3-alpine3.21", "1.3-alpine3.9", "1.2-alpine3.20"]);
        assert_eq!(chosen(&["2.0.0-rc.1-alpine", "1.0.0-alpine"], Some("1.0.0-beta-alpine")), ["2.0.0-rc.1-alpine", "1.0.0-alpine"]);
    }

    #[test]
    fn a_tag_the_registry_has_none_like_gives_the_plain_versions() {
        let tags = ["1.9.0", "1.10.0", "1.10.0-full", "aaa"];
        assert_eq!(chosen(&tags, Some("v1.9.0")), ["1.10.0", "1.9.0"]);
        assert_eq!(chosen(&tags, Some("1.9.0-ful")), ["1.10.0", "1.9.0"]);
    }

    #[test]
    fn dates_and_stray_numbers_are_not_the_newest() {
        assert_eq!(chosen(&["1.9.0", "1.10.0", "20240115"], Some("1.9.0")), ["1.10.0", "1.9.0"]);
        assert_eq!(chosen(&["20240115", "20240201"], Some("20240115")), ["20240201", "20240115"]);
        assert_eq!(chosen(&["20240115", "20240201"], None), ["20240201", "20240115"]);
        assert_eq!(chosen(&["7", "v1.0.0", "v2.3.0"], Some("latest")), ["v2.3.0", "v1.0.0"]);
    }

    #[test]
    fn a_long_list_is_cut_at_its_old_end() {
        let (out, more) = choose((0..MAX_VERSIONS + 5).map(|n| format!("1.{n}")).collect(), None);
        assert!(more);
        assert_eq!((out.len(), out[0].as_str()), (MAX_VERSIONS, "1.504"));
    }

    #[test]
    fn only_this_machine_is_asked_over_http() {
        assert!(loopback("localhost:5000") && loopback("127.0.0.1:5000"));
        assert!(!loopback("registry.lan:5000") && !loopback("docker.io") && !loopback("127.0.0.1.example.com"));
    }
}
