//! Finding the blocks. Each detector reads the manifests of one kind and adds blocks, the
//! links it reads (to a block named by its path, its package name or its image's, which
//! another detector may find), and the CI jobs with the paths they run for.

mod ansible;
mod build;
mod cargo;
pub(crate) mod ci;
pub(crate) mod code;
mod compose;
mod docker;
mod docs;
mod go;
mod helm;
mod kubernetes;
mod migrations;
mod node;
mod pulumi;
mod python;
mod terraform;

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::Value;

pub(crate) use docker::is_dockerfile;
pub(crate) use migrations::{sql_file as sql_migration, version_name as migration_name};

use crate::model::{Certainty, Kind, LinkKind, Role};

/// A block as found, before its id is settled and assay.toml corrects it.
pub(crate) struct Draft {
    /// Unique among the drafts: what the links found point at.
    pub key: String,
    /// The id it asks for: its package's or service's name, made a slug.
    pub want_id: String,
    pub name: String,
    pub description: Option<String>,
    pub kind: Kind,
    pub role: Option<Role>,
    pub roots: Vec<String>,
    pub manifests: Vec<String>,
    pub image: Option<String>,
    /// Its package's name, for the dependencies naming it (npm) or a build naming it (Cargo).
    pub package: Option<String>,
    /// It gathers other packages (a workspace's root): a block only when code of its own is there.
    pub gathers: bool,
    /// Its manifest says it is published (npm's `private: false`): a block, whatever its folder holds.
    pub published: bool,
    /// Of code a build file tells (Maven's, CMake's…), not a package's: the family of languages it
    /// builds, which a package's kind says ([`crate::lang::family`]).
    pub family: Option<&'static str>,
    /// A Cargo package's binaries, for a build naming one (`cargo build --bin x`).
    pub bins: Vec<String>,
    /// For an image: the names it may be pulled by (its folder's, its package's, the compose
    /// services building it), for what deploys it to name it (a chart's values, a manifest).
    pub aliases: Vec<String>,
}

impl Draft {
    pub fn new(key: String, name: &str, kind: Kind) -> Self {
        Self {
            key,
            want_id: slug(name),
            name: name.to_string(),
            description: None,
            kind,
            role: None,
            roots: Vec::new(),
            manifests: Vec::new(),
            image: None,
            package: None,
            gathers: false,
            published: false,
            family: None,
            bins: Vec::new(),
            aliases: Vec::new(),
        }
    }

    /// A package, named as its manifest says; without a name there, its folder's is its id, and what
    /// it is called unless it says nothing.
    fn package(key: String, name: Option<&str>, cx: &Ctx, dir: &str, kind: Kind) -> Self {
        match name {
            Some(name) => Self::new(key, name, kind),
            None => Self { name: cx.name_of(dir), ..Self::new(key, &cx.folder_name(dir), kind) },
        }
    }

    /// Whether the manifests alone do not tell it: the code at the top of a workspace, or with no
    /// manifest.
    pub fn by_code(&self) -> bool {
        self.gathers || (self.kind == Kind::Code && self.family.is_none())
    }

    /// Whether a manifest says how to build it: a package's, or a build file's.
    pub fn is_package(&self) -> bool {
        self.kind.is_package() || self.family.is_some()
    }
}

/// What a link found points at, resolved once every block is known and assay.toml has corrected
/// them: a block merged into another then stands for it, one ignored for none.
pub(crate) enum To {
    /// The draft of this key.
    Key(String),
    /// The npm package of this name, when it is one of the repository's.
    Npm(String),
    /// The block holding this path, or the packages under it when it is a folder of them.
    Within(String),
    /// The same, but of the Cargo packages only those a build names (`cargo build -p x`,
    /// `--bin y`): the others are copied for the workspace to resolve, or as what the one
    /// built uses.
    Built { path: String, names: Rc<[String]> },
    /// All there is around the folder `dir` (an image's `COPY . .`, its Dockerfile in `docker/`):
    /// the block it is in, and the Cargo packages the build names.
    Around { dir: String, names: Rc<[String]> },
    /// The draft of this key (an image), else what this folder holds (compose `build`: its
    /// Dockerfile, else its context).
    Image { image: String, context: String },
    /// The image of the repository pulled by this reference (`registry.example.com/shop/api:1.2`):
    /// the one whose folder, package or compose service has its name (`api`).
    ImageNamed(String),
}

pub(crate) struct Pending {
    pub from: String,
    pub to: To,
    pub kind: LinkKind,
    pub certainty: Certainty,
    pub via: String,
}

/// A CI job, and the paths whose changes run it (`rules:changes`, its or its workflow's `paths`).
pub(crate) struct Job {
    /// A workflow's is `ci/test`.
    pub name: String,
    /// Its name in its file: `test`.
    pub key: String,
    pub paths: Vec<String>,
}

/// Folders named for holding code or files, not for what these do: a block is named after the one
/// above.
const PLAIN_NAMES: &[&str] = &["src", "source", "sources", "lib", "code", "files", "main"];

pub(crate) struct Ctx<'a> {
    /// The repository's name, for the block of its top folder.
    name: &'a str,
    pub files: &'a [String],
    /// The text of the files [`reads`] picks out.
    texts: &'a HashMap<String, String>,
    /// In order: a folder's follow each other.
    sorted: Vec<&'a str>,
    pub drafts: Vec<Draft>,
    /// The packages that are part of another block, by its key: what names them reaches it.
    pub parts: Vec<(Draft, String)>,
    pub pending: Vec<Pending>,
    pub jobs: Vec<Job>,
    pub warnings: Vec<String>,
}

impl<'a> Ctx<'a> {
    fn new(name: &'a str, files: &'a [String], texts: &'a HashMap<String, String>) -> Self {
        let mut sorted: Vec<&str> = files.iter().map(String::as_str).collect();
        sorted.sort_unstable();
        Self {
            name,
            files,
            texts,
            sorted,
            drafts: Vec::new(),
            parts: Vec::new(),
            pending: Vec::new(),
            jobs: Vec::new(),
            warnings: Vec::new(),
        }
    }

    /// The files named `name`, wherever they are.
    pub fn named(&self, name: &str) -> Vec<&'a str> {
        self.files.iter().map(String::as_str).filter(|f| file_name(f) == name).collect()
    }

    pub fn exists(&self, path: &str) -> bool {
        self.sorted.binary_search(&path).is_ok()
    }

    /// A folder's name; the repository's own for its top.
    pub fn folder_name(&self, dir: &str) -> String {
        if dir == "." {
            if self.name.is_empty() { "repository".to_string() } else { self.name.to_string() }
        } else {
            file_name(dir).to_string()
        }
    }

    /// What to name the block of a folder: the name of the one that has one ([`telling`]).
    pub fn name_of(&self, dir: &str) -> String {
        self.folder_name(&telling(dir))
    }

    /// Whether some file is at `path` or under it.
    pub fn any_at(&self, path: &str) -> bool {
        any_at(&self.sorted, path)
    }

    /// A file's text; one that could not be read is a warning.
    pub fn read(&mut self, path: &str) -> Option<String> {
        debug_assert!(reads(path), "{path} is read, but `reads` does not pick it out: a forge would not hand it over");
        match self.texts.get(path) {
            Some(s) => Some(s.clone()),
            None => {
                self.warn(path, "could not be read");
                None
            }
        }
    }

    pub fn warn(&mut self, path: &str, e: impl std::fmt::Display) {
        self.warnings.push(format!("{path}: {e}"));
    }

    /// Adds a draft; one already found under its key (a service in two compose files)
    /// takes its manifests instead.
    pub fn add(&mut self, d: Draft) {
        if let Some(have) = self.drafts.iter_mut().find(|x| x.key == d.key) {
            for m in d.manifests {
                if !have.manifests.contains(&m) {
                    have.manifests.push(m);
                }
            }
            have.image = have.image.take().or(d.image);
            have.role = have.role.or(d.role);
        } else {
            self.drafts.push(d);
        }
    }

    pub fn link(&mut self, from: &str, to: To, kind: LinkKind, certainty: Certainty, via: &str) {
        self.pending.push(Pending { from: from.to_string(), to, kind, certainty, via: via.to_string() });
    }
}

/// `dir`, or the first folder above it whose name says what it holds: not `src`.
pub(crate) fn telling(dir: &str) -> String {
    let mut dir = dir.to_string();
    while PLAIN_NAMES.contains(&file_name(&dir)) {
        dir = dir_of(&dir);
    }
    dir
}

/// Whether one of these files, which are in order, is at `path` or under it.
pub(crate) fn any_at(files: &[&str], path: &str) -> bool {
    let first = |from: &str| files.get(files.partition_point(|f| *f < from));
    let under = format!("{path}/");
    path == "." || first(path) == Some(&path) || first(&under).is_some_and(|f| f.starts_with(&under))
}

/// Whether a detector reads this file's text: a manifest (and a pnpm workspace's, which may list
/// no packages), a build file, a Dockerfile, a compose file, a CI configuration, a chart,
/// Kubernetes manifests, Ansible's roles and playbooks, Terraform's modules, a Pulumi project.
pub(crate) fn reads(path: &str) -> bool {
    let name = file_name(path);
    matches!(name, "Cargo.toml" | "package.json" | "pyproject.toml" | "go.mod" | "pnpm-workspace.yaml")
        || build::reads(path)
        || docker::is_dockerfile(name)
        || compose::is_compose(name)
        || ci::reads(path)
        || helm::reads(path)
        || kubernetes::reads(path)
        || ansible::reads(path)
        || terraform::reads(path)
        || pulumi::reads(path)
}

/// Every detector, over the files of a repository (`name`) and the text of those [`reads`]
/// picks out.
pub(crate) fn detect<'a>(name: &'a str, files: &'a [String], texts: &'a HashMap<String, String>) -> Ctx<'a> {
    let mut cx = Ctx::new(name, files, texts);
    cargo::detect(&mut cx);
    node::detect(&mut cx);
    python::detect(&mut cx);
    go::detect(&mut cx);
    build::detect(&mut cx);
    migrations::detect(&mut cx);
    docker::detect(&mut cx);
    compose::detect(&mut cx);
    helm::detect(&mut cx);
    kubernetes::detect(&mut cx);
    ansible::detect(&mut cx);
    terraform::detect(&mut cx);
    // after the packages: a Pulumi program is no package, though it has a package.json
    pulumi::detect(&mut cx);
    ci::detect(&mut cx);
    docs::detect(&mut cx);
    cx
}

/// What the manifests alone do not tell: whose each folder is, by the language that fills it, and
/// the code none of them gives.
pub(crate) fn settle(cx: &mut Ctx) {
    code::settle(cx);
}

/// Whether a file read may name a contract a block reads: a manifest, a Dockerfile, a
/// deployment's file, a generator's configuration (a build.rs, a codegen.yml). Not a CI
/// configuration: a job that checks a contract reads it for no block.
pub(crate) fn cites_contracts(path: &str) -> bool {
    (reads(path) || crate::contracts::configures_generator(path)) && !ci::reads(path)
}

/// The folder of a path: "." at the top.
pub(crate) fn dir_of(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((d, _)) => d.to_string(),
        None => ".".to_string(),
    }
}

pub(crate) fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `rel` from the folder `dir`, `..` and `.` resolved: "." for the top.
pub(crate) fn join(dir: &str, rel: &str) -> String {
    let mut parts: Vec<&str> = if dir == "." || dir.is_empty() { Vec::new() } else { dir.split('/').collect() };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    if parts.is_empty() { ".".to_string() } else { parts.join("/") }
}

/// A manifest's description, unless it says nothing.
pub(crate) fn described(s: Option<&str>) -> Option<String> {
    // what a generator writes in its template, for the project to say what it is
    const PLACEHOLDERS: [&str; 3] = ["Add your description here", "Default template for PDM package", "Demo project for Spring Boot"];
    s.map(str::trim).filter(|s| !s.is_empty() && !PLACEHOLDERS.iter().any(|p| s.eq_ignore_ascii_case(p))).map(str::to_string)
}

/// The name of an image reference, without its registry, owner, tag or digest
/// (`registry:5000/shop/api:1.2@sha256:…` is `api`), as an id; none when a variable or a
/// template stands for it (`${IMAGE}`, `{{ image }}`).
pub(crate) fn image_name(reference: &str) -> Option<String> {
    let path = reference.split('@').next().unwrap_or(reference);
    let last = path.rsplit('/').next().unwrap_or(path);
    let name = last.split(':').next().unwrap_or(last).trim();
    if name.is_empty() || name.contains(['$', '{', '}', ' ']) {
        return None;
    }
    Some(slug(name))
}

/// The images a document names: the values of its `image` keys (a container's), or of keys
/// ending so (a Pulumi stack's `app:apiImage`), and Helm's `image: { registry, repository }`.
pub(crate) fn images_in(v: &Value) -> Vec<String> {
    fn walk(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                for (k, v) in m {
                    let k = k.to_ascii_lowercase();
                    if k == "image" || (k.ends_with("image") && v.is_string()) {
                        let found = match v {
                            Value::String(s) => Some(s.clone()),
                            Value::Object(o) => o.get("repository").or_else(|| o.get("name")).and_then(Value::as_str).map(|r| {
                                o.get("registry").and_then(Value::as_str).map(|g| format!("{g}/{r}")).unwrap_or_else(|| r.to_string())
                            }),
                            _ => None,
                        };
                        if let Some(image) = found {
                            if !out.contains(&image) {
                                out.push(image);
                            }
                            continue;
                        }
                    }
                    walk(v, out);
                }
            }
            Value::Array(items) => items.iter().for_each(|i| walk(i, out)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    walk(v, &mut out);
    out
}

/// A name as an id: lower case letters and digits, dashes between words.
pub(crate) fn slug(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let out = out.trim_end_matches('-');
    if out.is_empty() { "block".to_string() } else { out.to_string() }
}

/// The folders a job's paths name: a `!pattern` leaves files out, and one that starts with a
/// wildcard (`**/*.rs`) names none.
pub(crate) fn folders(paths: &[String]) -> impl Iterator<Item = String> + '_ {
    paths.iter().filter(|p| !p.starts_with('!')).map(|p| literal_prefix(p)).filter(|p| !p.is_empty())
}

/// The part of a path pattern before its first wildcard, as a folder: "" when it starts
/// with one (`**/*.rs`) or names a variable.
pub(crate) fn literal_prefix(pattern: &str) -> String {
    if pattern.contains('$') {
        return String::new();
    }
    let cut = pattern.find(['*', '?', '[', '{']).unwrap_or(pattern.len());
    let head = &pattern[..cut];
    // `crates/a/**` and `crates/a/` are the folder; `crates/a*` its parent
    let head = if cut < pattern.len() && !head.ends_with('/') { head.rsplit_once('/').map(|(d, _)| d).unwrap_or("") } else { head };
    head.trim_start_matches("./").trim_start_matches('/').trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_and_names() {
        assert_eq!(join("crates/a", "../b"), "crates/b");
        assert_eq!(join(".", "./web"), "web");
        assert_eq!(join("web", ".."), ".");
        assert_eq!(dir_of("Cargo.toml"), ".");
        assert_eq!(slug("@forgust/Web UI"), "forgust-web-ui");
        assert_eq!(literal_prefix("crates/forgust-server/**/*"), "crates/forgust-server");
        assert_eq!(literal_prefix("web/src/*.ts"), "web/src");
        assert_eq!(literal_prefix("web/app*"), "web");
        assert_eq!(literal_prefix("**/*.rs"), "");
        assert_eq!(literal_prefix("Dockerfile"), "Dockerfile");
    }

    #[test]
    fn image_references() {
        assert_eq!(image_name("registry.example.com:5000/shop/api:1.2@sha256:00ff").as_deref(), Some("api"));
        assert_eq!(image_name("Shop_Worker").as_deref(), Some("shop-worker"));
        assert_eq!(image_name("{{ registry }}/shop/api:{{ version }}").as_deref(), Some("api"), "only its name counts");
        assert_eq!(image_name("${IMAGE}"), None);
        assert_eq!(image_name("{{ image }}"), None);
        let doc = crate::yaml::parse(
            "api:\n  image:\n    registry: ghcr.io\n    repository: shop/api\n    tag: \"1.2\"\n  imagePullPolicy: Always\n\
             spec:\n  containers:\n    - image: shop/worker:3\n    - image: shop/worker:3\nconfig:\n  shop:jobImage: shop/indexer\n  replicas: 2\n",
        )
        .unwrap();
        // in the order of the document's keys, which serde_json may sort
        let mut found = images_in(&doc);
        found.sort();
        assert_eq!(found, ["ghcr.io/shop/api", "shop/indexer", "shop/worker:3"]);
    }
}
