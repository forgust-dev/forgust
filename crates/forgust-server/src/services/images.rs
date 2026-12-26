//! What a container image says of itself: the platforms it runs on, what it
//! starts, its layers and the step that made each. Read from its manifest and
//! its configuration, which whoever pushed them wrote: all of it is bounded.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::{DateTime, Utc};
use forgust_db::registry::{self as rdb, ImageTag, ListedManifest, Manifest, ManifestKind, NewestImage, RepositorySummary};
use futures::TryStreamExt;
use futures::future::join_all;
use serde::Serialize;
use serde_json::Value;
use utoipa::ToSchema;

use crate::state::AppState;

/// Largest image configuration read (they are a few kB).
const MAX_CONFIG: u64 = 1 << 20;
/// How much of an image is shown: its platforms, layers, labels, the words of
/// its command, and the characters of each text.
const MAX_IMAGES: usize = 40;
const MAX_LAYERS: usize = 300;
const MAX_LABELS: usize = 100;
const MAX_WORDS: usize = 100;
const MAX_TEXT: usize = 2000;
/// Images read at a time: each asks the database and the store.
const AT_ONCE: usize = 8;
/// Other tags on the same image named beside it.
const MAX_SAME: i64 = 50;

/// One step of an image: a layer, and what made it when the image says so.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImageLayer {
    pub digest: String,
    /// Compressed, as it is stored and pulled.
    pub size: i64,
    pub created_by: Option<String>,
}

/// An image for one platform.
#[derive(Debug, Serialize, ToSchema)]
pub struct ImageDetail {
    /// `linux/amd64`; null when it doesn't say.
    pub platform: Option<String>,
    pub digest: String,
    pub total_size: i64,
    /// When it was built, by its own word (often a fixed date, in builds made to be reproducible).
    pub created: Option<DateTime<Utc>>,
    pub entrypoint: Vec<String>,
    pub cmd: Vec<String>,
    pub user: Option<String>,
    pub working_dir: Option<String>,
    /// `8080/tcp`.
    pub ports: Vec<String>,
    pub labels: BTreeMap<String, String>,
    pub layers: Vec<ImageLayer>,
    /// All its layers, those past the first 300 too.
    pub layers_count: usize,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ImageTagDetail {
    #[serde(flatten)]
    pub tag: ImageTag,
    /// What to pull: `host/group/project[/name]:tag`.
    pub location: String,
    /// One per platform; empty for what is no image, or when an index's images are gone.
    pub images: Vec<ImageDetail>,
    /// What it is when it is no image (`application/vnd.cncf.helm.config.v1+json`).
    pub artifact_type: Option<String>,
    /// The other names on this same image, the most precise first (`1.3.0`, `1.3`, `latest`).
    pub same_as: Vec<String>,
    /// Its other tags that say a commit's sha, the shortest first (`e37a083f`, `main-e37a083f`).
    pub same_shas: Vec<String>,
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(cut)
}

fn cut(s: &str) -> String {
    super::chat::truncate(s, MAX_TEXT)
}

fn words(v: &Value) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(Value::as_str).take(MAX_WORDS).map(cut).collect()
}

fn is_image_config(media_type: &str) -> bool {
    matches!(media_type, "application/vnd.oci.image.config.v1+json" | "application/vnd.docker.container.image.v1+json")
}

/// `os/architecture[/variant]` of a configuration or of an index's entry;
/// None without them, or for what buildx adds beside the images (its
/// attestations, `unknown/unknown`).
fn platform(v: &Value) -> Option<String> {
    let part = |k: &str| v[k].as_str().filter(|s| !s.is_empty() && *s != "unknown" && s.len() <= 40);
    let base = format!("{}/{}", part("os")?, part("architecture")?);
    Some(match part("variant") {
        Some(variant) => format!("{base}/{variant}"),
        None => base,
    })
}

/// A RUN without the values of its build arguments (`|1 NPM_TOKEN=abc /bin/sh -c npm ci`), often
/// secrets: what the shell runs, from the shell on. The values are not quoted, so where one ends is
/// not told: with no shell after them (`RUN ["npm", "ci"]`), or several, one of which may be in a
/// value, nothing of it is shown.
fn without_args(s: &str) -> Option<String> {
    let (count, rest) = s.strip_prefix("RUN ").unwrap_or(s).strip_prefix('|')?.split_once(' ')?;
    let count: usize = count.parse().ok()?;
    let mut words = Vec::new();
    let mut at = 0;
    for w in rest.split(' ') {
        words.push((at, w));
        at += w.len() + 1;
    }
    let named = |w: &str| w.split_once('=').is_some_and(|(k, _)| !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'));
    // `/bin/sh -c`, `/bin/bash -eo pipefail -c`
    let is_shell = |i: usize| {
        let w = words[i].1;
        w.starts_with('/')
            && w.ends_with("sh")
            && words[i + 1..]
                .iter()
                .take(6)
                .take_while(|(_, o)| o.starts_with('-') || *o == "pipefail")
                .any(|(_, o)| o.starts_with('-') && !o.starts_with("--") && o.ends_with('c'))
    };
    let mut seen = 0;
    let mut shells = Vec::new();
    for (i, (start, w)) in words.iter().enumerate() {
        if seen >= count && is_shell(i) {
            shells.push(*start);
        }
        seen += usize::from(named(w));
    }
    Some(match shells[..] {
        [start] => format!("RUN {}", &rest[start..]),
        _ => "RUN …".into(),
    })
}

/// The step a layer comes from, as its Dockerfile wrote it.
fn step(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("/bin/sh -c #(nop)").map(str::trim).unwrap_or(s);
    let s = s.strip_suffix("# buildkit").map(str::trim).unwrap_or(s);
    let bare = without_args(s);
    let s = bare.as_deref().unwrap_or(s);
    // the classic builder writes a RUN as the shell it starts
    let s = match s.strip_prefix("/bin/sh -c ") {
        Some(run) => format!("RUN {run}"),
        None => s.strip_prefix("RUN /bin/sh -c ").map(|run| format!("RUN {run}")).unwrap_or_else(|| s.to_string()),
    };
    cut(&s)
}

fn json(bytes: &[u8]) -> Value {
    serde_json::from_slice(bytes).unwrap_or_default()
}

/// An image's configuration, when its manifest names one the repository holds;
/// None when it is something else's, too large, or can't be read.
async fn config_of(state: &AppState, repository_id: i64, manifest: &Value) -> Option<Value> {
    let c = &manifest["config"];
    let digest = c["digest"].as_str().filter(|d| forgust_oci::valid_digest(d))?;
    if !is_image_config(c["mediaType"].as_str()?) {
        return None;
    }
    // a manifest may name what was never checked (an index's own `config`):
    // another project's stays unread
    rdb::linked_blob(&state.db, repository_id, digest).await.ok()??;
    let (size, stream) = state.blobs.get(&crate::registry::blob_key(digest)).await.ok()??;
    // the file's size, not the manifest's word for it
    if size > MAX_CONFIG {
        return None;
    }
    let bytes = stream.try_collect::<Vec<_>>().await.ok()?.concat();
    serde_json::from_slice(&bytes).ok()
}

/// What a manifest says by itself of what it runs on: nothing, for what is no image; None when its
/// configuration has to be read, or when an index leaves it to an image not known yet. `listed`: the
/// manifests an index lists, those the repository has.
fn stated_platforms(manifest: &Value, listed: &[ListedManifest]) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    let Some(entries) = manifest["manifests"].as_array() else {
        return (!manifest["config"]["mediaType"].as_str().is_some_and(is_image_config)).then_some(out);
    };
    for e in entries {
        let named = match &e["platform"] {
            Value::Object(_) => platform(&e["platform"]).into_iter().collect(),
            // an index may leave its images to say it themselves
            _ => listed.iter().find(|m| Some(m.digest.as_str()) == e["digest"].as_str())?.platforms.clone()?,
        };
        for p in named {
            if !out.contains(&p) && out.len() < MAX_IMAGES {
                out.push(p);
            }
        }
    }
    Some(out)
}

/// What a manifest runs on; None when that can't be read.
pub async fn platforms(state: &AppState, repository_id: i64, manifest: &Value, listed: &[ListedManifest]) -> Option<Vec<String>> {
    match stated_platforms(manifest, listed) {
        Some(stated) => Some(stated),
        None => Some(platform(&config_of(state, repository_id, manifest).await?).into_iter().collect()),
    }
}

/// What a manifest holds, by the type of its configuration, and by what it runs on where that is known: a
/// signature may take an image's configuration, empty.
pub fn kind(manifest: &Value, platforms: Option<&[String]>) -> ManifestKind {
    match manifest["config"]["mediaType"].as_str() {
        Some("application/vnd.cncf.helm.config.v1+json") => ManifestKind::Chart,
        Some("application/vnd.buildkit.cacheconfig.v0") => ManifestKind::Cache,
        _ if platforms.is_some_and(<[String]>::is_empty) => ManifestKind::Other,
        _ => ManifestKind::Image,
    }
}

/// Manifests looked at in one go: up to 4 MB each, a few kB most often.
const LOOKED: i64 = 100;

/// Keep what some of the manifests pushed before that was kept hold, a project's or any; whether there may
/// be more. The manifest alone tells it: a signature that takes an image's configuration counts as an image
/// until that is read, with its platforms.
pub async fn look(state: &AppState, project_id: Option<i64>) -> anyhow::Result<bool> {
    let found = rdb::unlooked(&state.db, project_id, LOOKED).await?;
    let kinds: Vec<(i64, ManifestKind)> = found
        .iter()
        .map(|m| {
            let doc = json(&m.payload);
            let known = m.platforms.clone().or_else(|| stated_platforms(&doc, &[]));
            (m.id, kind(&doc, known.as_deref()))
        })
        .collect();
    if !kinds.is_empty() {
        rdb::set_kinds(&state.db, &kinds).await?;
    }
    Ok(found.len() as i64 == LOOKED)
}

/// [`look`] at all of a project's: nothing to do, soon after the upgrade.
pub async fn look_at_all(state: &AppState, project_id: i64) -> anyhow::Result<()> {
    while look(state, Some(project_id)).await? {}
    Ok(())
}

/// The images an index names without their platform, with what they run on: read,
/// and kept, where it was not yet.
async fn unnamed(state: &AppState, repository_id: i64, index: &Value) -> anyhow::Result<Vec<ListedManifest>> {
    let digests: Vec<String> = index["manifests"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|e| !e["platform"].is_object())
        .filter_map(|e| e["digest"].as_str().map(str::to_string))
        .take(MAX_IMAGES)
        .collect();
    if digests.is_empty() {
        return Ok(Vec::new());
    }
    let mut listed = rdb::manifests_of(&state.db, repository_id, &digests).await?;
    for l in listed.iter_mut().filter(|l| l.platforms.is_none()) {
        let Some(m) = rdb::manifest(&state.db, repository_id, &l.digest).await? else { continue };
        let doc = json(&m.payload);
        l.platforms = platforms(state, repository_id, &doc, &[]).await;
        if let Some(found) = &l.platforms {
            rdb::set_platforms(&state.db, repository_id, &l.digest, found, kind(&doc, Some(found))).await?;
        }
    }
    Ok(listed)
}

/// Read what a stored manifest runs on, and so what it holds, and keep it for the next time.
async fn read_platforms(state: &AppState, repository_id: i64, m: &Manifest) -> anyhow::Result<Option<(Vec<String>, ManifestKind)>> {
    let doc = json(&m.payload);
    let listed = unnamed(state, repository_id, &doc).await?;
    let Some(found) = platforms(state, repository_id, &doc, &listed).await else { return Ok(None) };
    let kind = kind(&doc, Some(&found));
    rdb::set_platforms(&state.db, repository_id, &m.digest, &found, kind).await?;
    Ok(Some((found, kind)))
}

/// Of what a page lists: its digest, what it runs on, None where that was never read (pushed before it was
/// kept), and what it holds.
pub type Listed<'a> = (&'a str, &'a mut Option<Vec<String>>, &'a mut ManifestKind);

/// Fill in what these run on where it was never read.
pub async fn fill_platforms<'a>(state: &AppState, repository_id: i64, listed: impl Iterator<Item = Listed<'a>>) -> anyhow::Result<()> {
    let unread: Vec<Listed> = listed.filter(|(_, platforms, _)| platforms.is_none()).collect();
    let mut digests: Vec<String> = unread.iter().map(|(digest, ..)| digest.to_string()).collect();
    digests.sort();
    digests.dedup();
    let mut found = HashMap::new();
    for chunk in digests.chunks(AT_ONCE) {
        let manifests = rdb::manifests(&state.db, repository_id, chunk).await?;
        let read = join_all(manifests.iter().map(|m| read_platforms(state, repository_id, m))).await;
        for (m, read) in manifests.into_iter().zip(read) {
            found.extend(read?.map(|read| (m.digest, read)));
        }
    }
    for (digest, platforms, kind) in unread {
        if let Some((read, holds)) = found.get(digest) {
            (*platforms, *kind) = (Some(read.clone()), *holds);
        }
    }
    Ok(())
}

/// Of an image a page lists: the sha one of its tags says, if any, then the commit its job ran on and its title.
pub type OfCommit<'a> = (Option<&'a str>, &'a mut Option<String>, &'a mut Option<String>);

/// Say which commit each is of: the one its tag says, where the project has it (a job may tag what an earlier
/// one built, and any registry client may push), or else unknown; its job's where that is the one, or no tag
/// says any.
pub async fn fill_commits<'a>(state: &AppState, project_id: i64, listed: impl Iterator<Item = OfCommit<'a>>) {
    let elsewhere: Vec<(&str, _, _)> = listed
        .filter_map(|(said, sha, title)| Some((said?, sha, title)))
        .filter(|(said, sha, _)| !sha.as_deref().is_some_and(|sha| sha.starts_with(said)))
        .collect();
    let mut shas: Vec<String> = elsewhere.iter().map(|(said, ..)| said.to_string()).collect();
    shas.sort();
    shas.dedup();
    // the images are there, whatever becomes of the code
    let commits = state.storage.commits_named(project_id, &shas).await.unwrap_or_else(|e| {
        tracing::warn!(project = project_id, error = %e, "the commits of its images were not read");
        Vec::new()
    });
    for (said, sha, title) in elsewhere {
        let of = commits.iter().find(|c| c.id.starts_with(said));
        (*sha, *title) = (of.map(|c| c.id.clone()), of.map(|c| c.subject.clone()));
    }
}

/// The project's commit a tag says by a part that alone doesn't tell, digits (`48213907`, as one short sha in
/// forty is) or letters: the repository tells it from a number, a date or a word.
pub async fn commit_named(state: &AppState, project_id: i64, tag: &str) -> anyhow::Result<Option<String>> {
    let parts = tag.split(|c| !matches!(c, '0'..='9' | 'a'..='f')).filter(|p| (7..=64).contains(&p.len()));
    let parts: Vec<String> = parts.map(str::to_string).collect();
    if parts.is_empty() || rdb::says_sha(&state.db, tag).await? {
        return Ok(None);
    }
    // the image is pushed, whatever becomes of the code
    let found = state.storage.commits_named(project_id, &parts).await.unwrap_or_else(|e| {
        tracing::warn!(project = project_id, error = %e, "the commit of a tag was not looked for");
        Vec::new()
    });
    Ok(found.into_iter().next().map(|c| c.id))
}

/// Reads how many things a repository got after its last image, at most, to find that image.
const MAX_AFTER: usize = 10;

/// Know a project's newest images from what is pushed beside them (a build cache, a signature), where
/// that was never read.
async fn settle_newest(state: &AppState, project_id: i64, id: Option<i64>) -> anyhow::Result<()> {
    let mut tried = HashSet::new();
    for _ in 0..MAX_AFTER {
        // one that can't be read stays so: it counts as an image
        let unread: Vec<_> = rdb::unread_newest(&state.db, project_id, id).await?.into_iter().filter(|u| tried.insert(u.clone())).collect();
        if unread.is_empty() {
            break;
        }
        for chunk in unread.chunks(AT_ONCE) {
            let read = chunk.iter().map(|(repository_id, digest)| async move {
                if let Some(m) = rdb::manifest(&state.db, *repository_id, digest).await? {
                    read_platforms(state, *repository_id, &m).await?;
                }
                anyhow::Ok(())
            });
            join_all(read).await.into_iter().collect::<anyhow::Result<()>>()?;
        }
    }
    Ok(())
}

/// [`rdb::repositories`], sure of which image is the newest of each.
pub async fn repositories(
    state: &AppState,
    project_id: i64,
    id: Option<i64>,
    charts: Option<bool>,
) -> anyhow::Result<Vec<RepositorySummary>> {
    look_at_all(state, project_id).await?;
    settle_newest(state, project_id, id).await?;
    Ok(rdb::repositories(&state.db, project_id, id, charts).await?)
}

/// [`rdb::newest_tags`], sure of which image is the newest of each.
pub async fn newest_tags(state: &AppState, project_id: i64) -> anyhow::Result<Vec<(String, String)>> {
    settle_newest(state, project_id, None).await?;
    Ok(rdb::newest_tags(&state.db, project_id).await?)
}

/// The image a project pushed last, else its last chart: never a build cache or a signature.
pub async fn newest(state: &AppState, project_id: i64) -> anyhow::Result<Option<NewestImage>> {
    look_at_all(state, project_id).await?;
    settle_newest(state, project_id, None).await?;
    Ok(match rdb::newest_of(&state.db, project_id, ManifestKind::Image).await? {
        Some(image) => Some(image),
        None => rdb::newest_of(&state.db, project_id, ManifestKind::Chart).await?,
    })
}

async fn detail(state: &AppState, repository_id: i64, m: &Manifest, listed_as: Option<String>) -> ImageDetail {
    let doc = json(&m.payload);
    let config = config_of(state, repository_id, &doc).await.unwrap_or_default();
    let layers = doc["layers"].as_array().map(Vec::as_slice).unwrap_or_default();
    // the steps that made a layer, in the layers' order; told only when they add up
    let steps: Vec<&Value> =
        config["history"].as_array().into_iter().flatten().filter(|h| h["empty_layer"].as_bool() != Some(true)).collect();
    let steps = if steps.len() == layers.len() { steps } else { Vec::new() };
    let run = &config["config"];
    ImageDetail {
        // the index's word first, as in the list: a configuration often leaves the variant out
        platform: listed_as.or_else(|| platform(&config)),
        digest: m.digest.clone(),
        total_size: m.total_size,
        created: config["created"].as_str().and_then(|s| DateTime::parse_from_rfc3339(s).ok()).map(|d| d.with_timezone(&Utc)),
        entrypoint: words(&run["Entrypoint"]),
        cmd: words(&run["Cmd"]),
        user: text(&run["User"]),
        working_dir: text(&run["WorkingDir"]),
        ports: run["ExposedPorts"].as_object().into_iter().flatten().take(MAX_WORDS).map(|(k, _)| cut(k)).collect(),
        labels: run["Labels"].as_object().into_iter().flatten().take(MAX_LABELS).filter_map(|(k, v)| Some((cut(k), text(v)?))).collect(),
        layers: layers
            .iter()
            .take(MAX_LAYERS)
            .enumerate()
            .map(|(i, l)| ImageLayer {
                digest: l["digest"].as_str().map(cut).unwrap_or_default(),
                size: l["size"].as_i64().unwrap_or(0).max(0),
                created_by: steps.get(i).and_then(|h| h["created_by"].as_str()).map(step).filter(|s| !s.is_empty()),
            })
            .collect(),
        layers_count: layers.len(),
    }
}

/// The images an index lists, in its order; not the attestations beside them,
/// listed as images of an unknown platform.
async fn listed_images(state: &AppState, repository_id: i64, entries: &[Value]) -> anyhow::Result<Vec<ImageDetail>> {
    let entries: Vec<(String, Option<String>)> = entries
        .iter()
        .map(|e| (e, platform(&e["platform"])))
        .filter(|(e, named)| named.is_some() || !e["platform"].is_object())
        .filter_map(|(e, named)| Some((e["digest"].as_str()?.to_string(), named)))
        .take(MAX_IMAGES)
        .collect();
    let mut images = Vec::new();
    for chunk in entries.chunks(AT_ONCE) {
        let digests: Vec<String> = chunk.iter().map(|(d, _)| d.clone()).collect();
        let manifests = rdb::manifests(&state.db, repository_id, &digests).await?;
        let found = chunk.iter().filter_map(|(d, named)| Some((manifests.iter().find(|m| m.digest == *d)?, named.clone())));
        images.extend(join_all(found.map(|(m, named)| detail(state, repository_id, m, named))).await);
    }
    Ok(images)
}

/// All a tag's page says; `location` is what to pull.
pub async fn describe(state: &AppState, repository_id: i64, tag: ImageTag, location: String) -> anyhow::Result<Option<ImageTagDetail>> {
    let (m, (same_as, same_shas)) = tokio::try_join!(
        rdb::manifest(&state.db, repository_id, &tag.digest),
        rdb::same_tags(&state.db, repository_id, &tag.name, MAX_SAME)
    )?;
    let Some(m) = m else { return Ok(None) };
    let doc = json(&m.payload);
    let mut images = Vec::new();
    let mut artifact_type = None;
    // a signature may take an image's configuration, empty: its kind knows
    if tag.kind != ManifestKind::Image {
        let config = doc["config"]["mediaType"].as_str().filter(|t| !is_image_config(t)).map(cut);
        artifact_type = text(&doc["artifactType"]).or(config).or_else(|| text(&doc["layers"][0]["mediaType"]));
    } else if let Some(entries) = doc["manifests"].as_array() {
        images = listed_images(state, repository_id, entries).await?;
    } else {
        images.push(detail(state, repository_id, &m, None).await);
    }
    Ok(Some(ImageTagDetail { tag, location, images, artifact_type, same_as, same_shas }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn platforms_are_named_as_docker_does() {
        assert_eq!(platform(&json!({ "os": "linux", "architecture": "amd64" })).as_deref(), Some("linux/amd64"));
        assert_eq!(platform(&json!({ "os": "linux", "architecture": "arm64", "variant": "v8" })).as_deref(), Some("linux/arm64/v8"));
        assert_eq!(platform(&json!({ "os": "unknown", "architecture": "unknown" })), None);
        assert_eq!(platform(&Value::Null), None);
    }

    #[test]
    fn steps_read_as_the_dockerfile() {
        assert_eq!(step("/bin/sh -c #(nop) ADD file:1 in / "), "ADD file:1 in /");
        assert_eq!(step("/bin/sh -c apk add curl"), "RUN apk add curl");
        assert_eq!(step("RUN /bin/sh -c apk add curl # buildkit"), "RUN apk add curl");
        assert_eq!(step("COPY /app /app # buildkit"), "COPY /app /app");
        assert_eq!(step("COPY |1 A=b /app"), "COPY |1 A=b /app");
        assert_eq!(step(&"é".repeat(MAX_TEXT + 5)).chars().count(), MAX_TEXT + 1);
    }

    #[test]
    fn steps_keep_the_values_of_build_arguments() {
        assert_eq!(step("RUN |1 NPM_TOKEN=abc123 /bin/sh -c npm ci # buildkit"), "RUN npm ci");
        assert_eq!(step("|1 NPM_TOKEN=abc123 /bin/sh -c npm ci"), "RUN npm ci", "the classic builder");
        // values are written as they are, spaces too
        assert_eq!(step("RUN |2 KEY=my secret key B= /bin/sh -c make A=1  B=2 # buildkit"), "RUN make A=1  B=2");
        assert_eq!(step("RUN |2 KEY=/bin/sh -c x B=1 /bin/sh -c make # buildkit"), "RUN make");
        assert_eq!(
            step("RUN |1 T=abc /bin/bash -eo pipefail -c make | tee log # buildkit"),
            "RUN /bin/bash -eo pipefail -c make | tee log"
        );
        assert_eq!(step("RUN |2 HOOK=env A=1 /bin/sh -c x NPM_TOKEN=abc123 /bin/sh -c npm ci # buildkit"), "RUN …");
        // no shell: where the values end is not told
        assert_eq!(step("RUN |1 T=my secret npm ci # buildkit"), "RUN …");
        assert_eq!(step("RUN |1 T=abc"), "RUN …");
    }
}
