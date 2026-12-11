//! How to install a repository's own packages from their registry (crates.io, npm, PyPI): the
//! commands the Overview's Install card shows, each one the registry confirms. Read from the
//! manifests and the root README, without building or running anything:
//!
//! - a package counts when it is at the root of the repository, or anywhere when nothing is,
//!   but not in a folder of tests, examples, docs or scripts; npm's workspace roots and web
//!   apps are left out, and so is a package its manifest keeps unpublished, or a procedural
//!   macro another crate of the repository depends on (that crate re-exports it);
//! - an npm package whose manifest declares neither an entry point nor a command (its build
//!   writes them) counts as a library when the root README installs or imports it as one;
//! - the root README names it for its registry: an install command, a dependency line with a
//!   version, a badge, a link to the registry's page, or its code importing the package; its
//!   commands say whether people install the command, the library, or both;
//! - the registry has the name, it can be installed as is, and one of the addresses the
//!   package declares is the repository's ([`confirm`]).
//!
//! Go modules give no command: a module at the root only keeps the packages below it out.
//! [`wanted`] says which files to read, [`lines`] gives the commands, and the registry's answer
//! ([`crates_answer`], [`npm_answer`], [`pypi_answer`]) settles each.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use toml::{Table, Value};

use crate::detect::file_name;
use crate::model::{Kind, RepoMap};

/// The READMEs read at the root, in this order: the first there is the one.
const READMES: &[&str] = &["README.md", "readme.md", "README.rst", "README", "README.markdown", "Readme.md"];
/// The manifests read at the root, whether a block holds them or not.
const ROOT_MANIFESTS: &[&str] = &["Cargo.toml", "package.json", "pyproject.toml", "setup.py", "setup.cfg", "go.mod"];
/// npm packages a web front end is built with: a package using one is an app.
const FRONTENDS: &[&str] =
    &["react", "react-dom", "vue", "svelte", "@sveltejs/kit", "next", "nuxt", "@angular/core", "solid-js", "astro", "vite"];
/// npm packages that serve HTTP: a package using one, with nothing to import or run, is an app.
const SERVERS: &[&str] = &["express", "fastify", "koa", "@nestjs/core", "hono", "@hapi/hapi"];

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// Folders whose packages are scaffolding, never what people install.
static SCAFFOLD: LazyLock<Regex> = LazyLock::new(|| {
    rx(
        r"(?i)(^|/)(tests?|testing|fuzz|examples?|bench(es|mark|marks)?|docs?|playground|scripts|fixtures|e2e|integration|sandbox|demo)(/|$)",
    )
});
static GO_MODULE: LazyLock<Regex> = LazyLock::new(|| rx(r"(?m)^module\s+(\S+)"));
static SETUP_NAME: LazyLock<Regex> = LazyLock::new(|| rx(r#"\bname\s*=\s*["']([\w.-]+)["']"#));
static PNPM_PACKAGES: LazyLock<Regex> = LazyLock::new(|| rx(r"(?m)^packages:"));
static GLOBAL: LazyLock<Regex> = LazyLock::new(|| rx(r"-g\b|--global"));
static OWNER_REPO: LazyLock<Regex> = LazyLock::new(|| rx(r"^[\w.-]+/[\w.-]+$"));
static GITHUB: LazyLock<Regex> =
    LazyLock::new(|| rx(r"(?i)^(?:[a-z+]+://)?(?:[^@/]+@)?(?:www\.)?github\.com[/:]([\w.-]+)/([\w.-]+?)(?:\.git)?(?:[/#?].*)?$"));

/// Where a package is published.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Ecosystem {
    /// Cargo's packages, on crates.io.
    Cargo,
    /// npm's, on the npm registry.
    Npm,
    /// Python's, on PyPI.
    Pypi,
    /// Go modules: read, never given a command.
    Go,
}

/// What people install a package as.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Usage {
    /// A command to run, installed for the user: `cargo install`, `npm install -g`, `uv tool install`.
    Command,
    /// A library, added to a project: `cargo add`, `npm install`, `uv add`.
    Library,
}

/// A package a manifest declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    pub ecosystem: Ecosystem,
    /// Its name, as its manifest gives it.
    pub name: String,
    /// Its folder, from the top: empty at the root.
    pub dir: String,
    /// It has a command to run: a Cargo binary, npm's `bin`, Python's scripts.
    pub command: bool,
    /// It can be used as a library.
    pub library: bool,
    /// An npm web app: a front end, or a server with nothing to import or run.
    pub app: bool,
    /// Its manifest keeps it unpublished: Cargo's `publish = false`, npm's `private`.
    pub unpublished: bool,
    /// An npm root that gathers packages: `workspaces`, pnpm-workspace.yaml's `packages`, Lerna.
    pub gathers: bool,
    /// A procedural-macro crate that another crate of the repository depends on (not a test's,
    /// an example's…): that crate's part, which it re-exports.
    pub part: bool,
}

impl Package {
    pub fn root(&self) -> bool {
        self.dir.is_empty()
    }

    /// In a folder of tests, examples, docs, scripts…: scaffolding.
    pub fn scaffold(&self) -> bool {
        !self.root() && SCAFFOLD.is_match(&self.dir)
    }
}

/// A command for the Install card, once its registry confirms it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Line {
    pub ecosystem: Ecosystem,
    /// The package's name, as its manifest gives it.
    pub name: String,
    pub usage: Usage,
    /// What to run.
    pub command: String,
}

/// What the root README says of a name on its registry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Named {
    /// An install command, or for Cargo a dependency line with a version (not one by path or git).
    pub command: bool,
    /// A link to the registry's page or a badge.
    pub link: bool,
}

impl Named {
    pub fn any(self) -> bool {
        self.command || self.link
    }
}

/// A repository's files as this module reads them.
struct Tree<'a> {
    files: HashSet<&'a str>,
    dirs: HashSet<&'a str>,
    texts: &'a HashMap<String, Vec<u8>>,
}

impl<'a> Tree<'a> {
    fn new(files: &'a [String], texts: &'a HashMap<String, Vec<u8>>) -> Self {
        let mut dirs = HashSet::new();
        for f in files {
            let mut d = f.as_str();
            while let Some(i) = d.rfind('/') {
                d = &d[..i];
                if !dirs.insert(d) {
                    break;
                }
            }
        }
        Tree { files: files.iter().map(String::as_str).collect(), dirs, texts }
    }

    /// A file or a folder.
    fn exists(&self, path: &str) -> bool {
        self.files.contains(path) || self.dirs.contains(path)
    }

    /// A file's text: what is not UTF-8 replaced, every line ending `\n`.
    fn read(&self, path: &str) -> Option<String> {
        if !self.files.contains(path) {
            return None;
        }
        let text = String::from_utf8_lossy(self.texts.get(path)?);
        Some(if text.contains('\r') { text.replace("\r\n", "\n").replace('\r', "\n") } else { text.into_owned() })
    }
}

fn dir_of(path: &str) -> &str {
    path.rfind('/').map_or("", |i| &path[..i])
}

fn join(dir: &str, path: &str) -> String {
    if dir.is_empty() { path.to_string() } else { format!("{dir}/{path}") }
}

/// The files whose text [`lines`] reads, of those listed: the root README, the manifests of
/// the map's packages and of the root, and beside each setup.cfg, setup.py and
/// pnpm-workspace.yaml.
pub fn wanted(files: &[String], map: &RepoMap) -> Vec<String> {
    let none = HashMap::new();
    let tree = Tree::new(files, &none);
    let mut out = BTreeSet::new();
    out.extend(READMES.iter().find(|r| tree.files.contains(**r)).map(|r| r.to_string()));
    for m in manifests(&tree, map) {
        let dir = dir_of(&m).to_string();
        for beside in ["setup.cfg", "setup.py", "pnpm-workspace.yaml"] {
            out.insert(join(&dir, beside));
        }
        out.insert(m);
    }
    out.into_iter().filter(|p| tree.files.contains(p.as_str())).collect()
}

/// The manifests of the map's packages (Cargo, npm, Python, Go), and those at the root.
fn manifests(tree: &Tree, map: &RepoMap) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = map
        .blocks
        .iter()
        .filter(|b| matches!(b.kind, Kind::Rust | Kind::Node | Kind::Python | Kind::Go))
        .flat_map(|b| b.manifests.iter().cloned())
        .collect();
    out.extend(ROOT_MANIFESTS.iter().filter(|m| tree.exists(m)).map(|m| m.to_string()));
    out
}

/// The packages the manifests declare (`texts`: the bytes of the files [`wanted`] picks out),
/// one per ecosystem and folder, in the order of their manifests' paths.
pub fn packages(files: &[String], texts: &HashMap<String, Vec<u8>>, map: &RepoMap) -> Vec<Package> {
    read_packages(&Tree::new(files, texts), map)
}

fn read_packages(tree: &Tree, map: &RepoMap) -> Vec<Package> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for m in manifests(tree, map) {
        let dir = dir_of(&m);
        let package = match file_name(&m) {
            "Cargo.toml" => cargo(tree, &m, dir),
            "package.json" => npm(tree, &m, dir),
            "pyproject.toml" | "setup.py" | "setup.cfg" => python(tree, &m, dir),
            "go.mod" => go(tree, &m, dir),
            _ => None,
        };
        let Some(p) = package.filter(|p| !p.name.is_empty()) else { continue };
        if seen.insert((p.ecosystem, p.dir.clone())) {
            out.push(p);
        }
    }
    mark_parts(tree, &mut out);
    out
}

/// Marks the procedural-macro crates that another crate depends on, one in another folder and
/// not a test's, an example's…: they are its parts.
fn mark_parts(tree: &Tree, packages: &mut [Package]) {
    let links: Vec<Option<CrateLinks>> =
        packages.iter().map(|p| (p.ecosystem == Ecosystem::Cargo).then(|| crate_links(tree, &p.dir))).collect();
    let parts: Vec<bool> = packages
        .iter()
        .zip(&links)
        .map(|(p, own)| {
            own.as_ref().is_some_and(|l| l.proc_macro)
                && packages
                    .iter()
                    .zip(&links)
                    .any(|(q, l)| q.dir != p.dir && !q.scaffold() && l.as_ref().is_some_and(|l| l.depends_on.contains(&p.name)))
        })
        .collect();
    for (p, part) in packages.iter_mut().zip(parts) {
        p.part = part;
    }
}

/// What a crate's Cargo.toml says of its links to the other crates (a file that does not parse
/// says nothing).
struct CrateLinks {
    /// `[lib] proc-macro = true`.
    proc_macro: bool,
    /// The packages it depends on, in `[dependencies]` or a target's: by their name, or the one
    /// a renamed dependency's `package` gives.
    depends_on: HashSet<String>,
}

fn crate_links(tree: &Tree, dir: &str) -> CrateLinks {
    let t: Table = tree.read(&join(dir, "Cargo.toml")).and_then(|s| toml::from_str(&s).ok()).unwrap_or_default();
    let lib = t.get("lib").and_then(Value::as_table);
    let targets =
        t.get("target").and_then(Value::as_table).into_iter().flat_map(|all| all.values()).filter_map(|target| target.get("dependencies"));
    CrateLinks {
        proc_macro: lib.is_some_and(|l| truthy(l.get("proc-macro")) || truthy(l.get("proc_macro"))),
        depends_on: t
            .get("dependencies")
            .into_iter()
            .chain(targets)
            .filter_map(Value::as_table)
            .flatten()
            .flat_map(|(name, d)| [Some(name.clone()), d.get("package").and_then(Value::as_str).map(str::to_string)])
            .flatten()
            .collect(),
    }
}

/// The commands the registries are to confirm, in the order of the manifests' paths
/// (`texts`: the bytes of the files [`wanted`] picks out).
pub fn lines(files: &[String], texts: &HashMap<String, Vec<u8>>, map: &RepoMap) -> Vec<Line> {
    let tree = Tree::new(files, texts);
    let readme = readme(&tree);
    let packages: Vec<Package> = read_packages(&tree, map).into_iter().filter(|p| !(p.scaffold() || p.gathers || p.app)).collect();
    // a package with something to install: a command, a library, or any of PyPI's
    let installs = |p: &Package| p.command || p.library || p.ecosystem == Ecosystem::Pypi;
    // a repository with such a package at its root: the others are its parts
    let has_root = packages.iter().any(|p| installs(p) && p.root());
    let mut out = Vec::new();
    for p in &packages {
        // the checks that need no README first: its patterns are compiled per package
        if p.ecosystem == Ecosystem::Go || p.part || p.unpublished || (has_root && !p.root()) {
            continue;
        }
        // the README's code importing the package names it too (a crate's, when it has a library)
        let imported = (p.ecosystem != Ecosystem::Cargo || p.library) && readme_imports(p.ecosystem, &p.name, &readme);
        let mut said = readme_uses(p.ecosystem, &p.name, &readme);
        if imported {
            said.insert(Usage::Library);
        }
        // an npm package declaring neither an entry point nor a command: its build writes them
        let built = p.ecosystem == Ecosystem::Npm && !p.command && !p.library && said.contains(&Usage::Library);
        if !(installs(p) || built) || !(imported || readme_names(p.ecosystem, &p.name, &readme).any()) {
            continue;
        }
        let usages: &[Usage] = if said.contains(&Usage::Command) && said.contains(&Usage::Library) && p.command {
            // both, the library's only where there is one
            if p.ecosystem == Ecosystem::Pypi || p.library || imported { &[Usage::Library, Usage::Command] } else { &[Usage::Command] }
        } else if said.contains(&Usage::Command) && p.command {
            &[Usage::Command]
        } else if said.contains(&Usage::Library) || !p.command {
            &[Usage::Library]
        } else {
            &[Usage::Command]
        };
        for &usage in usages {
            out.push(Line { ecosystem: p.ecosystem, name: p.name.clone(), usage, command: command(p.ecosystem, usage, &p.name, None) });
        }
    }
    out
}

/// What installs the package `name` of `ecosystem` for `usage`: from `registry` when it is not
/// the public one (Cargo: its name in `.cargo/config.toml`; npm: its address; PyPI: its index).
pub fn command(ecosystem: Ecosystem, usage: Usage, name: &str, registry: Option<&str>) -> String {
    let verb = match (ecosystem, usage) {
        (Ecosystem::Cargo, Usage::Command) => "cargo install",
        (Ecosystem::Cargo, Usage::Library) => "cargo add",
        (Ecosystem::Npm, Usage::Command) => "npm install -g",
        (Ecosystem::Npm, Usage::Library) => "npm install",
        (Ecosystem::Pypi, Usage::Command) => "uv tool install",
        (Ecosystem::Pypi, Usage::Library) => "uv add",
        (Ecosystem::Go, Usage::Command) => "go install",
        (Ecosystem::Go, Usage::Library) => "go get",
    };
    match registry {
        Some(r) if ecosystem == Ecosystem::Pypi => format!("{verb} --default-index {r} {name}"),
        Some(r) => format!("{verb} --registry {r} {name}"),
        None => format!("{verb} {name}"),
    }
}

/// The root README's text; empty without one.
fn readme(tree: &Tree) -> String {
    READMES.iter().find_map(|r| tree.read(r)).unwrap_or_default()
}

fn cargo(tree: &Tree, manifest: &str, dir: &str) -> Option<Package> {
    let t: Table = toml::from_str(&tree.read(manifest)?).ok()?;
    let p = t.get("package")?.as_table()?;
    let name = p.get("name")?.as_str()?.to_string();
    let bins = t.get("bin").and_then(Value::as_array).is_some_and(|b| b.iter().any(Value::is_table));
    let unpublished = match p.get("publish") {
        Some(Value::Boolean(b)) => !b,
        Some(Value::Array(a)) => a.is_empty(),
        _ => false,
    };
    Some(Package {
        ecosystem: Ecosystem::Cargo,
        name,
        dir: dir.to_string(),
        command: bins || tree.exists(&join(dir, "src/main.rs")) || tree.dirs.contains(join(dir, "src/bin").as_str()),
        library: t.contains_key("lib") || tree.exists(&join(dir, "src/lib.rs")),
        app: false,
        unpublished,
        gathers: false,
        part: false,
    })
}

fn npm(tree: &Tree, manifest: &str, dir: &str) -> Option<Package> {
    let Json::Object(p) = serde_json::from_str::<Json>(&tree.read(manifest)?).ok()? else { return None };
    let name = p.get("name")?.as_str()?.to_string();
    let deps: HashSet<&str> = match p.get("dependencies") {
        Some(Json::Object(d)) => d.keys().map(String::as_str).collect(),
        Some(Json::Array(a)) => a.iter().filter_map(Json::as_str).collect(),
        _ => HashSet::new(),
    };
    let entry = ["main", "module", "exports", "types", "typings"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()));
    let bins = match p.get("bin") {
        Some(Json::Object(b)) => !b.is_empty(),
        Some(Json::String(_)) => true,
        _ => false,
    };
    let app = FRONTENDS.iter().any(|f| deps.contains(f)) || (SERVERS.iter().any(|s| deps.contains(s)) && !bins && !entry);
    let gathers = p.contains_key("workspaces")
        || tree.read(&join(dir, "pnpm-workspace.yaml")).is_some_and(|t| PNPM_PACKAGES.is_match(&t))
        || tree.exists(&join(dir, "lerna.json"));
    Some(Package {
        ecosystem: Ecosystem::Npm,
        name,
        dir: dir.to_string(),
        command: bins,
        library: entry && !app,
        app,
        unpublished: p.get("private") == Some(&Json::Bool(true)),
        gathers,
        part: false,
    })
}

/// pyproject.toml's `[project]` or Poetry's name, else setup.cfg's, else setup.py's.
fn python(tree: &Tree, manifest: &str, dir: &str) -> Option<Package> {
    let mut name = None;
    let mut command = false;
    if file_name(manifest) == "pyproject.toml" {
        let t: Table = toml::from_str(&tree.read(manifest).unwrap_or_default()).ok()?;
        let project = t.get("project").and_then(Value::as_table);
        let tool = t.get("tool").and_then(Value::as_table);
        let poetry = tool.and_then(|t| t.get("poetry")).and_then(Value::as_table);
        name = non_empty(project.and_then(|p| p.get("name"))).or_else(|| non_empty(poetry.and_then(|p| p.get("name"))));
        command = truthy(project.and_then(|p| p.get("scripts"))) || truthy(poetry.and_then(|p| p.get("scripts")));
        let bindings = tool.and_then(|t| t.get("maturin")).and_then(Value::as_table).and_then(|m| m.get("bindings"));
        if bindings.and_then(Value::as_str) == Some("bin") {
            command = true;
        }
    }
    if name.is_none() && tree.exists(&join(dir, "setup.cfg")) {
        // a setup.cfg configparser refuses says nothing
        if let Some(cfg) = Ini::parse(&tree.read(&join(dir, "setup.cfg")).unwrap_or_default()) {
            name = cfg.get("metadata", "name").filter(|n| !n.is_empty());
            command = command || cfg.has("options.entry_points", "console_scripts");
        }
    }
    if name.is_none() && tree.exists(&join(dir, "setup.py")) {
        let setup = tree.read(&join(dir, "setup.py")).unwrap_or_default();
        name = setup_name(&setup);
        command = command || setup.contains("console_scripts");
    }
    Some(Package {
        ecosystem: Ecosystem::Pypi,
        name: name?,
        dir: dir.to_string(),
        command,
        library: !command,
        app: false,
        unpublished: false,
        gathers: false,
        part: false,
    })
}

/// A Go module: its path is its name; what it holds is not read.
fn go(tree: &Tree, manifest: &str, dir: &str) -> Option<Package> {
    let name = GO_MODULE.captures(&tree.read(manifest).unwrap_or_default())?[1].to_string();
    Some(Package {
        ecosystem: Ecosystem::Go,
        name,
        dir: dir.to_string(),
        command: false,
        library: true,
        app: false,
        unpublished: false,
        gathers: false,
        part: false,
    })
}

/// A string that says something.
fn non_empty(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// A value that says something: not empty, not zero, not false.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Integer(i)) => *i != 0,
        Some(Value::Float(f)) => *f != 0.0,
        Some(Value::Boolean(b)) => *b,
        Some(Value::Datetime(_)) => true,
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Table(t)) => !t.is_empty(),
    }
}

/// setup.cfg as Python's configparser reads it, without interpolation: `[section]`s, keys in
/// lower case, `key = value` or `key: value`, a more indented line continuing a value, `#` and
/// `;` comment lines, `[DEFAULT]`'s keys in every section.
struct Ini {
    sections: HashMap<String, HashMap<String, Vec<String>>>,
    defaults: HashMap<String, Vec<String>>,
}

impl Ini {
    const DEFAULT: &str = "DEFAULT";

    /// `None` for a file configparser refuses: a key before any section, a section or a key
    /// twice, a line that is none of these.
    fn parse(text: &str) -> Option<Ini> {
        let mut ini = Ini { sections: HashMap::new(), defaults: HashMap::new() };
        let mut section: Option<String> = None;
        let mut key: Option<String> = None;
        let mut indent_level = 0;
        let mut keys = HashSet::new();
        for line in text.lines() {
            let clean = line.trim();
            let comment = clean.starts_with('#') || clean.starts_with(';');
            if clean.is_empty() || comment {
                // a blank line is part of the value it is in; a comment, of nothing
                if !comment && let (Some(s), Some(k)) = (&section, &key) {
                    ini.value(s, k).push(String::new());
                }
                continue;
            }
            let indent = line.chars().take_while(|c| c.is_whitespace()).count();
            if let (Some(s), Some(k)) = (&section, &key)
                && indent > indent_level
            {
                ini.value(s, k).push(clean.to_string());
                continue;
            }
            indent_level = indent;
            let header = clean.strip_prefix('[').and_then(|rest| rest.rfind(']').filter(|i| *i > 0).map(|i| &rest[..i]));
            if let Some(name) = header {
                if name != Self::DEFAULT {
                    if ini.sections.contains_key(name) {
                        return None;
                    }
                    ini.sections.insert(name.to_string(), HashMap::new());
                }
                section = Some(name.to_string());
                key = None;
                continue;
            }
            let s = section.as_ref()?;
            let at = clean.find(['=', ':'])?;
            let k = clean[..at].trim_end().to_lowercase();
            if k.is_empty() || !keys.insert((s.clone(), k.clone())) {
                return None;
            }
            ini.table(s).insert(k.clone(), vec![clean[at + 1..].trim().to_string()]);
            key = Some(k);
        }
        Some(ini)
    }

    fn table(&mut self, section: &str) -> &mut HashMap<String, Vec<String>> {
        if section == Self::DEFAULT { &mut self.defaults } else { self.sections.entry(section.to_string()).or_default() }
    }

    fn value(&mut self, section: &str, key: &str) -> &mut Vec<String> {
        self.table(section).entry(key.to_string()).or_default()
    }

    fn get(&self, section: &str, key: &str) -> Option<String> {
        let s = self.sections.get(section)?;
        s.get(key).or_else(|| self.defaults.get(key)).map(|v| v.join("\n").trim_end().to_string())
    }

    fn has(&self, section: &str, key: &str) -> bool {
        self.sections.get(section).is_some_and(|s| s.contains_key(key) || self.defaults.contains_key(key))
    }
}

/// A name as a pattern: PyPI's without case or separators that count.
fn name_pattern(ecosystem: Ecosystem, name: &str) -> String {
    if ecosystem != Ecosystem::Pypi {
        return regex::escape(name);
    }
    name.chars().map(|c| if matches!(c, '-' | '_' | '.') { "[-_.]".to_string() } else { regex::escape(&c.to_string()) }).collect()
}

fn found(pattern: &str, text: &str) -> bool {
    Regex::new(pattern).is_ok_and(|r| r.is_match(text))
}

/// What the root README says of this exact name on its registry.
pub fn readme_names(ecosystem: Ecosystem, name: &str, readme: &str) -> Named {
    let n = name_pattern(ecosystem, name);
    // a pattern's end, where the name stops: what follows is not part of a name
    let (command, link) = match ecosystem {
        Ecosystem::Cargo => (
            found(
                &format!(
                    r#"(?im)cargo\s+(install|add|binstall)(\s+--?[\w-]+)*\s+{n}\b|^\s*{n}\s*=\s*("[\d^~=<>*]|\{{[^}}\n]*\bversion\s*=)"#
                ),
                readme,
            ) && !found(&format!(r"(?im)^\s*{n}\s*=\s*\{{[^}}\n]*\b(path|git)\s*="), readme),
            format!(r"(?i)crates\.io/crates/{n}\b|docs\.rs/{n}\b|shields\.io/crates/\w+/{n}\b"),
        ),
        Ecosystem::Npm => (
            found(
                &format!(
                    r"(?im)(npm\s+(i|install|add)|yarn\s+(global\s+)?add|pnpm\s+(add|i|install)|bun\s+(add|i|install)|npx|bunx|pnpx)(\s+-[\w-]+)*\s+{n}(@[\w.^~-]+)?(?:[^\w/-]|$)"
                ),
                readme,
            ),
            format!(r"(?i)npmjs\.(com|org)/package/{n}(?:[^\w/-]|$)|shields\.io/npm/\w+/{n}(?:[^\w/-]|$)|badge\.fury\.io/js/{n}\b"),
        ),
        Ecosystem::Pypi => (
            found(
                &format!(
                    r#"(?im)(pip3?\s+install|pipx\s+(install|run)|uv\s+(add|pip\s+install|tool\s+install)|uvx|poetry\s+add|python3?\s+-m\s+pip\s+install|conda\s+install)(\s+-[\w-]+)*\s+["']?{n}(\[[\w,-]+\])?(?:[^\w-]|$)"#
                ),
                readme,
            ),
            format!(r"(?i)pypi\.(org|python\.org)/(project|pypi)/{n}\b|shields\.io/pypi/\w+/{n}\b|badge\.fury\.io/py/{n}\b"),
        ),
        Ecosystem::Go => return Named::default(),
    };
    Named { command, link: found(&link, readme) }
}

/// What the root README tells people to run for this exact name: the command, the library, or
/// both.
pub fn readme_uses(ecosystem: Ecosystem, name: &str, readme: &str) -> BTreeSet<Usage> {
    // npm's own command installs the command with -g, else the library
    enum Says {
        Is(Usage),
        ByFlags,
    }
    let n = name_pattern(ecosystem, name);
    let tail = format!(r#"(?P<flags>(\s+-[\w-]+)*)\s+["']?{n}(\[[\w,-]+\])?(@[\w.^~-]+|==[\w.*]+)?["']?(?:[^\w/-]|$)"#);
    let verbs: &[(&str, Says)] = match ecosystem {
        Ecosystem::Cargo => &[(r"cargo\s+(?:install|binstall)", Says::Is(Usage::Command)), (r"cargo\s+add", Says::Is(Usage::Library))],
        Ecosystem::Npm => &[
            (r"(?:npx|bunx|pnpx)", Says::Is(Usage::Command)),
            (r"yarn\s+global\s+add", Says::Is(Usage::Command)),
            (r"(?:npm\s+(?:i|install|add)|pnpm\s+(?:add|i|install)|yarn\s+add|bun\s+(?:add|i|install))", Says::ByFlags),
        ],
        Ecosystem::Pypi => &[
            (r"(?:pipx\s+(?:install|run)|uv\s+tool\s+install|uvx)", Says::Is(Usage::Command)),
            (
                r"(?:pip3?\s+install|python3?\s+-m\s+pip\s+install|uv\s+(?:add|pip\s+install)|poetry\s+add|conda\s+install)",
                Says::Is(Usage::Library),
            ),
        ],
        Ecosystem::Go => &[],
    };
    let mut out = BTreeSet::new();
    for (verb, says) in verbs {
        let Ok(r) = Regex::new(&format!("(?i){verb}{tail}")) else { continue };
        match says {
            Says::Is(usage) => {
                if r.is_match(readme) {
                    out.insert(*usage);
                }
            }
            Says::ByFlags => {
                for c in r.captures_iter(readme) {
                    out.insert(if GLOBAL.is_match(&c["flags"]) { Usage::Command } else { Usage::Library });
                }
            }
        }
    }
    if ecosystem == Ecosystem::Cargo
        && found(&format!(r#"(?m)^\s*{n}\s*=\s*("[\d^~=<>*]|\{{[^}}\n]*\bversion\s*=)"#), readme)
        && !found(&format!(r"(?m)^\s*{n}\s*=\s*\{{[^}}\n]*\b(path|git)\s*="), readme)
    {
        out.insert(Usage::Library);
    }
    out
}

/// Whether the root README's code imports this exact package: `import … from`, `import(…)` or
/// `require(…)` for npm; `import` or `from … import` for PyPI (`-` and `.` read as `_`); `use
/// name::`, `use name;`, `use name as` or `extern crate name` for Cargo (`-` read as `_`).
pub fn readme_imports(ecosystem: Ecosystem, name: &str, readme: &str) -> bool {
    let pattern = match ecosystem {
        _ if name.is_empty() => return false,
        Ecosystem::Npm => {
            let n = regex::escape(name);
            format!(r#"(?m)(?:\brequire\s*\(\s*|\bimport\s*\(\s*|\bfrom\s+|^\s*import\s+)['"`]{n}(?:/[^'"`\s]*)?['"`]"#)
        }
        Ecosystem::Pypi => {
            let n = regex::escape(&name.replace(['-', '.'], "_"));
            format!(
                r"(?mi)^\s*(?:>>>\s*|\.\.\.\s*)?(?:import\s+{n}(?:\.\w+)*(?:\s+as\s+\w+)?\s*(?:,|;|#|$)|from\s+{n}(?:\.[\w.]+)?\s+import\s)"
            )
        }
        Ecosystem::Cargo => {
            let n = regex::escape(&name.replace('-', "_"));
            format!(r"(?m)^\s*(?:pub\s+)?use\s+(?:::)?{n}(?:::|\s*;|\s+as\s)|\bextern\s+crate\s+{n}\b")
        }
        Ecosystem::Go => return false,
    };
    found(&pattern, readme)
}

/// What a registry answers about a name it has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    /// The version an install gets.
    pub version: Option<String>,
    /// The addresses the package declares: its repository, homepage, documentation…
    pub urls: Vec<String>,
    /// Why it cannot be installed as is, if so.
    pub unusable: Option<Unusable>,
}

/// Why a package a registry has cannot be installed as is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unusable {
    /// Every version (crates.io) or every file (PyPI) was withdrawn: yanked.
    Yanked,
    /// PyPI: no file was ever published.
    NoFiles,
    /// npm: the latest version is deprecated, with this message.
    Deprecated(String),
}

/// A JSON value that says something: not null, empty, zero or false.
fn says(v: Option<&Json>) -> bool {
    match v {
        None | Some(Json::Null) => false,
        Some(Json::Bool(b)) => *b,
        Some(Json::Number(n)) => n.as_f64() != Some(0.0),
        Some(Json::String(s)) => !s.is_empty(),
        Some(Json::Array(a)) => !a.is_empty(),
        Some(Json::Object(o)) => !o.is_empty(),
    }
}

fn text_of(v: Option<&Json>) -> Option<String> {
    v.and_then(Json::as_str).filter(|s| !s.is_empty()).map(str::to_string)
}

/// crates.io's answer about a crate (`/api/v1/crates/<name>?include=versions`). Without its
/// versions (an answer that leaves them out) nothing says they were yanked.
pub fn crates_answer(body: &Json) -> Answer {
    let field = |k: &str| text_of(body.get("crate").and_then(|c| c.get(k)));
    let yanked = body.get("versions").and_then(Json::as_array).is_some_and(|v| v.iter().all(|v| says(v.get("yanked"))));
    Answer {
        version: field("max_stable_version").or_else(|| field("max_version")),
        urls: ["repository", "homepage", "documentation"].into_iter().filter_map(field).collect(),
        unusable: yanked.then_some(Unusable::Yanked),
    }
}

/// The name setup.py gives `setup()`: its own `name=`, not one of what it is given (an
/// `Extension(name=…)` before or inside it).
fn setup_name(setup: &str) -> Option<String> {
    let call = setup.rfind("setup(")? + "setup(".len();
    let args = &setup[call..];
    SETUP_NAME.captures_iter(args).find_map(|c| {
        let at = c.get(0)?.start();
        let before = &args[..at];
        let depth = before.matches(['(', '[', '{']).count() as isize - before.matches([')', ']', '}']).count() as isize;
        (depth == 0).then(|| c[1].to_string())
    })
}

/// The npm registry's answer about a package: the document of its latest version
/// (`/<name>/latest`), whose repository and homepage the package's own document repeats.
pub fn npm_answer(latest: &Json) -> Answer {
    let field = |k: &str| latest.get(k).filter(|x| says(Some(x)));
    let repository = field("repository").and_then(|r| if r.is_object() { r.get("url") } else { Some(r) });
    Answer {
        version: text_of(latest.get("version")),
        urls: [text_of(repository), text_of(field("homepage"))].into_iter().flatten().collect(),
        unusable: field("deprecated").map(|d| Unusable::Deprecated(d.as_str().map_or_else(|| d.to_string(), str::to_string))),
    }
}

/// PyPI's answer about a project (`/pypi/<name>/json`).
pub fn pypi_answer(body: &Json) -> Answer {
    let info = body.get("info");
    let field = |k: &str| text_of(info.and_then(|i| i.get(k)));
    let files: Vec<&Json> =
        body.get("releases").and_then(Json::as_object).into_iter().flat_map(|r| r.values()).filter_map(Json::as_array).flatten().collect();
    let unusable = if files.is_empty() {
        Some(Unusable::NoFiles)
    } else if files.iter().all(|f| says(f.get("yanked"))) {
        Some(Unusable::Yanked)
    } else {
        None
    };
    let project_urls = info.and_then(|i| i.get("project_urls")).and_then(Json::as_object);
    Answer {
        version: field("version"),
        // not `project_url`: PyPI's own page of the package, never where it comes from
        urls: field("home_page")
            .into_iter()
            .chain(project_urls.into_iter().flat_map(|m| m.values()).filter_map(|u| text_of(Some(u))))
            .collect(),
        unusable,
    }
}

/// Where a repository lives, as addresses are compared: its host and its path in lower case.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Address {
    pub host: String,
    pub path: String,
}

/// The repository an address leads to, written as registries write them: https, git+https,
/// ssh, `git@host:path`, npm's `github:`, `gitlab:` and `bitbucket:`, a bare `owner/repo`
/// (GitHub's). The scheme, the user, `www.` and `.git` do not count, nor what follows the
/// repository: on GitHub the path's first two parts, elsewhere what comes before `/-/` (GitLab's
/// pages and Forgust's), `#` or `?`. `None` for what leads to no repository.
pub fn address(url: &str) -> Option<Address> {
    written(url).map(|a| Address { path: a.path.to_lowercase(), ..a })
}

/// The address `url` leads to as it writes it, to show: [`address`] with the path's capitals
/// kept (`github.com/Kludex/pgtask`).
pub fn shown(url: &str) -> Option<String> {
    written(url).map(|a| format!("{}/{}", a.host, a.path))
}

/// [`address`], the path as written (the host in lower case).
fn written(url: &str) -> Option<Address> {
    fn strip<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
        s.get(..prefix.len()).filter(|p| p.eq_ignore_ascii_case(prefix)).map(|_| &s[prefix.len()..])
    }
    let mut u = url.trim().to_string();
    if let Some(rest) = strip(&u, "git+") {
        u = rest.to_string();
    }
    for (short, host) in [("github:", "github.com"), ("gitlab:", "gitlab.com"), ("bitbucket:", "bitbucket.org")] {
        if let Some(rest) = strip(&u, short) {
            u = format!("https://{host}/{rest}");
            break;
        }
    }
    if OWNER_REPO.is_match(&u) {
        u = format!("https://github.com/{u}");
    }
    if let Some(c) = GITHUB.captures(&u) {
        return Some(Address { host: "github.com".to_string(), path: format!("{}/{}", &c[1], &c[2]) });
    }
    let (host, path) = match u.split_once("://") {
        Some((_, rest)) => {
            let (authority, path) = rest.split_once('/')?;
            let host = authority.rsplit('@').next().unwrap_or(authority);
            (host.split(':').next().unwrap_or(host), path)
        }
        // user@host:path, or host/path
        None => u.split_once('@').map_or(u.as_str(), |(_, rest)| rest).split_once([':', '/'])?,
    };
    let host = host.to_lowercase();
    let host = host.strip_prefix("www.").unwrap_or(&host);
    let path = path.split(['#', '?']).next().unwrap_or_default();
    let path = path.split("/-/").next().unwrap_or_default().trim_matches('/');
    let path = path
        .len()
        .checked_sub(4)
        .and_then(|i| path.get(i..).filter(|e| e.eq_ignore_ascii_case(".git")).map(|_| &path[..i]))
        .unwrap_or(path);
    // GitHub's that the first pattern refused lead nowhere
    if host.is_empty() || host == "github.com" || path.is_empty() {
        return None;
    }
    Some(Address { host: host.to_string(), path: path.to_string() })
}

/// Why a registry does not confirm a command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// The registry has no package of that name.
    Missing,
    /// It has, but it cannot be installed as is.
    Unusable(Unusable),
    /// It has, but it leads to other repositories, or to none: the ones it declares.
    Elsewhere(Vec<Address>),
}

/// Whether a registry's answer (`None`: it has no such name) confirms a command of the
/// repository at `here`, its own address first, then the ones it came from: the place in
/// `here` of the first the package declares.
pub fn confirm(answer: Option<&Answer>, here: &[Address]) -> Result<usize, Refusal> {
    let Some(a) = answer else { return Err(Refusal::Missing) };
    if let Some(u) = &a.unusable {
        return Err(Refusal::Unusable(u.clone()));
    }
    let declared: BTreeSet<Address> = a.urls.iter().filter_map(|u| address(u)).collect();
    here.iter().position(|h| declared.contains(h)).ok_or_else(|| Refusal::Elsewhere(declared.into_iter().collect()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// An ecosystem, a name, a README; whether it names the package by a command and by a link,
    /// and the uses its commands give.
    type ReadmeCase<'a> = (Ecosystem, &'a str, &'a str, (bool, bool), &'a [Usage]);
    /// A repository's files, and the commands its card gives.
    type CardCase<'a> = (&'a str, &'a [(&'a str, &'a str)], &'a [&'a str]);
    /// A setup.cfg; its name and whether it has console scripts, `None` for one refused.
    type CfgCase<'a> = (&'a str, Option<(Option<&'a str>, bool)>);

    /// The packages and the commands of a repository written here, mapped as the server maps one.
    fn card(files: &[(&str, &str)]) -> (Vec<Package>, Vec<Line>, Vec<String>) {
        let paths: Vec<String> = files.iter().map(|f| f.0.to_string()).collect();
        let texts = files.iter().filter(|f| crate::reads(f.0)).map(|f| (f.0.to_string(), f.1.to_string())).collect();
        let snapshot = crate::Snapshot { name: "repo".into(), commit: None, files: paths.clone(), texts, history: None };
        let map = crate::map_snapshot(&snapshot).unwrap();
        let wanted = wanted(&paths, &map);
        let bytes = files.iter().filter(|f| wanted.iter().any(|w| w == f.0)).map(|f| (f.0.to_string(), f.1.as_bytes().to_vec())).collect();
        (packages(&paths, &bytes, &map), lines(&paths, &bytes, &map), wanted)
    }

    fn commands(lines: &[Line]) -> Vec<&str> {
        lines.iter().map(|l| l.command.as_str()).collect()
    }

    #[test]
    fn a_root_package_hides_the_others() {
        let (packages, lines, _) = card(&[
            ("Cargo.toml", "[package]\nname = \"tool\"\n[workspace]\nmembers = [\"crates/*\"]\n"),
            ("src/main.rs", ""),
            ("crates/core/Cargo.toml", "[package]\nname = \"tool-core\"\n"),
            ("crates/core/src/lib.rs", ""),
            ("benches/load/Cargo.toml", "[package]\nname = \"load\"\n"),
            ("benches/load/src/main.rs", ""),
            // left out of every map
            ("examples/demo/Cargo.toml", "[package]\nname = \"demo\"\n"),
            ("examples/demo/src/main.rs", ""),
            ("README.md", "Install: `cargo install tool`\n\nAs a library: tool-core = \"1\"\n"),
        ]);
        assert_eq!(
            packages.iter().map(|p| (p.name.as_str(), p.command, p.library, p.scaffold())).collect::<Vec<_>>(),
            [("tool", true, false, false), ("load", true, false, true), ("tool-core", false, true, false)]
        );
        assert_eq!(commands(&lines), ["cargo install tool"]);
    }

    #[test]
    fn npm_workspaces_apps_and_private_packages() {
        let (_, lines, _) = card(&[
            ("package.json", r#"{"name": "mono", "private": true, "workspaces": ["packages/*"]}"#),
            ("packages/cli/package.json", r#"{"name": "acme-cli", "bin": {"acme": "bin.js"}}"#),
            ("packages/web/package.json", r#"{"name": "acme-web", "main": "index.js", "dependencies": {"react": "18"}}"#),
            ("packages/lib/package.json", r#"{"name": "@acme/lib", "main": "index.js", "private": true}"#),
            ("README.md", "npx acme-cli\nnpm i @acme/lib\nnpm i acme-web\n"),
        ]);
        assert_eq!(commands(&lines), ["npm install -g acme-cli"]);
    }

    /// setup.py's own name, not an extension's before it or among its arguments.
    #[test]
    fn setup_py_names() {
        assert_eq!(setup_name("setup(name='pyname')").as_deref(), Some("pyname"));
        let ext = "ext = Extension(name=\"fastlib._core\", sources=[])\nsetuptools.setup(\n    ext_modules=[Extension(name='fastlib._c')],\n    name=\"fastlib\",\n)";
        assert_eq!(setup_name(ext).as_deref(), Some("fastlib"));
        assert_eq!(setup_name("name = 'not-a-call'"), None);
    }

    #[test]
    fn python_names_and_commands() {
        let poetry = card(&[
            ("pyproject.toml", "[tool.poetry]\nname = \"my_tool\"\n[tool.poetry.scripts]\nmy-tool = \"my_tool:main\"\n"),
            ("README.md", "pipx install my-tool"),
        ]);
        assert_eq!(commands(&poetry.1), ["uv tool install my_tool"]);
        let maturin = card(&[
            ("pyproject.toml", "[project]\nname = \"fast\"\n[tool.maturin]\nbindings = \"bin\"\n"),
            ("README.rst", "pip install fast"),
        ]);
        // the README's own command: the library, though there is a command
        assert_eq!(commands(&maturin.1), ["uv add fast"]);
        let setup = card(&[
            ("pyproject.toml", "[build-system]\nrequires = [\"setuptools\"]\n"),
            ("setup.cfg", "[metadata]\nname = cfgname\n[options.entry_points]\nconsole_scripts =\n  x = y:z\n"),
            ("setup.py", "setup(name='pyname')"),
            ("README", "See https://pypi.org/project/cfgname/"),
        ]);
        assert_eq!(commands(&setup.1), ["uv tool install cfgname"]);
        assert_eq!(setup.2, ["README", "pyproject.toml", "setup.cfg", "setup.py"]);
    }

    #[test]
    fn a_go_module_at_the_root_and_unpublished_packages_give_nothing() {
        let go = card(&[
            ("go.mod", "module github.com/acme/x\n"),
            ("sdk/js/package.json", r#"{"name": "acme-sdk", "main": "i.js"}"#),
            ("README.md", "npm i acme-sdk"),
        ]);
        assert!(go.1.is_empty());
        let unpublished =
            card(&[("Cargo.toml", "[package]\nname = \"tool\"\npublish = false\n"), ("src/lib.rs", ""), ("README.md", "cargo add tool")]);
        assert!(unpublished.1.is_empty());
    }

    /// The prototype's readme_fixed and readme_verbs (evaluate.py) gave these.
    #[test]
    fn what_the_readme_says() {
        use Ecosystem::*;
        let cases: &[ReadmeCase] = &[
            (Npm, "foo", "npm i foo@1.2/x", (true, false), &[Usage::Library]),
            (Npm, "foo", "npm i foo/bar", (false, false), &[]),
            (Npm, "foo", "Run `npx foo`", (true, false), &[Usage::Command]),
            (Npm, "foo", "npm install --global foo", (true, false), &[Usage::Command]),
            (Npm, "foo", "npm install foo", (true, false), &[Usage::Library]),
            (Npm, "foo", "npm i -g foo && npm i foo", (true, false), &[Usage::Command, Usage::Library]),
            (Npm, "@acme/foo", "npm i @acme/foo\n", (true, false), &[Usage::Library]),
            (Npm, "foo", "[![npm](https://img.shields.io/npm/v/foo.svg)](https://www.npmjs.com/package/foo)", (false, true), &[]),
            (Npm, "foo", "https://www.npmjs.com/package/foo-bar", (false, false), &[]),
            (Npm, "foo", "yarn global add foo", (true, false), &[Usage::Command]),
            (Npm, "foo", "pnpm add -D foo", (true, false), &[Usage::Library]),
            (Npm, "foo", "NPM I -G foo", (true, false), &[Usage::Library]),
            (Npm, "foo", "npm i foo", (true, false), &[Usage::Library]),
            (Cargo, "foo", "cargo install foo", (true, false), &[Usage::Command]),
            (Cargo, "foo", "[dependencies]\nfoo = \"1.2\"\n", (true, false), &[Usage::Library]),
            (Cargo, "foo", "foo = { path = \"../foo\", version = \"1\" }", (false, false), &[]),
            (Cargo, "foo", "FOO = \"1\"", (true, false), &[]),
            (Cargo, "foo", "cargo add foo --features x", (true, false), &[Usage::Library]),
            (Cargo, "foo", "https://crates.io/crates/foo_bar", (false, false), &[]),
            (Cargo, "foo", "see https://docs.rs/foo", (false, true), &[]),
            (Cargo, "foo", "cargo install\nfoo", (true, false), &[Usage::Command]),
            (Cargo, "foo", "foo = { git = \"https://x\" }\nfoo = { version = \"1\" }", (false, false), &[]),
            (Pypi, "my-pkg", "pip install My_Pkg", (true, false), &[Usage::Library]),
            (Pypi, "my-pkg", "pipx install my.pkg", (true, false), &[Usage::Command]),
            (Pypi, "my-pkg", "pip install my-pkg-extra", (false, false), &[]),
            (Pypi, "foo", "pip install 'foo[cli]'", (true, false), &[Usage::Library]),
            (Pypi, "foo", "uv tool install foo==1.0", (true, false), &[Usage::Command]),
            (Pypi, "foo", "https://pypi.org/project/foo/", (false, true), &[]),
            (Pypi, "foo", "python -m pip install -U foo", (true, false), &[Usage::Library]),
            (Pypi, "foo", "conda install foo-bar", (false, false), &[]),
        ];
        for (eco, name, text, (command, link), uses) in cases {
            assert_eq!(readme_names(*eco, name, text), Named { command: *command, link: *link }, "{text}");
            assert_eq!(readme_uses(*eco, name, text).into_iter().collect::<Vec<_>>(), *uses, "{text}");
        }
    }

    /// The prototype's rule G (g-dev/crafted/build.py's repositories and a few more) gave these:
    /// an import as the README's word, both commands, an npm package its build completes, the
    /// macros another crate re-exports.
    #[test]
    fn rule_g_on_crafted_repositories() {
        let cases: &[CardCase] = &[
            (
                "prose-use",
                &[
                    ("Cargo.toml", "[package]\nname = \"toolx\"\nversion = \"1.0.0\"\n"),
                    ("src/main.rs", "fn main() {}\n"),
                    ("README.md", "# toolx\n\nuse toolx to convert files\n"),
                ],
                &[],
            ),
            (
                "cargo-import-bin",
                &[
                    ("Cargo.toml", "[package]\nname = \"binonly\"\nversion = \"1.0.0\"\n"),
                    ("src/main.rs", "fn main() {}\n"),
                    ("README.md", "# binonly\n\n```rust\nuse binonly::run;\n```\n"),
                ],
                &[],
            ),
            (
                "cargo-import-lib",
                &[
                    ("Cargo.toml", "[package]\nname = \"my-crate\"\nversion = \"1.0.0\"\n"),
                    ("src/lib.rs", "pub struct Thing;\n"),
                    ("README.md", "# my-crate\n\n```rust\nuse my_crate::Thing;\n```\n"),
                ],
                &["cargo add my-crate"],
            ),
            (
                "npx-only",
                &[
                    ("package.json", r#"{"name": "barcli", "version": "1.0.0"}"#),
                    ("README.md", "# barcli\n\n![npm](https://img.shields.io/npm/v/barcli)\n\n```sh\nnpx barcli init\n```\n"),
                ],
                &[],
            ),
            (
                "private-root",
                &[
                    ("package.json", r#"{"name": "monoroot", "private": true}"#),
                    ("packages/core/package.json", r#"{"name": "corelib", "version": "1.0.0", "main": "index.js"}"#),
                    ("packages/core/index.js", "module.exports = {};\n"),
                    ("README.md", "# mono\n\n```sh\nnpm install corelib\n```\n\n```js\nimport x from 'monoroot'\n```\n"),
                ],
                &["npm install corelib"],
            ),
            (
                "example-dep",
                &[
                    ("Cargo.toml", "[package]\nname = \"mymacro\"\nversion = \"1.0.0\"\n\n[lib]\nproc-macro = true\n"),
                    ("src/lib.rs", "\n"),
                    (
                        "examples/demo/Cargo.toml",
                        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\n[dependencies]\nmymacro = { path = \"../..\" }\n",
                    ),
                    ("examples/demo/src/main.rs", "fn main() {}\n"),
                    ("README.md", "# mymacro\n\n```sh\ncargo add mymacro\n```\n"),
                ],
                &["cargo add mymacro"],
            ),
            (
                "macro-part",
                &[
                    ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
                    (
                        "crates/core/Cargo.toml",
                        "[package]\nname = \"core-x\"\nversion = \"1.0.0\"\n\n[dependencies]\ncore-x-macros = { path = \"../macros\" }\n",
                    ),
                    ("crates/core/src/lib.rs", "\n"),
                    ("crates/macros/Cargo.toml", "[package]\nname = \"core-x-macros\"\nversion = \"1.0.0\"\n\n[lib]\nproc-macro = true\n"),
                    ("crates/macros/src/lib.rs", "\n"),
                    ("README.md", "# core-x\n\n```sh\ncargo add core-x\ncargo add core-x-macros\n```\n"),
                ],
                &["cargo add core-x"],
            ),
            (
                "import-npm",
                &[
                    ("package.json", r#"{"name": "envx", "version": "1.0.0", "main": "index.js"}"#),
                    ("index.js", "\n"),
                    ("README.md", "# envx\n\n```js\nimport { cleanEnv } from 'envx'\n```\n"),
                ],
                &["npm install envx"],
            ),
            (
                "require-npm",
                &[
                    ("package.json", r#"{"name": "fontx", "version": "1.0.0", "main": "index.js"}"#),
                    ("index.js", "\n"),
                    ("README.md", "# fontx\n\n```js\nconst f = require('fontx');\n```\n"),
                ],
                &["npm install fontx"],
            ),
            (
                "import-py",
                &[
                    ("pyproject.toml", "[project]\nname = \"schem-draw\"\nversion = \"1.0\"\n"),
                    ("README.md", "# schem\n\n```python\nimport schem_draw\nimport schem_draw.elements as elm\n```\n"),
                ],
                &["uv add schem-draw"],
            ),
            (
                "ng-lib",
                &[
                    ("package.json", r#"{"name": "ngx-thing-demo", "dependencies": {"@angular/core": "^18.0.0"}}"#),
                    ("lib/package.json", r#"{"name": "ngx-thing", "version": "1.0.0", "dependencies": {"tslib": "^2.0.0"}}"#),
                    ("lib/ng-package.json", "{}"),
                    ("README.md", "# ngx-thing\n\n```sh\nnpm install ngx-thing --save\n```\n"),
                ],
                &["npm install ngx-thing"],
            ),
            (
                "both-py",
                &[
                    ("pyproject.toml", "[project]\nname = \"pangux\"\nversion = \"1.0\"\n\n[project.scripts]\npangux = \"pangux:main\"\n"),
                    ("README.md", "# pangux\n\n```\n$ pip install -U pangux\n$ uvx pangux 'text'\n```\n"),
                ],
                &["uv add pangux", "uv tool install pangux"],
            ),
            (
                "npm-both",
                &[
                    ("package.json", r#"{"name": "clix", "version": "1.0.0", "main": "index.js", "bin": {"clix": "bin.js"}}"#),
                    ("index.js", "\n"),
                    ("bin.js", "\n"),
                    ("README.md", "# clix\n\n```sh\nnpm install clix\nnpx clix\n```\n"),
                ],
                &["npm install clix", "npm install -g clix"],
            ),
            (
                "npm-both-nolib",
                &[
                    ("package.json", r#"{"name": "clio", "version": "1.0.0", "bin": {"clio": "bin.js"}}"#),
                    ("bin.js", "\n"),
                    ("README.md", "# clio\n\n```sh\nnpm install clio\nnpx clio\n```\n"),
                ],
                &["npm install -g clio"],
            ),
            (
                "bench-dep",
                &[
                    ("Cargo.toml", "[package]\nname = \"benchmacro\"\nversion = \"1.0.0\"\n\n[lib]\nproc-macro = true\n"),
                    ("src/lib.rs", "\n"),
                    (
                        "benches/load/Cargo.toml",
                        "[package]\nname = \"load\"\nversion = \"0.1.0\"\n\n[dependencies]\nbenchmacro = { path = \"../..\" }\n",
                    ),
                    ("benches/load/src/main.rs", "fn main() {}\n"),
                    ("README.md", "# benchmacro\n\n```sh\ncargo add benchmacro\n```\n"),
                ],
                &["cargo add benchmacro"],
            ),
            (
                "target-dep",
                &[
                    ("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n"),
                    (
                        "crates/core/Cargo.toml",
                        "[package]\nname = \"core-y\"\nversion = \"1.0.0\"\n\n[target.'cfg(unix)'.dependencies]\nm = { package = \"core-y-macros\", path = \"../macros\" }\n",
                    ),
                    ("crates/core/src/lib.rs", "\n"),
                    ("crates/macros/Cargo.toml", "[package]\nname = \"core-y-macros\"\nversion = \"1.0.0\"\n\n[lib]\nproc_macro = true\n"),
                    ("crates/macros/src/lib.rs", "\n"),
                    ("README.md", "# core-y\n\n```sh\ncargo add core-y\ncargo add core-y-macros\n```\n"),
                ],
                &["cargo add core-y"],
            ),
            (
                "both-cargo",
                &[
                    ("Cargo.toml", "[package]\nname = \"tooly\"\nversion = \"1.0.0\"\n"),
                    ("src/main.rs", "fn main() {}\n"),
                    ("src/lib.rs", "\n"),
                    ("README.md", "# tooly\n\n```sh\ncargo install tooly\ncargo add tooly\n```\n"),
                ],
                &["cargo add tooly", "cargo install tooly"],
            ),
            (
                "both-cargo-nolib",
                &[
                    ("Cargo.toml", "[package]\nname = \"toolz\"\nversion = \"1.0.0\"\n"),
                    ("src/main.rs", "fn main() {}\n"),
                    ("README.md", "# toolz\n\n```sh\ncargo install toolz\ncargo add toolz\n```\n"),
                ],
                &["cargo install toolz"],
            ),
            (
                "npm-import-bin",
                &[
                    ("package.json", r#"{"name": "cliy", "version": "1.0.0", "bin": {"cliy": "bin.js"}}"#),
                    ("bin.js", "\n"),
                    ("README.md", "# cliy\n\n```sh\nnpx cliy\n```\n\n```js\nimport cliy from 'cliy'\n```\n"),
                ],
                &["npm install cliy", "npm install -g cliy"],
            ),
        ];
        for (case, files, expected) in cases {
            assert_eq!(commands(&card(files).1), *expected, "{case}");
        }
        let (packages, _, _) = card(cases.iter().find(|c| c.0 == "macro-part").unwrap().1);
        assert_eq!(packages.iter().map(|p| (p.name.as_str(), p.part)).collect::<Vec<_>>(), [("core-x", false), ("core-x-macros", true)]);
    }

    /// The prototype's imports (rule_g.py) gave these.
    #[test]
    fn what_the_readme_imports() {
        use Ecosystem::*;
        let cases = [
            (Npm, "envx", "import { cleanEnv } from 'envx'", true),
            (Npm, "fontx", "const f = require('fontx');", true),
            (Npm, "foo", "const m = await import(\"foo/sub\")", true),
            (Npm, "foo", "import 'foo'\n", true),
            (Npm, "foo", "import x from 'foo-bar'", false),
            (Npm, "foo", "import x from 'Foo'", false),
            (Npm, "@acme/foo", "import { a } from \"@acme/foo/dist\"", true),
            (Npm, "foo", "export * from 'foo'", true),
            (Npm, "foo", "Then import foo from your code", false),
            (Npm, "foo", "require ( `foo` )", true),
            (Pypi, "schem-draw", "import schem_draw\nimport schem_draw.elements as elm", true),
            (Pypi, "my-pkg", ">>> from my_pkg.sub import x", true),
            (Pypi, "my-pkg", "import my_pkg_extra", false),
            (Pypi, "my-pkg", "# import my_pkg", false),
            (Pypi, "my.pkg", "import My_Pkg, os", true),
            (Pypi, "zope.interface", "import zope.interface", false),
            (Pypi, "foo", "from foo import bar", true),
            (Pypi, "foo", "    import foo  # comment", true),
            (Pypi, "foo", "from foobar import x", false),
            (Pypi, "foo", "pip install foo; then import foo", false),
            (Cargo, "my-crate", "use my_crate::Thing;", true),
            (Cargo, "my-crate", "use my_crate;", true),
            (Cargo, "my-crate", "pub use ::my_crate as mc;", true),
            (Cargo, "my-crate", "extern crate my_crate;", true),
            (Cargo, "toolx", "use toolx to convert files", false),
            (Cargo, "my-crate", "use my_crate_extra::x;", false),
            (Cargo, "serde", "use Serde::Deserialize;", false),
            (Cargo, "foo", "use foo::{a, b};", true),
            (Go, "github.com/a/b", "import \"github.com/a/b\"", false),
        ];
        for (eco, name, text, imports) in cases {
            assert_eq!(readme_imports(eco, name, text), imports, "{eco:?} {name} {text}");
        }
    }

    /// Python's configparser, as card.py calls it, gave these: the name, whether there are
    /// console scripts, `None` for a file it refuses.
    #[test]
    fn setup_cfg_as_configparser_reads_it() {
        let cases: &[CfgCase] = &[
            ("[metadata]\nname = foo\n", Some((Some("foo"), false))),
            ("[metadata]\nname: foo\n", Some((Some("foo"), false))),
            ("[metadata]\nName = foo\n", Some((Some("foo"), false))),
            ("# c\n[metadata]\n; x\nname = foo\n", Some((Some("foo"), false))),
            ("[metadata]\nname = foo # bar\n", Some((Some("foo # bar"), false))),
            ("[metadata]\nname =\n    foo\n", Some((Some("\nfoo"), false))),
            ("[metadata]\nname = a\n[metadata]\nversion = 1\n", None),
            ("[metadata]\nname = a\nname = b\n", None),
            ("name = a\n[metadata]\nname = b\n", None),
            ("[metadata]\nname = a\njunk\n", None),
            ("[DEFAULT]\nname = d\n[metadata]\nversion = 1\n", Some((Some("d"), false))),
            ("[metadata]\nname = a\n[options.entry_points]\nconsole_scripts =\n    a = a:main\n", Some((Some("a"), true))),
            ("[DEFAULT]\nconsole_scripts = x\n[metadata]\nname = a\n[options.entry_points]\n", Some((Some("a"), true))),
            (
                "[metadata]\nname = a\n  [options.entry_points]\n  console_scripts = x\n",
                Some((Some("a\n[options.entry_points]\nconsole_scripts = x"), false)),
            ),
            ("[metadata]\nname = a\n\n    b\n", Some((Some("a\n\nb"), false))),
            ("[metadata]\nname =\n", Some((Some(""), false))),
            ("[metadata]\n  name = a\n", Some((Some("a"), false))),
            ("[]\n[metadata]\nname = a\n", None),
            ("[metadata] = b\nname = a\n", Some((Some("a"), false))),
            ("[metadata]\nname = a\n\tb\n", Some((Some("a\nb"), false))),
            ("[ metadata ]\nname = a\n", Some((None, false))),
            ("[metadata]\nname = a=b\n", Some((Some("a=b"), false))),
            ("[metadata]\nname: a:b\n", Some((Some("a:b"), false))),
            ("[metadata]\nname = a\n# comment\n    b\n", Some((Some("a\nb"), false))),
            ("[DEFAULT]\nx = 1\n[DEFAULT]\ny = 2\n[metadata]\nname = a\n", Some((Some("a"), false))),
            ("[metadata]\n= a\n", None),
        ];
        for (text, expected) in cases {
            let got = Ini::parse(text).map(|c| (c.get("metadata", "name"), c.has("options.entry_points", "console_scripts")));
            assert_eq!(got, expected.map(|(n, c)| (n.map(str::to_string), c)), "{text:?}");
        }
    }

    /// GitHub's addresses as the prototype's repo_of (evaluate.py) read them.
    #[test]
    fn github_addresses() {
        let cases = [
            ("https://github.com/Owner/Repo", Some("owner/repo")),
            ("git+https://github.com/owner/repo.git", Some("owner/repo")),
            ("git@github.com:owner/repo.git", Some("owner/repo")),
            ("ssh://git@github.com/owner/repo", Some("owner/repo")),
            ("github:owner/repo", Some("owner/repo")),
            ("owner/repo", Some("owner/repo")),
            ("https://www.github.com/owner/repo/tree/main/packages/x", Some("owner/repo")),
            ("https://github.com/owner/repo#readme", Some("owner/repo")),
            ("https://github.com/owner/repo.github.io", Some("owner/repo.github.io")),
            ("https://github.com/owner", None),
            ("https://gist.github.com/owner/abc", None),
            ("https://github.com.evil.com/owner/repo", None),
            ("http://github.com:443/x/y", Some("443/x")),
            ("  HTTPS://GITHUB.COM/O/R  ", Some("o/r")),
            ("https://github.com/o/r.git/", Some("o/r")),
            ("git://github.com/o/r", Some("o/r")),
            ("", None),
            ("github.com/o/r?tab=x", Some("o/r")),
        ];
        for (url, path) in cases {
            assert_eq!(address(url).filter(|a| a.host == "github.com").map(|a| a.path), path.map(str::to_string), "{url}");
        }
        // compared in lower case, shown as written
        assert_eq!(shown("git+https://github.com/Kludex/pgtask.git").as_deref(), Some("github.com/Kludex/pgtask"));
        assert_eq!(shown("ssh://git@Forge.Example.com:2222/Acme/Shop.GIT").as_deref(), Some("forge.example.com/Acme/Shop"));
        assert_eq!(address("https://github.com/Kludex/pgtask"), address("github:kludex/PGTASK"));
    }

    #[test]
    fn other_addresses() {
        let at = |host: &str, path: &str| Some(Address { host: host.into(), path: path.into() });
        assert_eq!(address("https://gitlab.com/group/sub/project/-/tree/main"), at("gitlab.com", "group/sub/project"));
        assert_eq!(address("git@gitlab.com:group/sub/project.git"), at("gitlab.com", "group/sub/project"));
        assert_eq!(address("gitlab:group/project"), at("gitlab.com", "group/project"));
        assert_eq!(address("https://user:token@forge.example.com/acme/shop.git"), at("forge.example.com", "acme/shop"));
        assert_eq!(address("ssh://git@forge.example.com:2222/Acme/Shop.git"), at("forge.example.com", "acme/shop"));
        assert_eq!(address("https://forge.example.com/acme/shop/-/blob/main/README.md#x"), at("forge.example.com", "acme/shop"));
        assert_eq!(address("https://forge.example.com/acme/shop/"), at("forge.example.com", "acme/shop"));
        assert_eq!(address("https://forge.example.com"), None);
        assert_eq!(address("not an address"), None);
    }

    #[test]
    fn registry_answers() {
        let krate = json!({"crate": {"max_stable_version": "1.2.0", "max_version": "2.0.0-rc.1", "repository": "https://github.com/acme/tool", "homepage": null}, "versions": [{"yanked": true}, {"yanked": false}]});
        assert_eq!(
            crates_answer(&krate),
            Answer { version: Some("1.2.0".into()), urls: vec!["https://github.com/acme/tool".into()], unusable: None }
        );
        assert_eq!(crates_answer(&json!({"crate": {}, "versions": [{"yanked": true}]})).unusable, Some(Unusable::Yanked));
        assert_eq!(crates_answer(&json!({"crate": {}, "versions": []})).unusable, Some(Unusable::Yanked));
        // versions left out, or null: nothing says they were yanked
        assert_eq!(crates_answer(&json!({"crate": {}})).unusable, None);
        assert_eq!(crates_answer(&json!({"crate": {}, "versions": null})).unusable, None);

        let npm = json!({"name": "tool", "version": "2.0.0", "homepage": "https://acme.dev", "repository": {"type": "git", "url": "git+https://github.com/acme/tool.git"}});
        assert_eq!(
            npm_answer(&npm),
            Answer {
                version: Some("2.0.0".into()),
                urls: vec!["git+https://github.com/acme/tool.git".into(), "https://acme.dev".into()],
                unusable: None
            }
        );
        let deprecated = json!({"name": "tool", "version": "1.0.0", "repository": "acme/tool", "deprecated": "use tool2"});
        assert_eq!(npm_answer(&deprecated).unusable, Some(Unusable::Deprecated("use tool2".into())));
        assert_eq!(npm_answer(&json!({"version": "1.0.0", "deprecated": false})).unusable, None);

        let pypi = json!({"info": {"version": "0.3", "home_page": "", "project_url": "https://pypi.org/project/tool/", "project_urls": {"Source": "https://gitlab.com/acme/tool"}}, "releases": {"0.2": [], "0.3": [{"yanked": false}]}});
        assert_eq!(
            pypi_answer(&pypi),
            Answer { version: Some("0.3".into()), urls: vec!["https://gitlab.com/acme/tool".into()], unusable: None }
        );
        assert_eq!(pypi_answer(&json!({"info": {}, "releases": {"0.1": []}})).unusable, Some(Unusable::NoFiles));
        assert_eq!(pypi_answer(&json!({"info": {}, "releases": {"0.1": [{"yanked": true}]}})).unusable, Some(Unusable::Yanked));
    }

    #[test]
    fn what_a_registry_confirms() {
        let here = [address("https://forge.example.com/acme/tool").unwrap(), address("https://github.com/acme/tool").unwrap()];
        let answer =
            |urls: &[&str]| Answer { version: Some("1.0.0".into()), urls: urls.iter().map(|u| u.to_string()).collect(), unusable: None };
        assert_eq!(confirm(Some(&answer(&["https://github.com/acme/tool"])), &here), Ok(1));
        assert_eq!(
            confirm(Some(&answer(&["https://github.com/acme/tool", "https://forge.example.com/acme/tool/-/tree/main"])), &here),
            Ok(0)
        );
        assert_eq!(confirm(None, &here), Err(Refusal::Missing));
        assert_eq!(
            confirm(Some(&answer(&["https://github.com/someone/else", "https://acme.dev"])), &here),
            Err(Refusal::Elsewhere(vec![Address { host: "github.com".into(), path: "someone/else".into() }]))
        );
        let yanked = Answer { unusable: Some(Unusable::Yanked), ..answer(&["https://github.com/acme/tool"]) };
        assert_eq!(confirm(Some(&yanked), &here), Err(Refusal::Unusable(Unusable::Yanked)));
    }
}
