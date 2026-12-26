//! The Install card (the Overview of public projects): the commands that install a project's
//! packages from their registry (crates.io, npm, PyPI, or the instance's own), read from its
//! default branch (`forgust_assay::install`), each shown while the registry says the package is
//! the project's: its repository or homepage is this project's address, the one it was imported
//! from, or the one its pull mirror follows. That command is verified.
//!
//! A command the registry does not verify but says nothing against (it was not asked, has not
//! answered, names no address or another one) shows "not verified" on a Maintainer's word: a
//! package they added by hand, or one they chose to show; else it is hidden from visitors.
//! Never once the registry says it has no such package (a name anyone may take), withdrew or
//! deprecated it.
//!
//! Only public projects are read, and the registries are asked only about their names: by the
//! worker, one ask at a time on the instance, at most one request a second to each registry. A
//! name is asked again once its answer is a day old (after a push or a visit), an hour after a
//! failure; a command whose registry keeps failing shows its last answer for 7 days at most.

use std::collections::HashMap;
use std::time::Duration;

use chrono::{DateTime, Utc};
use forgust_assay::install::{self as card, Address, Ecosystem, Refusal, Unusable, Usage};
use forgust_db::projects::Project;
use forgust_storage::TreeBlob;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT, ETAG, IF_NONE_MATCH, USER_AGENT};
use serde::Serialize;
use serde_json::{Value, json};
use utoipa::ToSchema;

use crate::config::{InstallCardConfig, PUBLIC_CRATES_IO, PUBLIC_NPM, PUBLIC_PYPI};
use crate::events::Event;
use crate::packages::python::normalized;
use crate::state::AppState;

/// The most files a default branch may have for its commands to be read.
const MAX_FILES: usize = 200_000;
/// The largest file read: a manifest, a README, a file the map reads.
const MAX_FILE_BYTES: u64 = 4 << 20;
/// The most bytes read for one card.
const MAX_READ_BYTES: u64 = 32 << 20;
/// The most commands a card keeps (the first: the package named like the project's, then in
/// the manifests' order): each is a name to ask a registry about.
pub const MAX_LINES: usize = 20;
/// The most symbolic links followed from one to the file it stands for.
const MAX_LINK_HOPS: usize = 8;
/// An answer this old is asked again.
const FRESH: chrono::TimeDelta = chrono::TimeDelta::days(1);
/// A name whose registry failed waits this long before it is asked again (`stale` in
/// `forgust_db::install` says the same).
const RETRY: chrono::TimeDelta = chrono::TimeDelta::hours(1);
/// A command whose registry has failed for this long is not shown any more.
const KEPT: chrono::TimeDelta = chrono::TimeDelta::days(7);
/// The most packages Maintainers may add to a card by hand.
pub const MAX_ADDED: i64 = 10;
/// The time between two requests to a registry.
const PACE: Duration = Duration::from_secs(1);
const TIMEOUT: Duration = Duration::from_secs(15);
/// The largest answer read from a registry (crates.io lists every version, PyPI every file).
const MAX_ANSWER_BYTES: usize = 32 << 20;
/// Who asks: the registries ask clients to say it.
const AGENT: &str = concat!("Forgust/", env!("CARGO_PKG_VERSION"), " (+https://github.com/forgust-dev/forgust)");

/// A project's Install card.
#[derive(Debug, Default, Serialize, ToSchema)]
pub struct InstallCard {
    /// The commands to show: the package named like the project first, then in the order of
    /// the manifests.
    pub lines: Vec<InstallLine>,
    /// The commands hidden from visitors: hidden by a Maintainer, or not verified and not
    /// shown on their word. For Maintainers only (empty for everyone else).
    pub hidden: Vec<InstallLine>,
    /// The commands never shown (their registry has no such package, withdrew or deprecated
    /// it), and why: for Maintainers only.
    pub unconfirmed: Vec<InstallUnconfirmed>,
    /// Why the default branch could not be read whole (`too many files`, `a file too large`, `a
    /// link that leads nowhere`, `no map`), when it could not: for Maintainers only.
    pub incomplete: Option<String>,
    /// The viewer may hide and show commands, add and remove packages: a Maintainer, while the card is on.
    pub editable: bool,
}

/// A command the card does not show, and why.
#[derive(Debug, Serialize, ToSchema)]
pub struct InstallUnconfirmed {
    /// `cargo`, `npm` or `pypi`.
    pub ecosystem: String,
    /// The package's name.
    pub name: String,
    /// `command` or `library`.
    pub usage: String,
    /// What it would run.
    pub command: String,
    /// The registry's name: crates.io, npm, PyPI, or the instance's own.
    pub registry: String,
    /// The package's page on its registry, when it has one.
    pub url: Option<String>,
    pub reason: InstallReason,
    /// `elsewhere`: the addresses the registry names instead (`host/path`).
    pub addresses: Vec<String>,
    /// `deprecated`: the registry's message.
    pub message: Option<String>,
    /// `failing`: since when the registry fails.
    pub since: Option<DateTime<Utc>>,
    /// A Maintainer added its package by hand.
    pub added: bool,
    /// Read from the default branch (else only added by hand: they may remove it).
    pub read: bool,
}

/// Why a command is not verified (and hidden from visitors unless a Maintainer shows it).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum InstallReason {
    /// Its registry has not answered yet.
    Pending,
    /// Its registry is not asked (the instance does not reach it).
    NotAsked,
    /// Its registry has no package of that name.
    Missing,
    /// Its registry has it, but names no address: nothing ties it to this project.
    NoAddress,
    /// Its registry has it, but names other addresses than this project's.
    Elsewhere,
    /// Every version (crates.io) or every file (PyPI) was withdrawn.
    Yanked,
    /// PyPI: no file was ever published.
    NoFiles,
    /// npm: its latest version is deprecated.
    Deprecated,
    /// Its registry has failed for more than 7 days.
    Failing,
}

/// A command of the Install card: verified by its registry, or shown on a Maintainer's word.
#[derive(Debug, Serialize, ToSchema)]
pub struct InstallLine {
    /// `cargo`, `npm` or `pypi`.
    pub ecosystem: String,
    /// The package's name.
    pub name: String,
    /// `command` (a command to run, installed for the user) or `library` (added to a project).
    pub usage: String,
    /// What to run.
    pub command: String,
    /// The registry's name: crates.io, npm, PyPI, or the instance's own.
    pub registry: String,
    /// The package's page on its registry, when it has one.
    pub url: Option<String>,
    /// The version an install gets, as its registry last said.
    pub version: Option<String>,
    /// Its registry says the package is this project's.
    pub verified: bool,
    /// Not verified: why.
    pub reason: Option<InstallReason>,
    /// `elsewhere`: the addresses the registry names instead (`host/path`).
    pub addresses: Vec<String>,
    /// Verified: the address the package declares that is this project's.
    pub via: Option<InstallVia>,
    /// That address (`host/path`), when it is not this project's own.
    pub address: Option<String>,
    /// A Maintainer added its package by hand.
    pub added: bool,
    /// Read from the default branch (else only added by hand: they may remove it).
    pub read: bool,
}

/// What makes a package this project's: the address its registry declares.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "lowercase")]
pub enum InstallVia {
    /// This project's address, or one it had before a rename or a move (they lead here).
    Project,
    /// The address it was imported from.
    Import,
    /// The address its pull mirror follows.
    Mirror,
    /// None: it is published here, in the project's own package registry.
    Hosted,
}

// ------------------------------------------------------------ queueing

/// Read the project's commands again, in the background (best effort: its Overview asks
/// again when none was read). Only a public project's are read: callers check.
pub async fn queue_read(state: &AppState, project_id: i64) {
    queue(state, project_id, crate::jobs::RefreshInstall { project_id }.request(), "install card read not queued").await;
}

/// Ask the registries about the project's names, in the background (best effort).
async fn queue_ask(state: &AppState, project_id: i64) {
    queue(state, project_id, crate::jobs::AskRegistries { project_id }.request(), "registry questions not queued").await;
}

async fn queue(state: &AppState, project_id: i64, job: crate::jobs::JobRequest, failed: &str) {
    let queued = async {
        let mut conn = state.db.acquire().await?;
        state.jobs.enqueue(&mut conn, job).await
    };
    if let Err(e) = queued.await {
        tracing::warn!(project_id, error = %e, "{failed}");
    }
}

/// Whether a package a Maintainer names is one its registry may have.
pub fn addable(ecosystem: &str, name: &str, usage: &str) -> bool {
    self::ecosystem(ecosystem).is_some_and(|e| valid(e, name)) && self::usage(usage).is_some()
}

/// Ask the registries about the project's names now, while the card is on (a package added).
pub async fn ask_now(state: &AppState, p: &Project) -> anyhow::Result<()> {
    if on(state, p).await? {
        queue_ask(state, p.id).await;
    }
    Ok(())
}

/// Whether the card is on for the project now: public, and Admin > Settings has it on.
pub(crate) async fn on(state: &AppState, p: &Project) -> anyhow::Result<bool> {
    Ok(p.visibility == forgust_db::visibility::PUBLIC && forgust_db::settings::install_card_enabled(&state.db).await?)
}

fn ecosystem(name: &str) -> Option<Ecosystem> {
    match name {
        "cargo" => Some(Ecosystem::Cargo),
        "npm" => Some(Ecosystem::Npm),
        "pypi" => Some(Ecosystem::Pypi),
        _ => None,
    }
}

fn ecosystem_name(e: Ecosystem) -> &'static str {
    match e {
        Ecosystem::Cargo => "cargo",
        Ecosystem::Npm => "npm",
        Ecosystem::Pypi => "pypi",
        Ecosystem::Go => "go",
    }
}

/// Where a registry is asked; empty: it is not. Never the public registry while commands
/// install from one of the instance's own: the same name there may be another package.
fn registry_url(cfg: &InstallCardConfig, e: Ecosystem) -> &str {
    let (url, public) = match e {
        Ecosystem::Cargo => (&cfg.crates_io_url, PUBLIC_CRATES_IO),
        Ecosystem::Npm => (&cfg.npm_url, PUBLIC_NPM),
        Ecosystem::Pypi => (&cfg.pypi_url, PUBLIC_PYPI),
        Ecosystem::Go => return "",
    };
    if own_registry(cfg, e).0.is_some() && url.trim_end_matches('/') == public { "" } else { url }
}

/// A name its registry may have; no other is ever sent to it, nor kept on a card.
fn valid(e: Ecosystem, name: &str) -> bool {
    fn word(s: &str, first: fn(char) -> bool, rest: fn(char) -> bool) -> bool {
        s.chars().next().is_some_and(first) && s.chars().all(rest)
    }
    // npm's names: lower case since 2017, capitals in older ones
    let npm = |s: &str| word(s, |c| c.is_ascii_alphanumeric() || c == '-' || c == '~', |c| c.is_ascii_alphanumeric() || "-._~".contains(c));
    match e {
        Ecosystem::Cargo => {
            name.len() <= 64 && word(name, |c| c.is_ascii_alphabetic(), |c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        }
        Ecosystem::Npm => {
            name.len() <= 214
                && match name.strip_prefix('@') {
                    Some(scoped) => scoped.split_once('/').is_some_and(|(scope, bare)| npm(scope) && npm(bare)),
                    None => npm(name),
                }
        }
        Ecosystem::Pypi => {
            word(name, |c| c.is_ascii_alphanumeric(), |c| c.is_ascii_alphanumeric() || ".-_".contains(c))
                && name.ends_with(|c: char| c.is_ascii_alphanumeric())
        }
        Ecosystem::Go => false,
    }
}

fn usage(name: &str) -> Option<Usage> {
    match name {
        "command" => Some(Usage::Command),
        "library" => Some(Usage::Library),
        _ => None,
    }
}

/// The registry of the instance's own that commands install from, and the page of a package
/// there (`{name}`); `None`: the public registry, its page.
fn own_registry(cfg: &InstallCardConfig, e: Ecosystem) -> (Option<&str>, Option<&str>) {
    let (registry, page) = match e {
        Ecosystem::Cargo => (&cfg.cargo_registry, &cfg.cargo_page),
        Ecosystem::Npm => (&cfg.npm_registry, &cfg.npm_page),
        Ecosystem::Pypi => (&cfg.pypi_index, &cfg.pypi_page),
        Ecosystem::Go => return (None, None),
    };
    (set(registry), set(page))
}

/// A setting, unless empty.
fn set(s: &str) -> Option<&str> {
    Some(s).filter(|s| !s.is_empty())
}

/// The registry's name, and the package's page there: the instance's own registry when it has
/// one (its name for Cargo, its host otherwise; a page only when one is set).
fn page(cfg: &InstallCardConfig, e: Ecosystem, name: &str) -> (String, Option<String>) {
    let (own, own_page) = own_registry(cfg, e);
    let own_page = own_page.map(|p| p.replace("{name}", name));
    let Some(own) = own else {
        let (registry, public) = match e {
            Ecosystem::Cargo => ("crates.io", format!("https://crates.io/crates/{name}")),
            Ecosystem::Npm => ("npm", format!("https://www.npmjs.com/package/{name}")),
            Ecosystem::Pypi => ("PyPI", format!("https://pypi.org/project/{name}/")),
            Ecosystem::Go => ("Go", format!("https://pkg.go.dev/{name}")),
        };
        return (registry.into(), Some(own_page.unwrap_or(public)));
    };
    let shown = match e {
        Ecosystem::Cargo => None,
        _ => reqwest::Url::parse(own).ok().and_then(|u| u.host_str().map(str::to_string)),
    };
    (shown.unwrap_or_else(|| own.to_string()), own_page)
}

// ------------------------------------------------------------ reading

/// Read the commands of a public project's default branch, when it moved since the last read;
/// then ask the registries about names they have not answered for a day.
pub async fn refresh(state: &AppState, project_id: i64) -> anyhow::Result<()> {
    let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { return Ok(()) };
    if p.visibility != forgust_db::visibility::PUBLIC {
        return Ok(());
    }
    // an error reading the repository fails the job (it is tried again)
    let head = match &p.default_branch {
        Some(b) => state.storage.resolve(p.id, &format!("refs/heads/{b}")).await?,
        None => None,
    }
    .unwrap_or_default();
    let last = forgust_db::install::read(&state.db, p.id).await?;
    if last.is_none_or(|r| r.commit_sha != head) {
        // no commit: read all the same (with nothing), so the Overview does not ask again
        let (lines, incomplete) = if head.is_empty() {
            (Vec::new(), None)
        } else {
            match read_lines(state, &p, &head).await? {
                Ok(lines) => (lines, None),
                Err(why) => (Vec::new(), Some(why)),
            }
        };
        let lines: Vec<forgust_db::install::NewLine> = lines
            .into_iter()
            .map(|l| forgust_db::install::NewLine {
                ecosystem: ecosystem_name(l.ecosystem).into(),
                name: l.name,
                usage: match l.usage {
                    Usage::Command => "command".into(),
                    Usage::Library => "library".into(),
                },
            })
            .collect();
        let mut tx = state.db.begin().await?;
        forgust_db::install::record(&mut tx, p.id, &head, incomplete, &lines).await?;
        tx.commit().await?;
        state.events.publish(Event::Install { project_id: p.id });
    }
    if on(state, &p).await? && !forgust_db::install::stale(&state.db, p.id, &asked(&state.cfg.install_card)).await?.is_empty() {
        queue_ask(state, p.id).await;
    }
    Ok(())
}

/// The registries asked, by the name their commands are kept under.
fn asked(cfg: &InstallCardConfig) -> Vec<String> {
    [Ecosystem::Cargo, Ecosystem::Npm, Ecosystem::Pypi]
        .into_iter()
        .filter(|e| !registry_url(cfg, *e).is_empty())
        .map(|e| ecosystem_name(e).to_string())
        .collect()
}

/// The commands of the project at `head` (the first [`MAX_LINES`]); `Err` says why none could
/// be: what is read is read whole, or not at all (a file left out could add a command).
async fn read_lines(state: &AppState, p: &Project, head: &str) -> anyhow::Result<Result<Vec<card::Line>, &'static str>> {
    let (blobs, cut) = state.storage.tree_blobs(p.id, head, MAX_FILES).await?;
    if cut {
        return Ok(Err("too many files"));
    }
    let tree: HashMap<&str, &TreeBlob> = blobs.iter().map(|b| (b.path.as_str(), b)).collect();
    let files: Vec<String> = blobs.iter().map(|b| b.path.clone()).collect();
    let mut budget = MAX_READ_BYTES;

    // the texts the map reads: as assay reads a folder, one that is not UTF-8 or leads nowhere
    // is not read
    let reads: Vec<&str> = files.iter().map(String::as_str).filter(|f| forgust_assay::reads(f)).collect();
    let Some(read) = contents(state, p.id, &tree, &reads, &mut budget).await? else { return Ok(Err("a file too large")) };
    // the UTF-8 texts move to the map; `held` keeps the rest (not UTF-8, or leading nowhere)
    let (mut texts, mut held) = (HashMap::new(), HashMap::new());
    for (path, b) in read {
        match b.map(String::from_utf8) {
            Some(Ok(text)) => {
                texts.insert(path, text);
            }
            Some(Err(e)) => {
                held.insert(path, Some(e.into_bytes()));
            }
            None => {
                held.insert(path, None);
            }
        }
    }
    let snapshot = forgust_assay::Snapshot { name: p.path.clone(), commit: Some(head.to_string()), files, texts, history: None };
    let (snapshot, map) = tokio::task::spawn_blocking(move || {
        let map = forgust_assay::map_manifests(&snapshot);
        (snapshot, map)
    })
    .await?;
    let map = match map {
        Ok(map) => map,
        Err(e) => {
            tracing::debug!(project_id = p.id, error = %e, "install card: no map");
            return Ok(Err("no map"));
        }
    };

    // the manifests and the README, every one of them
    let (files, mut texts) = (snapshot.files, snapshot.texts);
    let wanted = card::wanted(&files, &map);
    let missing: Vec<&str> = wanted.iter().map(String::as_str).filter(|w| !held.contains_key(*w) && !texts.contains_key(*w)).collect();
    let Some(more) = contents(state, p.id, &tree, &missing, &mut budget).await? else { return Ok(Err("a file too large")) };
    held.extend(more);
    let mut bytes = HashMap::new();
    for w in wanted {
        match texts.remove(&w).map(String::into_bytes).or_else(|| held.remove(&w).flatten()) {
            Some(b) => bytes.insert(w, b),
            None => return Ok(Err("a link that leads nowhere")),
        };
    }
    let lines = tokio::task::spawn_blocking(move || card::lines(&files, &bytes, &map)).await?;
    let lines = named_first(lines.into_iter().filter(|l| valid(l.ecosystem, &l.name)).collect(), &[&p.path, &p.name]);
    Ok(Ok(lines.into_iter().take(MAX_LINES).collect()))
}

/// `lines` with those of the package named like the project first: its name, its scope aside
/// (`@acme/`), is the project's path or name, case aside and `-`, `_`, `.` and spaces alike.
/// Each keeps its order otherwise. What a long card shows before it is opened.
fn named_first(mut lines: Vec<card::Line>, project: &[&str]) -> Vec<card::Line> {
    fn key(name: &str) -> String {
        name.to_lowercase().chars().map(|c| if matches!(c, '-' | '_' | '.' | ' ') { '-' } else { c }).collect()
    }
    let project: Vec<String> = project.iter().map(|n| key(n)).collect();
    // a stable sort: false first
    lines.sort_by_key(|l| !project.contains(&key(l.name.rsplit_once('/').map_or(l.name.as_str(), |(_, n)| n))));
    lines
}

/// The texts of `paths` at `commit`, as a card reads them (a symbolic link read as the file it
/// leads to): one leading nowhere or not there is left out, and all of them when one is over the
/// bounds a card reads within. What the Smart View's main parts read the npm manifests with.
pub(crate) async fn texts_at(state: &AppState, repo: i64, commit: &str, paths: &[String]) -> anyhow::Result<HashMap<String, String>> {
    if paths.is_empty() {
        return Ok(HashMap::new());
    }
    let (blobs, _) = state.storage.tree_blobs(repo, commit, MAX_FILES).await?;
    let tree: HashMap<&str, &TreeBlob> = blobs.iter().map(|b| (b.path.as_str(), b)).collect();
    let paths: Vec<&str> = paths.iter().map(String::as_str).collect();
    let mut budget = MAX_READ_BYTES;
    let read = contents(state, repo, &tree, &paths, &mut budget).await?.unwrap_or_default();
    Ok(read.into_iter().filter_map(|(path, b)| Some((path, String::from_utf8_lossy(&b?).into_owned()))).collect())
}

/// What `paths` hold, a symbolic link read as the file of the tree it leads to (`None`: to
/// none). `None` when one of them is over [`MAX_FILE_BYTES`], or all of them over what is
/// left of `budget`.
async fn contents(
    state: &AppState,
    repo: i64,
    tree: &HashMap<&str, &TreeBlob>,
    paths: &[&str],
    budget: &mut u64,
) -> anyhow::Result<Option<HashMap<String, Option<Vec<u8>>>>> {
    const LINK: u32 = 0o120000;
    let mut at: Vec<Option<&TreeBlob>> = paths.iter().map(|p| tree.get(p).copied()).collect();
    for _ in 0..MAX_LINK_HOPS {
        let links: Vec<(usize, &TreeBlob)> =
            at.iter().enumerate().filter_map(|(i, b)| b.filter(|b| b.mode == LINK).map(|b| (i, b))).collect();
        if links.is_empty() {
            break;
        }
        let oids: Vec<String> = links.iter().map(|(_, b)| b.oid.clone()).collect();
        let targets = state.storage.blobs_by_id(repo, &oids, 4096).await?;
        for ((i, link), target) in links.into_iter().zip(targets) {
            at[i] = target
                .and_then(|(_, t)| String::from_utf8(t).ok())
                .and_then(|t| follow(&link.path, &t))
                .and_then(|path| tree.get(path.as_str()).copied());
        }
    }
    // still a link after the hops: a loop, or too long a chain
    for b in at.iter_mut() {
        if b.is_some_and(|b| b.mode == LINK) {
            *b = None;
        }
    }
    let sizes: Vec<u64> = at.iter().flatten().map(|b| b.size).collect();
    let total: u64 = sizes.iter().sum();
    if sizes.iter().any(|s| *s > MAX_FILE_BYTES) || total > *budget {
        return Ok(None);
    }
    *budget -= total;
    let oids: Vec<String> = at.iter().flatten().map(|b| b.oid.clone()).collect();
    let mut read = state.storage.blobs_by_id(repo, &oids, MAX_FILE_BYTES as usize).await?.into_iter();
    Ok(Some(
        paths.iter().zip(at).map(|(path, b)| (path.to_string(), b.and_then(|_| read.next().flatten().map(|(_, data)| data)))).collect(),
    ))
}

/// The path of the tree a symbolic link at `link` to `target` leads to; `None` out of the tree.
fn follow(link: &str, target: &str) -> Option<String> {
    if target.starts_with('/') {
        return None;
    }
    let mut parts: Vec<&str> = link.split('/').collect();
    parts.pop();
    for part in target.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

// ------------------------------------------------------------ asking

/// What a registry answered about a name.
enum Asked {
    Found(card::Answer, Option<String>),
    /// It has no such name.
    Missing,
    /// As last time (the ETag matched).
    Unchanged,
}

/// Ask the registries about the project's names that are due, while the project is public and
/// the card on: checked again before each request.
pub async fn ask(state: &AppState, project_id: i64) -> anyhow::Result<()> {
    let cfg = &state.cfg.install_card;
    let due = forgust_db::install::stale(&state.db, project_id, &asked(cfg)).await?;
    if due.is_empty() {
        return Ok(());
    }
    let client = crate::tls::http_client().timeout(TIMEOUT).redirect(reqwest::redirect::Policy::none()).build()?;
    let mut answers = 0;
    for name in due {
        let Some(p) = forgust_db::projects::find(&state.db, project_id).await? else { break };
        if !on(state, &p).await? {
            break;
        }
        let Some(e) = ecosystem(&name.ecosystem) else { continue };
        let base = registry_url(cfg, e).trim_end_matches('/');
        if base.is_empty() || !valid(e, &name.name) {
            continue;
        }
        pace(state, &name.ecosystem).await?;
        // an answer this server cannot read back is asked for whole, not as unchanged
        let readable = name.unusable.clone().is_none_or(|u| serde_json::from_value::<Unusable>(u).is_ok());
        let etag = name.etag.as_deref().filter(|_| readable);
        match fetch(&client, e, base, &name.name, etag).await {
            Ok(Asked::Found(a, etag)) => {
                let unusable = a.unusable.as_ref().map(|u| serde_json::to_value(u).unwrap_or(Value::Null));
                let answer = forgust_db::install::Answer {
                    found: true,
                    version: a.version.as_deref(),
                    urls: &a.urls,
                    unusable,
                    etag: etag.as_deref(),
                };
                forgust_db::install::answered(&state.db, &name.ecosystem, &name.name, &answer).await?;
            }
            Ok(Asked::Missing) => {
                let answer = forgust_db::install::Answer { found: false, version: None, urls: &[], unusable: None, etag: None };
                forgust_db::install::answered(&state.db, &name.ecosystem, &name.name, &answer).await?;
            }
            Ok(Asked::Unchanged) => forgust_db::install::unchanged(&state.db, &name.ecosystem, &name.name).await?,
            Err(err) => {
                tracing::info!(registry = %name.ecosystem, package = %name.name, error = %err, "install card: no answer");
                forgust_db::install::failed(&state.db, &name.ecosystem, &name.name).await?;
            }
        }
        answers += 1;
    }
    if answers > 0 {
        state.events.publish(Event::Install { project_id });
    }
    Ok(())
}

/// Wait for the registry's turn: a second after it was last asked, by anyone on the instance
/// (asks run one at a time).
async fn pace(state: &AppState, ecosystem: &str) -> anyhow::Result<()> {
    if let Some(last) = forgust_db::install::last_asked(&state.db, ecosystem).await? {
        let since = (Utc::now() - last).to_std().unwrap_or_default();
        if since < PACE {
            tokio::time::sleep(PACE - since).await;
        }
    }
    Ok(())
}

/// Ask a registry (at `base`) about a name.
async fn fetch(client: &reqwest::Client, e: Ecosystem, base: &str, name: &str, etag: Option<&str>) -> anyhow::Result<Asked> {
    // PyPI redirects to a project's normalized name (PEP 503): asked by it
    let pypi = normalized(name);
    let url = match e {
        Ecosystem::Cargo => format!("{base}/api/v1/crates/{name}?include=versions"),
        // a scoped name's slash is escaped, as npm's own client does
        Ecosystem::Npm => format!("{base}/{}/latest", name.replace('/', "%2f")),
        Ecosystem::Pypi => format!("{base}/pypi/{pypi}/json"),
        Ecosystem::Go => anyhow::bail!("Go modules are not asked about"),
    };
    let mut req = client.get(&url).header(USER_AGENT, AGENT).header(ACCEPT, "application/json");
    if let Some(etag) = etag {
        req = req.header(IF_NONE_MATCH, etag);
    }
    let resp = req.send().await?;
    match resp.status() {
        StatusCode::NOT_MODIFIED if etag.is_some() => return Ok(Asked::Unchanged),
        StatusCode::NOT_FOUND | StatusCode::GONE => return Ok(Asked::Missing),
        s if !s.is_success() => anyhow::bail!("{s}"),
        _ => {}
    }
    let mut etag = resp.headers().get(ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
    let mut body = json_of(resp).await?;
    let answer = match e {
        Ecosystem::Cargo => card::crates_answer(&body),
        Ecosystem::Npm => card::npm_answer(&body),
        _ => {
            // PyPI means to drop `releases` (deprecated): the files then come from its Index API
            if body.get("releases").is_none() {
                // the files' ETag is not the JSON's: one yanked would come back as unchanged
                etag = None;
                tokio::time::sleep(PACE).await;
                let index = client
                    .get(format!("{base}/simple/{pypi}/"))
                    .header(USER_AGENT, AGENT)
                    .header(ACCEPT, "application/vnd.pypi.simple.v1+json")
                    .send()
                    .await?
                    .error_for_status()?;
                let files = json_of(index).await?.get("files").cloned().unwrap_or(Value::Null);
                body["releases"] = json!({ "": files });
            }
            card::pypi_answer(&body)
        }
    };
    Ok(Asked::Found(answer, etag))
}

/// A registry's answer: a JSON object of at most [`MAX_ANSWER_BYTES`].
async fn json_of(mut resp: reqwest::Response) -> anyhow::Result<Value> {
    if resp.content_length().is_some_and(|n| n > MAX_ANSWER_BYTES as u64) {
        anyhow::bail!("an answer over {MAX_ANSWER_BYTES} bytes");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp.chunk().await? {
        if bytes.len() + chunk.len() > MAX_ANSWER_BYTES {
            anyhow::bail!("an answer over {MAX_ANSWER_BYTES} bytes");
        }
        bytes.extend_from_slice(&chunk);
    }
    let body: Value = serde_json::from_slice(&bytes)?;
    anyhow::ensure!(body.is_object(), "not a JSON object");
    Ok(body)
}

// ------------------------------------------------------------ the card

/// A project's Install card for a viewer (`maintainer`: one who may hide and show its
/// commands). Nothing while it is not public or the card is off. Asks for what is missing in
/// the background: a read never made, answers over a day old.
pub async fn card(state: &AppState, p: &Project, maintainer: bool) -> anyhow::Result<InstallCard> {
    let mut out = InstallCard::default();
    if !on(state, p).await? {
        return Ok(out);
    }
    let Some(read) = forgust_db::install::read(&state.db, p.id).await? else {
        // never read (a project from before the card): now, and its event brings it
        queue_read(state, p.id).await;
        return Ok(out);
    };
    if maintainer {
        out.incomplete = read.incomplete;
        // once read: what is added shows with what was read
        out.editable = true;
    }
    let lines = forgust_db::install::lines(&state.db, p.id).await?;
    if lines.is_empty() {
        return Ok(out);
    }
    let cfg = &state.cfg.install_card;
    let here = addresses(state, p).await?;
    let now = Utc::now();
    let mut due = false;
    let hosted = hosted(state, p, &lines).await?;
    for l in &lines {
        let (Some(e), Some(u)) = (ecosystem(&l.ecosystem), usage(&l.usage)) else { continue };
        if let Some(h) = hosted.get(&normalized(&l.name)).filter(|_| e == Ecosystem::Pypi) {
            // published by who may push here: whatever the public registry says of the name
            let shown = l.shown.unwrap_or(true);
            if shown || maintainer {
                let line = hosted_line(state, p, l, u, h);
                if shown { out.lines.push(line) } else { out.hidden.push(line) }
            }
            continue;
        }
        let asked = !registry_url(cfg, e).is_empty();
        due |= asked && l.answered_at.is_none_or(|a| now - a > FRESH) && l.tried_at.is_none_or(|t| now - t > RETRY);
        let (verified, why) = match verify(l, asked, &here, now) {
            Ok(h) => (Some(h), None),
            Err(why) if why.reason.vouchable() => (None, Some(why)),
            Err(why) => {
                if maintainer {
                    out.unconfirmed.push(unconfirmed(cfg, l, e, u, why));
                }
                continue;
            }
        };
        // a Maintainer's choice; else verified, or their word by adding it
        let shown = l.shown.unwrap_or(verified.is_some() || l.added);
        if !shown && !maintainer {
            continue;
        }
        let (registry, url) = page(cfg, e, &l.name);
        let line = InstallLine {
            ecosystem: l.ecosystem.clone(),
            name: l.name.clone(),
            usage: l.usage.clone(),
            command: command(cfg, e, u, &l.name),
            registry,
            url,
            // an answer kept from when the registry was asked says nothing now
            version: if asked && l.found == Some(true) { l.version.clone() } else { None },
            verified: verified.is_some(),
            reason: why.as_ref().map(|w| w.reason),
            addresses: why.map(|w| w.addresses).unwrap_or_default(),
            via: verified.map(|h| h.via),
            address: verified.filter(|h| h.via != InstallVia::Project).map(|h| h.shown.clone()),
            added: l.added,
            read: l.read,
        };
        if shown { out.lines.push(line) } else { out.hidden.push(line) }
    }
    if due {
        queue_ask(state, p.id).await;
    }
    Ok(out)
}

/// A package of the card that the project publishes itself: where it is, and what an install gets.
struct Hosted {
    package_id: i64,
    index: String,
    version: String,
}

/// Those of the card's Python packages that the project's own registry offers, by normalized name.
async fn hosted(state: &AppState, p: &Project, lines: &[forgust_db::install::Line]) -> anyhow::Result<HashMap<String, Hosted>> {
    let mut found = HashMap::new();
    let Some(address) = crate::packages::python_address(state, p.id) else { return Ok(found) };
    for l in lines.iter().filter(|l| ecosystem(&l.ecosystem) == Some(Ecosystem::Pypi)) {
        let name = normalized(&l.name);
        if found.contains_key(&name) {
            continue;
        }
        let Some(package) = forgust_db::packages::by_name(&state.db, p.id, forgust_db::packages::PYPI, &name).await? else { continue };
        let versions = forgust_db::packages::versions(&state.db, p.id, &package.format, Some(package.id)).await?;
        let latest = crate::packages::python::latest(&versions, |v| (&v.version, v.yanked_at.is_some()));
        // all yanked: an install finds none
        if let Some(v) = latest.filter(|v| v.yanked_at.is_none()) {
            found.insert(name, Hosted { package_id: package.id, index: format!("{address}/simple/"), version: v.version.clone() });
        }
    }
    Ok(found)
}

fn hosted_line(state: &AppState, p: &Project, l: &forgust_db::install::Line, u: Usage, h: &Hosted) -> InstallLine {
    let verb = match u {
        Usage::Command => "uv tool install",
        Usage::Library => "uv add",
    };
    InstallLine {
        ecosystem: l.ecosystem.clone(),
        name: l.name.clone(),
        usage: l.usage.clone(),
        // named: uv then takes the package from this index alone
        command: format!("{verb} --index {}={} {}", crate::blob::ascii_name(&p.full_path), h.index, l.name),
        registry: crate::registry::host(state),
        url: Some(state.cfg.web_url(&format!("{}/-/python_packages/{}", p.full_path, h.package_id))),
        version: Some(h.version.clone()),
        verified: true,
        reason: None,
        addresses: Vec::new(),
        via: Some(InstallVia::Hosted),
        address: None,
        added: l.added,
        read: l.read,
    }
}

/// What installs the package: from the instance's own registry when it has one.
fn command(cfg: &InstallCardConfig, e: Ecosystem, u: Usage, name: &str) -> String {
    card::command(e, u, name, own_registry(cfg, e).0)
}

/// A command the card does not show, for its Maintainers: with why.
fn unconfirmed(cfg: &InstallCardConfig, l: &forgust_db::install::Line, e: Ecosystem, u: Usage, why: Why) -> InstallUnconfirmed {
    let (registry, url) = page(cfg, e, &l.name);
    InstallUnconfirmed {
        ecosystem: l.ecosystem.clone(),
        name: l.name.clone(),
        usage: l.usage.clone(),
        command: command(cfg, e, u, &l.name),
        registry,
        url,
        reason: why.reason,
        addresses: why.addresses,
        message: why.message,
        since: why.since,
        added: l.added,
        read: l.read,
    }
}

impl InstallReason {
    /// The registry says nothing against the package: shown, unverified, on a Maintainer's word.
    fn vouchable(self) -> bool {
        matches!(self, Self::Pending | Self::NotAsked | Self::NoAddress | Self::Elsewhere | Self::Failing)
    }
}

/// Why a command is not verified, with what goes with it.
struct Why {
    reason: InstallReason,
    addresses: Vec<String>,
    message: Option<String>,
    since: Option<DateTime<Utc>>,
}

impl Why {
    fn of(reason: InstallReason) -> Why {
        Why { reason, addresses: Vec::new(), message: None, since: None }
    }
}

/// The project's address the registry's last answer (`asked`: it is asked at all) gives for a
/// command; else why none.
fn verify<'a>(l: &forgust_db::install::Line, asked: bool, here: &'a [Here], now: DateTime<Utc>) -> Result<&'a Here, Why> {
    if !asked {
        return Err(Why::of(InstallReason::NotAsked));
    }
    let failing = l.failing_since.filter(|f| now - *f > KEPT);
    let failed = || Why { since: failing, ..Why::of(InstallReason::Failing) };
    match l.found {
        // a registry that fails before it ever answered: pending until it has failed for long
        None if failing.is_some() => return Err(failed()),
        None => return Err(Why::of(InstallReason::Pending)),
        Some(false) => return Err(Why::of(InstallReason::Missing)),
        Some(true) if failing.is_some() => return Err(failed()),
        Some(true) => {}
    }
    // an answer that cannot be read back (from an older Forgust) waits for the next one
    let unusable = match l.unusable.clone().map(serde_json::from_value::<Unusable>) {
        Some(Ok(u)) => Some(u),
        Some(Err(_)) => return Err(Why::of(InstallReason::Pending)),
        None => None,
    };
    let answer = card::Answer { version: l.version.clone(), urls: l.urls.clone(), unusable };
    let addresses: Vec<Address> = here.iter().map(|h| h.address.clone()).collect();
    match card::confirm(Some(&answer), &addresses) {
        Ok(i) => Ok(&here[i]),
        Err(Refusal::Unusable(Unusable::Yanked)) => Err(Why::of(InstallReason::Yanked)),
        Err(Refusal::Unusable(Unusable::NoFiles)) => Err(Why::of(InstallReason::NoFiles)),
        Err(Refusal::Unusable(Unusable::Deprecated(m))) => Err(Why { message: Some(m), ..Why::of(InstallReason::Deprecated) }),
        Err(Refusal::Missing) => Err(Why::of(InstallReason::Missing)),
        Err(Refusal::Elsewhere(_)) => {
            let mut named: Vec<String> = Vec::new();
            for a in l.urls.iter().filter_map(|u| card::shown(u)) {
                if !named.iter().any(|n| n.eq_ignore_ascii_case(&a)) {
                    named.push(a);
                }
            }
            let reason = if named.is_empty() { InstallReason::NoAddress } else { InstallReason::Elsewhere };
            Err(Why { addresses: named, ..Why::of(reason) })
        }
    }
}

/// The project's addresses as registries write them: its own and those it had (Forgust leads
/// them here), the ones it was imported from, the one its pull mirror follows.
async fn addresses(state: &AppState, p: &Project) -> anyhow::Result<Vec<Here>> {
    let here = |url: &str, via| Some(Here { address: card::address(url)?, via, shown: card::shown(url)? });
    let before = forgust_db::routes::redirects_for(&state.db, "project", p.id).await?;
    let own = std::iter::once(p.full_path.clone()).chain(before).filter_map(|path| here(&state.cfg.web_url(&path), InstallVia::Project));
    let imported = forgust_db::imports::origins(&state.db, p.id).await?.into_iter().filter_map(|o| here(&o.url, InstallVia::Import));
    let mirrored = forgust_db::project_mirrors::pulled_from(&state.db, p.id).await?.and_then(|u| here(&u, InstallVia::Mirror));
    Ok(own.chain(imported).chain(mirrored).collect())
}

/// One of the project's addresses: as compared, how it leads here, and as the card shows it.
struct Here {
    address: Address,
    via: InstallVia,
    shown: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A registry of the instance's own is never checked against the public one; its own API is.
    #[test]
    fn the_public_registry_not_asked_for_an_own_one() {
        let mut cfg = InstallCardConfig { cargo_registry: "corp".into(), npm_registry: "https://npm.corp/".into(), ..Default::default() };
        cfg.npm_url = "https://npm.corp/".into();
        assert_eq!(registry_url(&cfg, Ecosystem::Cargo), "");
        assert_eq!(registry_url(&cfg, Ecosystem::Npm), "https://npm.corp/");
        assert_eq!(registry_url(&cfg, Ecosystem::Pypi), PUBLIC_PYPI);
        cfg.crates_io_url = format!("{PUBLIC_CRATES_IO}/");
        assert_eq!(registry_url(&cfg, Ecosystem::Cargo), "");
        assert_eq!(command(&cfg, Ecosystem::Cargo, Usage::Library, "tool"), "cargo add --registry corp tool");
        assert_eq!(page(&cfg, Ecosystem::Npm, "@acme/w"), ("npm.corp".to_string(), None));
        assert_eq!(page(&cfg, Ecosystem::Pypi, "w"), ("PyPI".to_string(), Some("https://pypi.org/project/w/".to_string())));
    }

    #[test]
    fn names_a_registry_may_have() {
        for (e, name, ok) in [
            (Ecosystem::Cargo, "ripgrep", true),
            (Ecosystem::Cargo, "serde_json", true),
            (Ecosystem::Cargo, "1password", false),
            (Ecosystem::Cargo, "a/b", false),
            (Ecosystem::Npm, "@acme/tool", true),
            (Ecosystem::Npm, "JSONStream", true),
            (Ecosystem::Npm, "@acme/a/b", false),
            (Ecosystem::Npm, "..", false),
            (Ecosystem::Npm, "_private", false),
            (Ecosystem::Npm, "a?b", false),
            (Ecosystem::Pypi, "typing_extensions", true),
            (Ecosystem::Pypi, "zope.interface", true),
            (Ecosystem::Pypi, "tool-", false),
            (Ecosystem::Pypi, "a b", false),
            (Ecosystem::Go, "github.com/acme/tool", false),
        ] {
            assert_eq!(valid(e, name), ok, "{e:?} {name}");
        }
        assert!(!valid(Ecosystem::Cargo, &"a".repeat(65)));
    }

    #[test]
    fn the_package_named_like_the_project_first() {
        let line =
            |name: &str, usage| card::Line { ecosystem: Ecosystem::Npm, name: name.into(), usage, command: format!("npm install {name}") };
        let order = |lines: Vec<card::Line>, project: &[&str]| {
            named_first(lines, project).into_iter().map(|l| (l.name, l.usage)).collect::<Vec<_>>()
        };
        let lib = Usage::Library;
        let cmd = Usage::Command;
        // both rows of the package, in their order; the others in the manifests'
        assert_eq!(
            order(
                vec![line("@browserless/ai", lib), line("browserless", lib), line("browserless", cmd), line("@browserless/cli", cmd)],
                &["browserless", "browserless"]
            ),
            [("browserless".into(), lib), ("browserless".into(), cmd), ("@browserless/ai".into(), lib), ("@browserless/cli".into(), cmd)]
        );
        // its scope aside, by the project's path or its name, case and separators aside
        assert_eq!(order(vec![line("@stencil/cli", cmd), line("@stencil/core", lib)], &["core", "Stencil Core"])[0].0, "@stencil/core");
        assert_eq!(order(vec![line("other", lib), line("my_tool", lib)], &["my-tool", "My Tool"])[0].0, "my_tool");
        assert_eq!(order(vec![line("other", lib), line("my.tool", lib)], &["shop", "My Tool"])[0].0, "my.tool");
        // none named so: as they were
        assert_eq!(
            order(vec![line("b", lib), line("a", lib), line("pangu", lib)], &["pangu.py", "pangu.py"]),
            [("b".into(), lib), ("a".into(), lib), ("pangu".into(), lib)]
        );
    }

    #[test]
    fn links_in_the_tree() {
        assert_eq!(follow("README.md", "docs/README.md").as_deref(), Some("docs/README.md"));
        assert_eq!(follow("packages/tool/README.md", "../../README.md").as_deref(), Some("README.md"));
        assert_eq!(follow("a/b", "./c/../d").as_deref(), Some("a/d"));
        assert_eq!(follow("README.md", "../outside"), None);
        assert_eq!(follow("README.md", "/etc/passwd"), None);
        assert_eq!(follow("a/b", ".."), None);
    }
}
