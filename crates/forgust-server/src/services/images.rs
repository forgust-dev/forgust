//! What a container image says of itself: the platforms it runs on, what it
//! starts, its layers and the step that made each. Read from its manifest and
//! its configuration, which whoever pushed them wrote: all of it is bounded.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use forgust_db::registry::{self as rdb, ImageTag, ListedManifest, Manifest};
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
    /// The other tags on this same image.
    pub same_as: Vec<String>,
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

/// The step a layer comes from, as its Dockerfile wrote it.
fn step(s: &str) -> String {
    let s = s.trim();
    let s = s.strip_prefix("/bin/sh -c #(nop)").map(str::trim).unwrap_or(s);
    let s = s.strip_suffix("# buildkit").map(str::trim).unwrap_or(s);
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

/// What a manifest runs on; None when its configuration can't be read, or when
/// an index leaves it to an image not known yet. `listed`: the manifests an
/// index lists, those the repository has.
pub async fn platforms(state: &AppState, repository_id: i64, manifest: &Value, listed: &[ListedManifest]) -> Option<Vec<String>> {
    let mut out: Vec<String> = Vec::new();
    if let Some(entries) = manifest["manifests"].as_array() {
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
        return Some(out);
    }
    if !manifest["config"]["mediaType"].as_str().is_some_and(is_image_config) {
        return Some(out);
    }
    out.extend(platform(&config_of(state, repository_id, manifest).await?));
    Some(out)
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
        l.platforms = platforms(state, repository_id, &json(&m.payload), &[]).await;
        if let Some(found) = &l.platforms {
            rdb::set_platforms(&state.db, repository_id, &l.digest, found).await?;
        }
    }
    Ok(listed)
}

/// Read what a stored manifest runs on, and keep it for the next time.
async fn read_platforms(state: &AppState, repository_id: i64, m: &Manifest) -> anyhow::Result<Option<Vec<String>>> {
    let doc = json(&m.payload);
    let listed = unnamed(state, repository_id, &doc).await?;
    let found = platforms(state, repository_id, &doc, &listed).await;
    if let Some(found) = &found {
        rdb::set_platforms(&state.db, repository_id, &m.digest, found).await?;
    }
    Ok(found)
}

/// Fill in what the tags' images run on where it was never read (pushed before
/// it was kept).
pub async fn fill_platforms(state: &AppState, repository_id: i64, tags: &mut [ImageTag]) -> anyhow::Result<()> {
    let mut unknown: Vec<String> = tags.iter().filter(|t| t.platforms.is_none()).map(|t| t.digest.clone()).collect();
    unknown.sort();
    unknown.dedup();
    for chunk in unknown.chunks(AT_ONCE) {
        let manifests = rdb::manifests(&state.db, repository_id, chunk).await?;
        let found = join_all(manifests.iter().map(|m| read_platforms(state, repository_id, m))).await;
        for (m, found) in manifests.iter().zip(found) {
            let Some(found) = found? else { continue };
            for t in tags.iter_mut().filter(|t| t.digest == m.digest) {
                t.is_image = !found.is_empty();
                t.platforms = Some(found.clone());
            }
        }
    }
    Ok(())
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
        platform: platform(&config).or(listed_as),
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
    let (m, same_as) = tokio::try_join!(
        rdb::manifest(&state.db, repository_id, &tag.digest),
        rdb::same_tags(&state.db, repository_id, &tag.name, MAX_SAME)
    )?;
    let Some(m) = m else { return Ok(None) };
    let doc = json(&m.payload);
    let mut images = Vec::new();
    let mut artifact_type = None;
    // a signature may take an image's configuration, empty: `is_image` knows
    if !tag.is_image {
        let config = doc["config"]["mediaType"].as_str().filter(|t| !is_image_config(t)).map(cut);
        artifact_type = text(&doc["artifactType"]).or(config).or_else(|| text(&doc["layers"][0]["mediaType"]));
    } else if let Some(entries) = doc["manifests"].as_array() {
        images = listed_images(state, repository_id, entries).await?;
    } else {
        images.push(detail(state, repository_id, &m, None).await);
    }
    Ok(Some(ImageTagDetail { tag, location, images, artifact_type, same_as }))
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
        assert_eq!(step(&"é".repeat(MAX_TEXT + 5)).chars().count(), MAX_TEXT + 1);
    }
}
