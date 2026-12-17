//! assay maps a repository into blocks: what can be built, run or deployed apart (a package,
//! an image, a service, a database's schema, a chart, infrastructure code, the CI, the docs),
//! the links between them, and the people who know them. It reads manifests, so it runs on any repository, on any forge;
//! forgust's Smart View shows what it finds. See docs/smart-view.md.
//!
//! ```no_run
//! let map = forgust_assay::map(std::path::Path::new("."), &forgust_assay::Options::default())?;
//! for b in &map.blocks {
//!     println!("{} ({:?}): {} files", b.id, b.kind, b.files);
//! }
//! println!("{:?}", map.block_of("src/main.rs").map(|b| &b.id));
//! # anyhow::Ok(())
//! ```
//!
//! [`map`] reads a folder; without a working copy, gather a [`Snapshot`] (the paths, the text
//! of those [`reads`] picks out, the history) and call [`map_snapshot`]. Forgust's server
//! makes the [`report`] of a working copy ([`report::report_asked`]) in a process of its own.

mod codeowners;
mod config;
mod contracts;
mod detect;
mod files;
mod history;
pub mod install;
mod lang;
mod migrations;
pub mod model;
mod people;
pub mod report;
mod sql;
mod view;
mod yaml;

use std::collections::{HashMap, HashSet};
use std::path::Path;

pub use config::{BlockConfig, Config, FILE as CONFIG_FILE, LinkConfig, PeopleConfig};
pub use detect::ci::workflow_job;
use detect::{Draft, Job, To, folders};
pub use files::{Patterns, excluded_by_default};
pub use history::{
    BlockRef, Changes, Chapter, ContractChange, ContractHow, History, HistoryOptions, KindChanged, MAX_LISTED, MAX_MAPS, Renamed, Start,
    changes, changes_since, history, net_contracts,
};
pub use migrations::{DbChange, DbWhat, MigrationsChange, net_migrations};
pub use model::*;
use model::{depth, holds};
pub use people::Commit;
pub use view::page;

/// How many days of history tell who knows a block, unless assay.toml says.
pub const DAYS: u32 = 365;

/// Raised when the same commit is no longer mapped the same way (other blocks, names or links):
/// a forge then makes again the maps and the histories an older engine left it.
pub const ENGINE: i32 = 1;

#[derive(Debug, Clone)]
pub struct Options {
    /// Read the git history for the people who know each block.
    pub people: bool,
    /// How many days of it; assay.toml's, else [`DAYS`].
    pub days: Option<u32>,
    /// The repository's name, which the block of its top folder takes; the folder's without one
    /// (a CI job's clone is in a folder of the runner's naming).
    pub name: Option<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self { people: true, days: None, name: None }
    }
}

/// A repository as assay reads it, gathered beforehand: what [`map_snapshot`] maps, with no
/// working copy at hand.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    /// The repository's name: the block of its top folder takes it.
    pub name: String,
    /// The commit it is at; none out of git.
    pub commit: Option<String>,
    /// Every file, by its path from the top, `/`-separated.
    pub files: Vec<String>,
    /// The text of the files [`reads`] picks out. One missing is reported as not read.
    pub texts: HashMap<String, String>,
    /// The commits of the last [`history_days`] days, merges left out; `None` leaves the
    /// people out.
    pub history: Option<Vec<Commit>>,
}

/// Whether assay reads this file's text: a manifest, a Dockerfile, a compose file, a CI
/// configuration, CODEOWNERS, assay.toml. Those under the folders left out of every map
/// (`node_modules`, `vendor`, fixtures…) are not, nor a SQL migration named like one
/// (`migrations/0001_x/Dockerfile.sql`): a forge's own maps read no SQL.
pub fn reads(path: &str) -> bool {
    (path == CONFIG_FILE || codeowners::LOCATIONS.contains(&path) || detect::reads(path))
        && !files::excluded_by_default(path)
        && !detect::sql_migration(path)
}

/// Whether assay gathers this file's text where it reads a clone itself (a folder, the
/// history): those [`reads`] picks out, the contracts it compares and the generators'
/// configurations naming them, and the SQL migrations, which a forge's own maps do without.
pub(crate) fn gathers(path: &str) -> bool {
    reads(path) || contracts::named(path) || contracts::configures_generator(path) || detect::sql_migration(path)
}

/// A file of the repository past this size is not read (a contract or a migration is compared
/// up to half of it, and says when it is larger).
pub(crate) const MAX_FILE_BYTES: u64 = 16 << 20;

/// The bytes of `path`, a file of the repository at `root` (canonical), when it is a regular file
/// of at most [`MAX_FILE_BYTES`], or a link to one in the repository. A link to anything else is
/// not read: it may point anywhere on the machine that maps the repository (a server's secrets,
/// `/dev/zero`).
pub(crate) fn read_regular(root: &Path, path: &Path) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let target = path.canonicalize().ok()?;
    let meta = target.metadata().ok()?;
    if !target.starts_with(root) || !meta.file_type().is_file() || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    // a file that grew since is cut, not read to its end
    std::fs::File::open(&target).ok()?.take(MAX_FILE_BYTES).read_to_end(&mut bytes).ok()?;
    Some(bytes)
}

/// The text of a file assay gathers: none when it is not UTF-8, but for a SQL migration, read
/// all the same (UTF-16, a comment in Latin-1): what it does is told rather than left out.
pub(crate) fn text_of(path: &str, bytes: Vec<u8>) -> Option<String> {
    match String::from_utf8(bytes) {
        Ok(text) => Some(text),
        Err(e) if detect::sql_migration(path) => Some(sql::decode(e.as_bytes())),
        Err(_) => None,
    }
}

/// How many days of history a [`Snapshot`] needs: assay.toml's `[people] days` (`texts`: the
/// snapshot's), else [`DAYS`].
pub fn history_days(texts: &HashMap<String, String>) -> u32 {
    texts.get(CONFIG_FILE).and_then(|t| Config::parse(t).ok()).and_then(|c| c.people.days).unwrap_or(DAYS)
}

/// The map of the repository at `root`: a folder, in git or not.
pub fn map(root: &Path, opts: &Options) -> anyhow::Result<RepoMap> {
    map_snapshot(&snapshot(root, opts)?.0)
}

/// The folder at `root` as assay reads it, and how many days of its history were asked for.
fn snapshot(root: &Path, opts: &Options) -> anyhow::Result<(Snapshot, u32)> {
    let root = root.canonicalize()?;
    let (files, in_git) = files::list(&root)?;
    let mut texts = HashMap::new();
    for f in files.iter().filter(|f| gathers(f)) {
        // a link to a migration is read as git keeps it, with no text: as its base is read, so
        // that it is not told changed
        let path = root.join(f);
        if detect::sql_migration(f) && path.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()) {
            continue;
        }
        // one that cannot be read is reported as not read
        if let Some(bytes) = read_regular(&root, &path)
            && let Some(t) = text_of(f, bytes)
        {
            texts.insert(f.clone(), t);
        }
    }
    let days = opts.days.unwrap_or_else(|| history_days(&texts));
    let history = if in_git && opts.people { people::history(&root, days) } else { None };
    let commit = if in_git { people::head(&root) } else { None };
    let name = opts.name.clone().unwrap_or_else(|| root.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default());
    Ok((Snapshot { name, commit, files, texts, history }, days))
}

/// The map of a repository gathered beforehand. Fails only on an assay.toml that cannot be
/// read: what it says would be left out without a word.
pub fn map_snapshot(s: &Snapshot) -> anyhow::Result<RepoMap> {
    map_cached(s, &mut Caches::default())
}

/// What the contracts' and the migrations' texts were read as by the maps before: the history's,
/// one commit after the other.
#[derive(Default)]
pub(crate) struct Caches {
    contracts: contracts::Cache,
    pub(crate) migrations: migrations::Cache,
}

/// The map of a repository by its manifests alone, whatever fills their folders: the packages it
/// may publish, where [`install`] looks for them.
pub fn map_manifests(s: &Snapshot) -> anyhow::Result<RepoMap> {
    map_by(s, &mut Caches::default(), false)
}

/// [`map_snapshot`], with what the maps before read.
pub(crate) fn map_cached(s: &Snapshot, cache: &mut Caches) -> anyhow::Result<RepoMap> {
    map_by(s, cache, true)
}

/// The map, each folder the block's of the language that fills it (`by_code`), or the manifest's.
fn map_by(s: &Snapshot, cache: &mut Caches, by_code: bool) -> anyhow::Result<RepoMap> {
    let config = match s.texts.get(CONFIG_FILE) {
        Some(text) => Config::parse(text)?,
        None if s.files.iter().any(|f| f == CONFIG_FILE) => anyhow::bail!("{CONFIG_FILE}: could not be read"),
        None => Config::default(),
    };
    let excludes = files::Patterns::new(files::DEFAULT_EXCLUDES.iter().map(|p| p.to_string()).chain(config.exclude.iter().cloned()))?;
    let listed: Vec<String> = s.files.iter().filter(|f| !excludes.matches(f)).cloned().collect();

    let mut cx = detect::detect(&s.name, &listed, &s.texts);
    if by_code {
        detect::settle(&mut cx);
    } else {
        cx.drafts.retain(|d| !d.gathers);
    }
    let mut warnings = std::mem::take(&mut cx.warnings);
    let jobs = std::mem::take(&mut cx.jobs);
    let pending = std::mem::take(&mut cx.pending);
    let parts = std::mem::take(&mut cx.parts);
    let mut drafts = std::mem::take(&mut cx.drafts);

    // ids, settled in a stable order: by kind, then where each was found; but first those the
    // manifests give, so that what the code alone tells takes none of theirs
    let by_kind = |a: &Draft, b: &Draft| (order(a.kind), &a.key).cmp(&(order(b.kind), &b.key));
    drafts.sort_by(|a, b| a.by_code().cmp(&b.by_code()).then_with(|| by_kind(a, b)));
    let mut taken = HashSet::new();
    let mut drafts: Vec<(Draft, String)> = drafts
        .into_iter()
        .map(|d| {
            let id = unique(&d.want_id, d.kind, &mut taken);
            (d, id)
        })
        .collect();
    drafts.sort_by(|(a, _), (b, _)| by_kind(a, b));
    let mut id_of: HashMap<String, String> = HashMap::new();
    let mut npm: HashMap<String, String> = HashMap::new();
    // a Cargo package's id → its name and its binaries'
    let mut cargo_names: HashMap<String, Vec<String>> = HashMap::new();
    // a name an image may be pulled by → the images'
    let mut images: HashMap<String, Vec<String>> = HashMap::new();
    let mut blocks = Vec::new();
    for (d, id) in drafts {
        id_of.insert(d.key, id.clone());
        for a in d.aliases.iter().map(|a| detect::slug(a)) {
            let ids = images.entry(a).or_default();
            if !ids.contains(&id) {
                ids.push(id.clone());
            }
        }
        match (d.kind, d.package) {
            (Kind::Node, Some(p)) => {
                npm.insert(p, id.clone());
            }
            (Kind::Rust, Some(p)) => {
                cargo_names.insert(id.clone(), std::iter::once(p).chain(d.bins).collect());
            }
            _ => {}
        }
        blocks.push(Block {
            id,
            name: d.name,
            description: d.description,
            kind: d.kind,
            role: d.role,
            roots: d.roots,
            manifests: d.manifests,
            parent: None,
            image: d.image,
            files: 0,
            languages: Vec::new(),
            language: None,
            jobs: Vec::new(),
            owners: Vec::new(),
            people: Vec::new(),
            bus_factor: None,
            source: Source::Detected,
        });
    }

    // a package that is part of another block: what names it names that block
    for (d, into) in parts {
        let Some(id) = id_of.get(&into).cloned() else { continue };
        match (d.kind, d.package) {
            (Kind::Node, Some(p)) => {
                npm.entry(p).or_insert_with(|| id.clone());
            }
            (Kind::Rust, Some(p)) => cargo_names.entry(id.clone()).or_default().extend(std::iter::once(p).chain(d.bins)),
            _ => {}
        }
        id_of.insert(d.key, id);
    }

    // assay.toml's corrections first: the links found then reach the blocks as it has them (one
    // it declares, the roots it gives, the block another was merged into)
    let gone = config.apply_blocks(&mut blocks, &mut warnings);
    // a block merged into another lends it its Cargo names, for a build naming them
    for (from, into) in gone.merged() {
        if let Some(names) = cargo_names.get(from).cloned() {
            cargo_names.entry(into).or_default().extend(names);
        }
    }
    let current = |key: &str| id_of.get(key).and_then(|id| gone.follow(id));

    // each file to the block with the deepest root holding it
    let index = Index::new(&blocks);
    let mut per_block: Vec<Vec<&str>> = vec![Vec::new(); blocks.len()];
    let mut unassigned = Unassigned::default();
    for f in &listed {
        match index.of(f) {
            Some(i) => per_block[i].push(f),
            None => {
                unassigned.files += 1;
                if unassigned.sample.len() < 10 {
                    unassigned.sample.push(f.clone());
                }
            }
        }
    }
    let places = Places::new(&blocks, &per_block);

    // the links found, now that every block is known
    let mut links = Vec::new();
    // what each image is made of, by all it copies; a chart or a module uses a block by any part
    let mut copies: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut made: HashMap<&str, HashSet<usize>> = HashMap::new();
    for p in &pending {
        let from = p.from.as_str();
        match &p.to {
            To::Within(path) | To::Built { path, .. } if p.kind == LinkKind::Builds => copies.entry(from).or_default().push(path),
            To::Within(path) => made.entry(from).or_default().extend(places.at(path, false)),
            To::Around { dir, .. } => made.entry(from).or_default().extend(places.holder(dir, false).map(|(i, _)| i)),
            _ => {}
        }
    }
    for (image, paths) in copies {
        made.entry(image).or_default().extend(places.made_of(&paths));
    }
    let none = HashSet::new();
    // the Cargo packages a build names, of those copied; the others are there for it to resolve
    let named =
        |id: &str, names: &[String]| cargo_names.get(id).filter(|_| !names.is_empty()).map(|own| own.iter().any(|n| names.contains(n)));
    for p in &pending {
        let Some(from) = current(&p.from) else { continue };
        let targets: Vec<String> = match &p.to {
            To::Key(k) => current(k).into_iter().collect(),
            To::Npm(name) => npm.get(name).and_then(|id| gone.follow(id)).into_iter().collect(),
            To::Within(path) => places.copied(path, made.get(p.from.as_str()).unwrap_or(&none)),
            To::Built { path, names } => {
                let mut ids = places.copied(path, made.get(p.from.as_str()).unwrap_or(&none));
                ids.retain(|id| named(id, names) != Some(false));
                ids
            }
            To::Around { dir, names } => {
                let around = places.ids(places.holder(dir, false).map(|(i, _)| i));
                let built = blocks.iter().filter(|b| named(&b.id, names) == Some(true)).map(|b| b.id.clone());
                around.into_iter().filter(|id| named(id, names) != Some(false)).chain(built).collect()
            }
            To::Image { image, context } => match id_of.get(image) {
                Some(id) => gone.follow(id).into_iter().collect(),
                None => places.copied(context, &places.made_of(&[context])),
            },
            To::ImageNamed(reference) => pulled(&images, reference, &s.name).iter().filter_map(|id| gone.follow(id)).collect(),
        };
        for to in targets.into_iter().filter(|t| *t != from) {
            push_link(&mut links, Link { from: from.clone(), to, kind: p.kind, certainty: p.certainty, via: p.via.clone() });
        }
    }

    let working: Vec<Vec<String>> = jobs.iter().map(|job| places.worked_on(&job.paths)).collect();

    config.apply_links(&blocks, &mut links, &mut warnings);
    parents(&mut blocks);

    let shared = detect::code::Shared::new(&listed);
    for (b, fs) in blocks.iter_mut().zip(&per_block) {
        b.files = fs.len();
        b.languages = detect::code::languages(fs, b, shared);
        b.language = detect::code::written_in(&b.languages).filter(|_| b.kind == Kind::Code).map(str::to_string);
    }

    assign_jobs(&mut blocks, &working, &jobs, &config);
    owners(s, &mut blocks, &per_block, &config, &mut warnings);
    if let Some(commits) = &s.history {
        people::attach(&mut blocks, commits, |p| index.of(p), &config.people.exclude);
    }

    let (contracts, unread_contracts) = contracts::find(&listed, &s.texts, &blocks, |p| index.of(p), &mut warnings, &mut cache.contracts);
    let migrations = migrations::find(&listed, &s.texts, &blocks, &mut cache.migrations);

    links.sort_by(|a, b| (&a.from, &a.to, a.kind as u8).cmp(&(&b.from, &b.to, b.kind as u8)));
    Ok(RepoMap { schema: SCHEMA, commit: s.commit.clone(), blocks, links, unassigned, warnings, contracts, unread_contracts, migrations })
}

/// Adds a link, unless the same one (ends and kind) is there; a declared one replaces a guess.
pub(crate) fn push_link(links: &mut Vec<Link>, l: Link) {
    match links.iter_mut().find(|x| x.from == l.from && x.to == l.to && x.kind == l.kind) {
        Some(have) if have.certainty == Certainty::Inferred && l.certainty == Certainty::Declared => *have = l,
        Some(_) => {}
        None => links.push(l),
    }
}

/// The images a reference may pull (`registry.example.com/shop/api:1.2`): those named `api`;
/// else, for `shop-api` in the repository `shop`, those named `api`.
fn pulled<'a>(images: &'a HashMap<String, Vec<String>>, reference: &str, repository: &str) -> &'a [String] {
    let Some(name) = detect::image_name(reference) else { return &[] };
    let short = name.strip_prefix(&format!("{}-", detect::slug(repository))).map(str::to_string);
    images.get(&name).or_else(|| short.and_then(|s| images.get(&s))).map(Vec::as_slice).unwrap_or_default()
}

/// Packages first, then what runs them, what deploys them, then the rest.
fn order(k: Kind) -> u8 {
    match k {
        Kind::Rust => 0,
        Kind::Node => 1,
        Kind::Python => 2,
        Kind::Go => 3,
        Kind::Code => 4,
        Kind::Migrations => 5,
        Kind::Docker => 6,
        Kind::Service => 7,
        Kind::Helm => 8,
        Kind::Kubernetes => 9,
        Kind::Ansible => 10,
        Kind::Terraform => 11,
        Kind::Pulumi => 12,
        Kind::Ci => 13,
        Kind::Docs => 14,
        Kind::Other => 15,
    }
}

fn kind_name(k: Kind) -> &'static str {
    match k {
        Kind::Rust => "rust",
        Kind::Node => "node",
        Kind::Python => "python",
        Kind::Go => "go",
        Kind::Code => "code",
        Kind::Docker => "docker",
        Kind::Service => "service",
        Kind::Helm => "helm",
        Kind::Kubernetes => "kubernetes",
        Kind::Ansible => "ansible",
        Kind::Terraform => "terraform",
        Kind::Pulumi => "pulumi",
        Kind::Migrations => "migrations",
        Kind::Ci => "ci",
        Kind::Docs => "docs",
        Kind::Other => "other",
    }
}

/// `want`, else with its kind (`web-node` beside the `web` crate), else numbered.
fn unique(want: &str, kind: Kind, taken: &mut HashSet<String>) -> String {
    let mut id = want.to_string();
    if taken.contains(&id) {
        id = format!("{want}-{}", kind_name(kind));
    }
    let base = id.clone();
    let mut n = 2;
    while taken.contains(&id) {
        id = format!("{base}-{n}");
        n += 1;
    }
    taken.insert(id.clone());
    id
}

/// What deploys: a chart, manifests, playbooks, infrastructure code.
fn deploys(k: Kind) -> bool {
    matches!(k, Kind::Helm | Kind::Kubernetes | Kind::Ansible | Kind::Terraform | Kind::Pulumi)
}

/// Whose a path is: the blocks, with the files each is made of.
struct Places<'a> {
    blocks: &'a [Block],
    /// What each is made of: the code of what holds some; else every file (a site's pages, a
    /// chart's).
    files: Vec<Vec<&'a str>>,
}

impl<'a> Places<'a> {
    fn new(blocks: &'a [Block], files: &[Vec<&'a str>]) -> Self {
        let code = |f: &&str| lang::of(f).is_some_and(|l| lang::family(l).is_some());
        let its = |(b, files): (&Block, &Vec<&'a str>)| {
            let its: Vec<&str> = if b.kind.is_code() { files.iter().copied().filter(code).collect() } else { Vec::new() };
            if its.is_empty() { files.clone() } else { its }
        };
        Self { blocks, files: blocks.iter().zip(files).map(its).collect() }
    }

    /// The blocks a path may be of, with their place: the images' too for a job's (`job`).
    fn candidates(&self, job: bool) -> impl Iterator<Item = (usize, &'a Block)> {
        self.blocks.iter().enumerate().filter(move |(_, b)| b.kind != Kind::Service && (job || b.kind != Kind::Docker))
    }

    /// The block with the deepest root holding `path`, and that root.
    fn holder(&self, path: &str, job: bool) -> Option<(usize, &'a str)> {
        let mut best: Option<(usize, &str)> = None;
        for (i, b) in self.candidates(job) {
            for r in &b.roots {
                if holds(r, path) && best.is_none_or(|(_, have)| depth(r) > depth(have)) {
                    best = Some((i, r));
                }
            }
        }
        best
    }

    /// The block `path` is of: its folder, its manifest, or some of what it is made of (not the
    /// configuration an image copies from a folder beside its code).
    fn at(&self, path: &str, job: bool) -> Option<usize> {
        let (i, root) = self.holder(path, job)?;
        let b = &self.blocks[i];
        let is = |manifest: &String| manifest == path;
        let its = if b.kind.is_package() && b.manifests.iter().any(is) {
            b.roots.contains(&detect::dir_of(path))
        } else {
            root == path || self.files[i].iter().any(|f| holds(path, f))
        };
        its.then_some(i)
    }

    /// What holds code in a folder of them (`crates`), and for a job's path what deploys too
    /// (`deploy/helm/**`: its charts).
    fn under(&self, path: &str, job: bool) -> Vec<usize> {
        self.candidates(job)
            .filter(|(_, b)| b.kind.is_code() || (job && deploys(b.kind)))
            .filter(|(_, b)| b.roots.iter().any(|r| r != path && holds(path, r)))
            .map(|(i, _)| i)
            .collect()
    }

    fn ids(&self, of: impl IntoIterator<Item = usize>) -> Vec<String> {
        of.into_iter().map(|i| self.blocks[i].id.clone()).collect()
    }

    /// The blocks an image copying all these paths is made of: those whose folder or manifest it
    /// copies, or a fifth of their code at least, not those it takes a script or a sample from.
    fn made_of(&self, paths: &[&str]) -> HashSet<usize> {
        let mut whole = HashSet::new();
        let mut some: HashMap<usize, Vec<&str>> = HashMap::new();
        for path in paths {
            let Some(i) = self.at(path, false) else { continue };
            let b = &self.blocks[i];
            if b.roots.iter().chain(&b.manifests).any(|p| p == path) {
                whole.insert(i);
            } else {
                some.entry(i).or_default().push(path);
            }
        }
        for (i, paths) in some {
            let copied = self.files[i].iter().filter(|f| paths.iter().any(|p| holds(p, f))).count();
            if copied * 5 >= self.files[i].len() {
                whole.insert(i);
            }
        }
        whole
    }

    /// What `path` brings to an image made of the blocks `made`: the block it is of, else the
    /// packages in it (`COPY crates crates`), unless the image has the one around them too: they
    /// are copied for that one.
    fn copied(&self, path: &str, made: &HashSet<usize>) -> Vec<String> {
        match self.at(path, false) {
            Some(i) if made.contains(&i) => self.ids([i]),
            Some(_) => Vec::new(),
            None if self.holder(path, false).is_some_and(|(i, _)| made.contains(&i)) => Vec::new(),
            None => self.ids(self.under(path, false)),
        }
    }

    /// What a CI job with these paths runs for: the blocks they are of, and for a folder that is
    /// none's, those in it.
    fn worked_on(&self, paths: &[String]) -> Vec<String> {
        let mut out = Vec::new();
        for path in folders(paths) {
            let whole = self.holder(&path, true).is_some_and(|(_, root)| root == path);
            out.extend(self.at(&path, true));
            if !whole {
                out.extend(self.under(&path, true));
            }
        }
        self.ids(out)
    }
}

/// Each block's parent: the block with the deepest root holding its first one, but one that is
/// already inside it (blocks of several roots may hold each other's first one): never a loop.
fn parents(blocks: &mut [Block]) {
    let roots: Vec<(usize, String)> = blocks.iter().enumerate().flat_map(|(i, b)| b.roots.iter().map(move |r| (i, r.clone()))).collect();
    let mut parent_of: Vec<Option<usize>> = vec![None; blocks.len()];
    for i in 0..blocks.len() {
        let Some(first) = blocks[i].roots.first() else { continue };
        let mut holding: Vec<&(usize, String)> = roots.iter().filter(|(j, r)| *j != i && r != first && holds(r, first)).collect();
        holding.sort_by_key(|(_, r)| std::cmp::Reverse(depth(r)));
        // whether `j` is inside `i`, by the parents settled so far
        let inside = |mut j: usize| {
            while let Some(up) = parent_of[j] {
                if up == i {
                    return true;
                }
                j = up;
            }
            false
        };
        parent_of[i] = holding.into_iter().map(|(j, _)| *j).find(|j| !inside(*j));
    }
    for (i, parent) in parent_of.into_iter().enumerate() {
        blocks[i].parent = parent.map(|j| blocks[j].id.clone());
    }
}

/// Roots to blocks, for finding a path's block by walking up its folders.
struct Index(HashMap<String, usize>);

impl Index {
    fn new(blocks: &[Block]) -> Self {
        let mut by_root = HashMap::new();
        for (i, b) in blocks.iter().enumerate() {
            for r in &b.roots {
                by_root.entry(r.clone()).or_insert(i);
            }
        }
        Self(by_root)
    }

    fn of(&self, path: &str) -> Option<usize> {
        let mut cur = path;
        loop {
            if let Some(i) = self.0.get(cur) {
                return Some(*i);
            }
            match cur.rsplit_once('/') {
                Some((up, _)) => cur = up,
                None => return self.0.get(".").copied(),
            }
        }
    }
}

/// The CI jobs of each block: those it was found to have (`of`, by job), and those assay.toml gives
/// it by name or glob.
fn assign_jobs(blocks: &mut [Block], of: &[Vec<String>], jobs: &[Job], config: &Config) {
    for (job, ids) in jobs.iter().zip(of) {
        for b in blocks.iter_mut().filter(|b| ids.contains(&b.id)) {
            if !b.jobs.contains(&job.name) {
                b.jobs.push(job.name.clone());
            }
        }
    }
    for b in blocks.iter_mut() {
        let Some(patterns) = config.blocks.get(&b.id).map(|c| &c.jobs).filter(|j| !j.is_empty()) else { continue };
        for p in patterns {
            let glob = globset::Glob::new(p).ok().map(|g| g.compile_matcher());
            // a workflow's job by its key alone too: `e2e-*` for `ci/e2e-chrome`
            let mut names: Vec<&str> = jobs
                .iter()
                .filter(|j| glob.as_ref().is_some_and(|g| g.is_match(&j.name) || g.is_match(&j.key)))
                .map(|j| j.name.as_str())
                .collect();
            // a plain name stands for a job even when the CI could not be read (includes)
            if names.is_empty() && !p.contains(['*', '?', '[', '{']) {
                names.push(p);
            }
            for n in names {
                if !b.jobs.iter().any(|j| j == n) {
                    b.jobs.push(n.to_string());
                }
            }
        }
    }
}

/// The people declared for each block: CODEOWNERS' owners of at least half of its files, and
/// assay.toml's referents.
fn owners(s: &Snapshot, blocks: &mut [Block], per_block: &[Vec<&str>], config: &Config, warnings: &mut Vec<String>) {
    let rules = codeowners::LOCATIONS.iter().find(|l| s.files.iter().any(|f| f == *l)).and_then(|l| {
        let text = s.texts.get(*l).ok_or_else(|| anyhow::anyhow!("could not be read"));
        match text.and_then(|t| codeowners::Codeowners::parse(t)) {
            Ok(c) => Some(c),
            Err(e) => {
                warnings.push(format!("{l}: {e}"));
                None
            }
        }
    });
    for (b, files) in blocks.iter_mut().zip(per_block) {
        if let Some(rules) = &rules
            && !files.is_empty()
        {
            let mut count: Vec<(String, usize)> = Vec::new();
            for f in files {
                for o in rules.owners_of(f) {
                    match count.iter_mut().find(|(x, _)| *x == o) {
                        Some((_, n)) => *n += 1,
                        None => count.push((o, 1)),
                    }
                }
            }
            b.owners = count.into_iter().filter(|(_, n)| n * 2 >= files.len()).map(|(o, _)| o).collect();
        }
        for r in config.blocks.get(&b.id).map(|c| c.referents.as_slice()).unwrap_or_default() {
            if !b.owners.contains(r) {
                b.owners.push(r.clone());
            }
        }
    }
}
