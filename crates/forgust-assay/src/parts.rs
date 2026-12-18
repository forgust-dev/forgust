//! The main parts of a map: what the Smart View and the project's Overview show first, a
//! handful of parts in place of every block, and what each one needs. Read from the map and the
//! texts of its npm manifests ([`wanted`]), without reading anything else:
//!
//! - a part is a block of code; a service is folded into what it runs, an image into the code
//!   it builds (the package its Dockerfile is in, else the one it builds that the others use),
//!   a database's schema into its package, an npm manifest that only says how the files beside
//!   it are read (`{"type": "module"}`) into the npm package around it;
//! - the biggest first, by files of programming languages; at most [`MAX`] (nine when there are
//!   nine), and none under 1 % of the code but the first: the others are "smaller";
//! - a part stands aside when each of its folders is, by its name, for tests, examples, demos,
//!   docs, tools, benchmarks, archives or somebody else's code, or when its package is named for
//!   documentation; when every part does, they are the parts (the "fallback"), and when each of
//!   those is in a folder of tools the repository has no code of its own but its tools;
//! - the part named like the repository is always shown;
//! - a repository that is a Terraform module, a chart, an Ansible role or a Pulumi program (that
//!   block at its top) with no code of its own outside the folders set aside: that block is its part;
//! - a part needs another when it declares it as a dependency (not one a published npm package
//!   only develops with), a compose file starts the other first, or its environment holds the
//!   other's address and the other way round is not declared;
//! - it runs with the databases, caches, queues, searches, file stores and mail catchers of its
//!   compose files, by their product's name;
//! - it is deployed with the kinds of deployment files outside the folders set aside, less the
//!   kind that the repository itself is.
//!
//! Measured against what people new to a project understand of it (lot 2 of the Smart View's
//! audit); every rule's order and tie is part of what was measured: change none lightly.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;
use serde_json::Value as Json;

use crate::model::{Block, Kind, LinkKind, RepoMap, Role};

/// The most parts shown: nine when there are nine, rather than eight and one smaller.
pub const MAX: usize = 8;
/// Under this share of the code a part is smaller, whatever runs it.
const SMALL: f64 = 0.01;

/// The main parts of a map, in the order they are shown.
#[derive(Debug, Clone, Serialize)]
pub struct Parts {
    pub parts: Vec<Part>,
    /// The other parts of the code that is the repository's own: the smaller ones.
    pub smaller: Vec<String>,
    /// The parts set aside (tests, examples, tools…), unless they are the parts.
    pub aside: Vec<String>,
    /// What those set aside are, by the folder that sets each aside: `tests`, `examples`…, the
    /// most first.
    pub kinds: Vec<(String, usize)>,
    /// Every part is set aside: those are the parts.
    pub fallback: bool,
    /// The parts are all the repository's tools: it has no code of its own.
    pub tools: bool,
    pub needs: Vec<Need>,
    pub runs: Vec<RunsWith>,
    /// The kinds of deployment files, by name ("Helm", "Terraform"…).
    pub deploy: Vec<String>,
    /// The files of code of the parts that are the repository's own.
    pub total: usize,
}

/// A part: a block of code, with the blocks folded into it.
#[derive(Debug, Clone, Serialize)]
pub struct Part {
    /// The block that names it.
    pub id: String,
    /// Every block it stands for, its own first, in the map's order.
    pub blocks: Vec<String>,
    /// What it is written in, or the kind of deployment it is.
    pub language: Option<String>,
    pub files: usize,
    /// In a folder set aside (shown as the fallback, or as the one named like the repository).
    pub aside: bool,
}

/// One part needs another.
#[derive(Debug, Clone, Serialize)]
pub struct Need {
    pub from: String,
    pub to: String,
    /// `uses` (a declared dependency), `depends_on` (a compose file starts it first) or
    /// `connects` (an address in its environment).
    pub kind: LinkKind,
    /// Where it was read.
    pub via: String,
}

/// A product a part runs with, from a compose file.
#[derive(Debug, Clone, Serialize)]
pub struct RunsWith {
    /// The first service that runs it.
    pub id: String,
    /// Every service that runs it.
    pub blocks: Vec<String>,
    /// The product ("PostgreSQL"), else the image's name, else the service's.
    pub name: String,
    /// What it is ("Database", "Cache", "Queue", "Search", "Files"); empty for a mail catcher.
    pub what: String,
}

/// What a page says first of these parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Says {
    /// "There is no code here to show."
    Nothing,
    /// "This project has no code of its own but its tools:"
    Tools,
    /// "This project is a single part:"
    Single,
    /// "Biggest parts:"
    Biggest,
}

impl Parts {
    pub fn says(&self) -> Says {
        if self.parts.is_empty() {
            Says::Nothing
        } else if self.tools {
            Says::Tools
        } else if self.parts.len() == 1 && self.smaller.is_empty() {
            Says::Single
        } else {
            Says::Biggest
        }
    }

    /// Whether the biggest parts are followed by what is not counted ("folders named for tests,
    /// examples, demos, docs or tools"): not when a part shown is in such a folder.
    pub fn says_not_counted(&self) -> bool {
        !self.parts.iter().any(|p| p.aside)
    }
}

/// The manifests [`fold`] reads: each npm package's `package.json`.
pub fn wanted(map: &RepoMap) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for b in map.blocks.iter().filter(|b| b.kind == Kind::Node) {
        for m in [npm_manifest(b, false), npm_manifest(b, true)].into_iter().flatten() {
            if !out.iter().any(|o| o == m) {
                out.push(m.to_string());
            }
        }
    }
    out
}

/// The main parts of `map`, with `texts` the manifests [`wanted`] names (one missing or not JSON
/// is read as nothing) and `repo` the repository's name.
pub fn fold(map: &RepoMap, texts: &HashMap<String, String>, repo: Option<&str>) -> Parts {
    let read = |path: &str| texts.get(path).and_then(|t| serde_json::from_str::<Json>(t).ok());
    // the last block of an id is the one (the engine gives each its own)
    let by: HashMap<&str, &Block> = map.blocks.iter().map(|b| (b.id.as_str(), b)).collect();
    let to = |id: &str, kind: LinkKind| -> Vec<&Block> {
        map.links.iter().filter(|l| l.from == id && l.kind == kind).filter_map(|l| by.get(l.to.as_str()).copied()).collect()
    };
    let uses = |a: &Block, b: &Block| map.links.iter().any(|l| l.from == a.id && l.to == b.id && l.kind == LinkKind::Uses);

    // what is folded into what
    let mut into: HashMap<&str, &str> = HashMap::new();
    for d in map.blocks.iter().filter(|b| b.kind == Kind::Docker) {
        let built: Vec<&Block> = to(&d.id, LinkKind::Builds).into_iter().filter(|b| b.kind.is_code()).collect();
        let tops: Vec<&Block> = built.iter().copied().filter(|b| !built.iter().any(|o| !std::ptr::eq(*o, *b) && uses(o, b))).collect();
        let home = d.parent.as_deref().and_then(|p| by.get(p)).copied();
        let own = home.filter(|h| h.kind.is_code() && (built.is_empty() || built.iter().any(|b| std::ptr::eq(*b, *h))));
        if let Some(own) = own {
            into.insert(&d.id, &own.id);
        } else if let [top] = tops[..] {
            into.insert(&d.id, &top.id);
        }
    }
    for b in &map.blocks {
        if let Some(parent) = b.parent.as_deref().filter(|p| !p.is_empty())
            && b.kind == Kind::Migrations
            && by.get(parent).is_some_and(|p| p.kind.is_code())
        {
            into.insert(&b.id, parent);
        }
    }
    for s in map.blocks.iter().filter(|b| b.kind == Kind::Service) {
        if let Some(r) = to(&s.id, LinkKind::Runs).first() {
            let target = into.get(r.id.as_str()).copied().unwrap_or(&r.id);
            into.insert(&s.id, target);
        }
    }
    for b in &map.blocks {
        if !marker(b, &read) {
            continue;
        }
        let first = b.roots.first().map_or("", String::as_str);
        let mut up: Option<&Block> = None;
        for o in &map.blocks {
            let around = o.roots.iter().any(|r| r == "." || first.strip_prefix(r.as_str()).is_some_and(|rest| rest.starts_with('/')));
            if std::ptr::eq(o, b) || o.kind != Kind::Node || !around {
                continue;
            }
            // the deepest, the first of those as deep
            if up.is_none_or(|u| js_len(&o.roots[0]) > js_len(&u.roots[0])) {
                up = Some(o);
            }
        }
        if let Some(up) = up {
            into.insert(&b.id, &up.id);
        }
    }
    let root = |id: &'_ str| -> String {
        let (mut x, mut n) = (id, 0);
        while let Some(&y) = into.get(x) {
            if y == x || n >= 12 {
                break;
            }
            n += 1;
            x = y;
        }
        x.to_string()
    };

    // the parts, in the order of their first block
    struct Group<'a> {
        id: String,
        b: &'a Block,
        all: Vec<&'a Block>,
        files: usize,
        docs: bool,
        aside: bool,
    }
    let mut groups: Vec<Group> = Vec::new();
    let mut at: HashMap<String, usize> = HashMap::new();
    for b in &map.blocks {
        let r = root(&b.id);
        match at.get(&r) {
            Some(&i) => groups[i].all.push(b),
            None => {
                let head = by.get(r.as_str()).copied().unwrap_or(b);
                at.insert(r.clone(), groups.len());
                groups.push(Group { id: r, b: head, all: vec![b], files: 0, docs: false, aside: false });
            }
        }
    }
    let mut code: Vec<usize> = (0..groups.len()).filter(|&i| groups[i].b.kind.is_code()).collect();
    for &i in &code {
        let g = &mut groups[i];
        g.files = g.all.iter().filter(|b| b.kind.is_code()).map(|b| code_files(b)).sum();
        g.docs = matches!(slug(&g.b.name).as_str(), "doc" | "docs" | "documentation");
        g.aside = g.docs || g.b.roots.iter().all(|r| aside(r));
    }
    // the repository is a module, a chart, a role, a program of Pulumi's: no code of its own but that
    let top = (0..groups.len()).find(|&i| deploy_name(groups[i].b.kind).is_some() && groups[i].b.roots.iter().any(|r| r == "."));
    let product = top.filter(|_| !code.iter().any(|&i| !groups[i].aside && groups[i].files > 0));
    if let Some(i) = product {
        let g = &mut groups[i];
        g.files = g.b.languages.iter().filter(|l| !matches!(l.name.as_str(), "Markdown" | "JSON" | "TOML")).map(|l| l.files).sum();
        g.aside = false;
        code.push(i);
    }
    // the biggest first; ties by name, by UTF-16 code units, as the measured rules (JavaScript's)
    code.sort_by(|&a, &b| {
        groups[b].files.cmp(&groups[a].files).then_with(|| groups[a].b.name.encode_utf16().cmp(groups[b].b.name.encode_utf16()))
    });

    let fallback = !code.iter().any(|&i| !groups[i].aside && groups[i].files > 0) && code.iter().any(|&i| groups[i].aside);
    let mut not: Vec<usize> = if fallback { Vec::new() } else { code.iter().copied().filter(|&i| groups[i].aside).collect() };
    let mine: Vec<usize> = code.iter().copied().filter(|i| !not.contains(i)).collect();
    let total: usize = mine.iter().map(|&i| groups[i].files).sum();
    let big: Vec<usize> = mine
        .iter()
        .enumerate()
        .filter(|&(k, &i)| k == 0 || (groups[i].files > 0 && groups[i].files as f64 >= total as f64 * SMALL))
        .map(|(_, &i)| i)
        .collect();
    let mut parts: Vec<usize> = big.iter().copied().take(if big.len() == MAX + 1 { MAX + 1 } else { MAX }).collect();
    // the part named like the repository, always shown
    let own = repo.filter(|r| !r.is_empty()).and_then(|r| code.iter().copied().find(|&i| slug(&groups[i].b.name) == slug(r)));
    if let Some(own) = own {
        if !parts.contains(&own) {
            if parts.len() >= MAX {
                parts.pop();
            }
            parts.push(own);
        }
        not.retain(|&i| i != own);
    }
    let smaller: Vec<usize> = mine.iter().copied().filter(|i| !parts.contains(i)).collect();
    let ids: HashSet<&str> = parts.iter().map(|&i| groups[i].id.as_str()).collect();

    let mut needs: Vec<Need> = Vec::new();
    let mut said: HashSet<String> = HashSet::new();
    for kind in [LinkKind::Uses, LinkKind::DependsOn, LinkKind::Connects] {
        for l in map.links.iter().filter(|l| l.kind == kind) {
            let (a, b) = (root(&l.from), root(&l.to));
            if a == b || !ids.contains(a.as_str()) || !ids.contains(b.as_str()) || said.contains(&format!("{a}>{b}")) {
                continue;
            }
            if kind == LinkKind::Connects && said.contains(&format!("{b}>{a}")) {
                continue;
            }
            if kind == LinkKind::Uses
                && let (Some(from), Some(to)) = (by.get(l.from.as_str()), by.get(l.to.as_str()))
                && dev_only(from, to, &read)
            {
                continue;
            }
            said.insert(format!("{a}>{b}"));
            needs.push(Need { from: a, to: b, kind, via: l.via.clone() });
        }
    }

    let mut runs: Vec<RunsWith> = Vec::new();
    for s in map.blocks.iter().filter(|b| b.kind == Kind::Service && root(&b.id) == b.id) {
        let image = image_of(s);
        let what = s.role.and_then(what_of);
        let (name, what) = match tech(image.rsplit('/').next().unwrap_or("")) {
            Tech::Left => continue,
            Tech::Known(name, what) => (name.to_string(), what.to_string()),
            Tech::Unknown => match what {
                Some(what) => (image.rsplit('/').next().filter(|n| !n.is_empty()).unwrap_or(&s.name).to_string(), what.to_string()),
                None => continue,
            },
        };
        match runs.iter_mut().find(|r| r.name == name) {
            Some(r) => r.blocks.push(s.id.clone()),
            None => runs.push(RunsWith { id: s.id.clone(), blocks: vec![s.id.clone()], name, what }),
        }
    }
    let product_kind = product.map(|i| groups[i].b.kind);
    let mut deploy: Vec<String> = Vec::new();
    for b in &map.blocks {
        if let Some(name) = deploy_name(b.kind)
            && !b.roots.iter().all(|r| aside(r))
            && Some(b.kind) != product_kind
            && !deploy.iter().any(|d| d == name)
        {
            deploy.push(name.to_string());
        }
    }
    // every part is in a folder of tools: they are the repository's tools, not what it is made of
    let tools = fallback && parts.iter().all(|&i| kind_of(groups[i].b.roots.first().map_or(".", String::as_str)) == "tools");
    let mut kinds: Vec<(String, usize)> = Vec::new();
    for &i in &not {
        let k = if groups[i].docs { "docs" } else { kind_of(groups[i].b.roots.first().map_or(".", String::as_str)) };
        match kinds.iter_mut().find(|(n, _)| n == k) {
            Some((_, c)) => *c += 1,
            None => kinds.push((k.to_string(), 1)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1));

    let ids_of = |list: &[usize]| list.iter().map(|&i| groups[i].id.clone()).collect::<Vec<_>>();
    Parts {
        parts: parts
            .iter()
            .map(|&i| {
                let g = &groups[i];
                Part {
                    id: g.id.clone(),
                    blocks: g.all.iter().map(|b| b.id.clone()).collect(),
                    language: language(g.b),
                    files: g.files,
                    aside: g.aside,
                }
            })
            .collect(),
        smaller: ids_of(&smaller),
        aside: ids_of(&not),
        kinds,
        fallback,
        tools,
        needs,
        runs,
        deploy,
        total,
    }
}

/// What a part is written in: the kind of deployment it is, its language, else its first
/// language of code, else its first.
pub fn language(b: &Block) -> Option<String> {
    deploy_name(b.kind)
        .map(str::to_string)
        .or_else(|| b.language.clone())
        .or_else(|| b.languages.iter().find(|l| !MARKUP.contains(&l.name.as_str())).map(|l| l.name.clone()))
        .or_else(|| b.languages.first().map(|l| l.name.clone()))
}

/// Languages that are no code: what a part's size leaves out.
const MARKUP: [&str; 17] = [
    "JSON",
    "YAML",
    "TOML",
    "Markdown",
    "HTML",
    "CSS",
    "SCSS",
    "Less",
    "SQL",
    "Dockerfile",
    "Makefile",
    "HCL",
    "Bicep",
    "Starlark",
    "TeX",
    "Protocol Buffers",
    "XML",
];

fn code_files(b: &Block) -> usize {
    b.languages.iter().filter(|l| !MARKUP.contains(&l.name.as_str())).map(|l| l.files).sum()
}

fn deploy_name(kind: Kind) -> Option<&'static str> {
    match kind {
        Kind::Helm => Some("Helm"),
        Kind::Kubernetes => Some("Kubernetes"),
        Kind::Ansible => Some("Ansible"),
        Kind::Terraform => Some("Terraform"),
        Kind::Pulumi => Some("Pulumi"),
        _ => None,
    }
}

fn what_of(role: Role) -> Option<&'static str> {
    match role {
        Role::Database => Some("Database"),
        Role::Cache => Some("Cache"),
        Role::Queue => Some("Queue"),
        Role::Search => Some("Search"),
        Role::Storage => Some("Files"),
        Role::Mail => Some("Mail"),
        _ => None,
    }
}

/// A folder's names that set aside what is in it.
const ASIDE: &[&str] = &[
    "test",
    "tests",
    "testing",
    "testcase",
    "testcases",
    "testdata",
    "integration",
    "e2e",
    "spec",
    "specs",
    "fixture",
    "fixtures",
    "mock",
    "mocks",
    "example",
    "examples",
    "sample",
    "samples",
    "demo",
    "demos",
    "playground",
    "playgrounds",
    "sandbox",
    "storybook",
    "storybooks",
    "stories",
    "benchmark",
    "benchmarks",
    "bench",
    "benches",
    "fuzz",
    "fuzzer",
    "fuzzers",
    "fuzzing",
    "loadtest",
    "loadtests",
    "experiment",
    "experiments",
    "experimental",
    "eval",
    "evals",
    "archive",
    "archives",
    "archived",
    "doc",
    "docs",
    "documentation",
    "tool",
    "tools",
    "tooling",
    "script",
    "scripts",
    "xtask",
    "hack",
    "contrib",
    "devtool",
    "devtools",
    "third-party",
    "third_party",
    "external-crates",
    "external_crates",
    "vendor",
];
/// The last word of a folder's name of several words that sets it aside (`e2e-tests`, `dev-tools`).
const LAST: &[&str] = &[
    "test",
    "tests",
    "testing",
    "e2e",
    "example",
    "examples",
    "sample",
    "samples",
    "demo",
    "demos",
    "benchmark",
    "benchmarks",
    "fuzz",
    "loadtest",
    "loadtests",
    "playground",
    "playgrounds",
    "storybook",
    "storybooks",
    "doc",
    "docs",
    "tool",
    "tools",
    "script",
    "scripts",
];
/// The last word of a name in camel case that sets it aside (`Shop.UnitTests`, not `JavaScript`).
const CAMEL: &[&str] = &["test", "tests", "example", "examples", "sample", "samples", "demo", "demos", "benchmark", "benchmarks"];
/// The first word of a name that sets it aside (`tests-common`, `examples_app`).
const LEADS: &[&str] =
    &["e2e", "example", "examples", "sample", "samples", "demo", "demos", "test", "tests", "benchmark", "benchmarks", "docs"];
/// What the parts set aside are, by the first name that sets each aside.
const KINDS: [(&str, &[&str]); 7] = [
    (
        "tests",
        &[
            "test",
            "tests",
            "testing",
            "testcase",
            "testcases",
            "testdata",
            "integration",
            "e2e",
            "spec",
            "specs",
            "fixture",
            "fixtures",
            "mock",
            "mocks",
            "fuzz",
            "fuzzer",
            "fuzzers",
            "fuzzing",
            "loadtest",
            "loadtests",
            "eval",
            "evals",
        ],
    ),
    ("benchmarks", &["benchmark", "benchmarks", "bench", "benches"]),
    (
        "examples",
        &[
            "example",
            "examples",
            "sample",
            "samples",
            "demo",
            "demos",
            "playground",
            "playgrounds",
            "sandbox",
            "storybook",
            "storybooks",
            "stories",
            "experiment",
            "experiments",
            "experimental",
        ],
    ),
    ("docs", &["doc", "docs", "documentation"]),
    ("tools", &["tool", "tools", "tooling", "script", "scripts", "xtask", "hack", "contrib", "devtool", "devtools"]),
    ("others' code", &["third-party", "third_party", "external-crates", "external_crates", "vendor"]),
    ("archives", &["archive", "archives", "archived"]),
];

/// `s` is one of `words`, ASCII's case aside.
fn one_of(s: &str, words: &[&str]) -> bool {
    words.iter().any(|w| s.eq_ignore_ascii_case(w))
}

/// JavaScript's white space (`\s`): Unicode's, less the next line, plus the byte order mark.
fn js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
}

fn separator(c: char) -> bool {
    matches!(c, '-' | '_' | '.') || js_space(c)
}

/// A name's words, split at each run of `-`, `_`, `.` and spaces; one at either end leaves an
/// empty word there (`.tools` is two words).
fn words(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut start, mut run) = (0, None::<usize>);
    for (i, c) in s.char_indices() {
        match (separator(c), run) {
            (true, None) => run = Some(i),
            (false, Some(r)) => {
                out.push(&s[start..r]);
                start = i;
                run = None;
            }
            _ => {}
        }
    }
    match run {
        Some(r) => {
            out.push(&s[start..r]);
            out.push("");
        }
        None => out.push(&s[start..]),
    }
    out
}

/// The last word of a name in camel case (`UnitTests`: `Tests`), when the name has two or more
/// and it is one of [`CAMEL`].
fn camel(s: &str) -> Option<&str> {
    let last = words(s).pop().unwrap_or("");
    let chars: Vec<(usize, char)> = last.char_indices().collect();
    let mut cuts = Vec::new();
    for k in 1..chars.len() {
        let (prev, cur) = (chars[k - 1].1, chars[k].1);
        let next = chars.get(k + 1).map(|c| c.1);
        if ((prev.is_ascii_lowercase() || prev.is_ascii_digit()) && cur.is_ascii_uppercase())
            || (prev.is_ascii_uppercase() && cur.is_ascii_uppercase() && next.is_some_and(|n| n.is_ascii_lowercase()))
        {
            cuts.push(chars[k].0);
        }
    }
    let tail = &last[cuts.last().copied()?..];
    one_of(tail, CAMEL).then_some(tail)
}

/// A name that starts with a word of tests, examples or docs (`tests-common`), or a .NET test
/// project's (`TestProject`, `Shop.Tests.Helpers`).
fn leads(s: &str) -> bool {
    let word = LEADS
        .iter()
        .any(|w| s.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w)) && matches!(s.as_bytes().get(w.len()), Some(b'-' | b'_')));
    let upper = |rest: &str| rest.chars().next().is_some_and(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '.');
    let test = s.strip_prefix("Test").is_some_and(|rest| upper(rest) || rest.strip_prefix('s').is_some_and(upper));
    let dotted = [".Test.", ".Tests.", ".Spec.", ".Specs.", ".Benchmark.", ".Benchmarks."].iter().any(|d| s.contains(d));
    word || test || dotted
}

/// Whether what is under `root` stands aside: one of its folders is, by its name, for tests,
/// examples, demos, docs, tools, benchmarks, archives or somebody else's code.
pub fn aside(root: &str) -> bool {
    root != "."
        && root.split('/').any(|s| {
            let w = words(s);
            one_of(s, ASIDE) || (w.len() > 1 && one_of(w[w.len() - 1], LAST)) || camel(s).is_some() || leads(s)
        })
}

/// What a folder set aside is for: "tests", "examples"…, by the first of its names that tells.
fn kind_of(root: &str) -> &'static str {
    for s in root.split('/') {
        let w = words(s);
        let last = if w.len() > 1 { Some(w[w.len() - 1]).filter(|l| !l.is_empty()) } else { None };
        let first = if leads(s) { Some(w[0]).filter(|f| !f.is_empty()) } else { None };
        let c = camel(s);
        for (kind, names) in KINDS {
            if one_of(s, names) || [last, first, c].into_iter().flatten().any(|x| one_of(x, names)) {
                return kind;
            }
        }
    }
    "tests"
}

/// A name as a repository's: its last segment (an npm scope off), in lower case, each run of
/// separators one `-`.
fn slug(name: &str) -> String {
    let last = name.rsplit('/').next().unwrap_or(name).to_lowercase();
    let mut out = String::with_capacity(last.len());
    let mut run = false;
    for c in last.chars() {
        if separator(c) {
            if !run {
                out.push('-');
            }
            run = true;
        } else {
            out.push(c);
            run = false;
        }
    }
    out
}

/// A length as JavaScript's, in UTF-16 code units: what the deepest folder is measured by.
fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// An image without its digest and its tag.
fn image_of(s: &Block) -> &str {
    let image = s.image.as_deref().unwrap_or("");
    let image = image.split('@').next().unwrap_or("");
    match image.rfind(':') {
        Some(i) if !image[i + 1..].contains('/') => &image[..i],
        _ => image,
    }
}

enum Tech {
    /// A tool beside a product (an exporter, an admin page): not shown.
    Left,
    Known(&'static str, &'static str),
    Unknown,
}

/// A product's name and what it is; none for a tool beside one.
type Product = Option<(&'static str, &'static str)>;

/// Products by the names of their images: the first that matches.
static TECH: LazyLock<Vec<(Regex, Product)>> = LazyLock::new(|| {
    let table: &[(&str, Option<(&str, &str)>)] = &[
        (
            "pgbouncer|pgadmin|postgres-?exporter|redis-?exporter|redis-?commander|redisinsight|mongo-?express|phpmyadmin|-ui$|-exporter$|-admin$",
            None,
        ),
        ("postgres|postgis|timescale|pgvector|vectorchord|pgautoupgrade|paradedb", Some(("PostgreSQL", "Database"))),
        ("mariadb", Some(("MariaDB", "Database"))),
        ("mysql|percona", Some(("MySQL", "Database"))),
        ("mongo", Some(("MongoDB", "Database"))),
        ("clickhouse", Some(("ClickHouse", "Database"))),
        ("cockroach", Some(("CockroachDB", "Database"))),
        ("cassandra", Some(("Cassandra", "Database"))),
        ("scylla", Some(("ScyllaDB", "Database"))),
        ("neo4j", Some(("Neo4j", "Database"))),
        ("influxdb", Some(("InfluxDB", "Database"))),
        ("couchdb", Some(("CouchDB", "Database"))),
        ("mssql|azure-sql-edge", Some(("SQL Server", "Database"))),
        ("oracle", Some(("Oracle", "Database"))),
        ("surrealdb", Some(("SurrealDB", "Database"))),
        ("falkordb", Some(("FalkorDB", "Database"))),
        ("milvus", Some(("Milvus", "Database"))),
        ("qdrant", Some(("Qdrant", "Database"))),
        ("weaviate", Some(("Weaviate", "Database"))),
        ("chroma", Some(("Chroma", "Database"))),
        ("valkey", Some(("Valkey", "Cache"))),
        ("keydb", Some(("KeyDB", "Cache"))),
        ("dragonfly", Some(("Dragonfly", "Cache"))),
        ("redis", Some(("Redis", "Cache"))),
        ("memcached", Some(("Memcached", "Cache"))),
        ("rabbitmq", Some(("RabbitMQ", "Queue"))),
        ("redpanda", Some(("Redpanda", "Queue"))),
        ("kafka", Some(("Kafka", "Queue"))),
        ("nats", Some(("NATS", "Queue"))),
        ("elasticsearch", Some(("Elasticsearch", "Search"))),
        ("opensearch", Some(("OpenSearch", "Search"))),
        ("meilisearch", Some(("Meilisearch", "Search"))),
        ("typesense", Some(("Typesense", "Search"))),
        ("solr", Some(("Solr", "Search"))),
        ("minio", Some(("MinIO", "Files"))),
        ("azurite", Some(("Azurite", "Files"))),
        ("mailpit|mailhog|inbucket|greenmail|maildev|mailcatcher", Some(("Mail", ""))),
    ];
    table.iter().map(|&(r, t)| (Regex::new(&format!("(?i){r}")).expect("a product's pattern"), t)).collect()
});

/// The product an image's name tells.
fn tech(name: &str) -> Tech {
    if name.is_empty() {
        return Tech::Unknown;
    }
    match TECH.iter().find(|(r, _)| r.is_match(name)) {
        Some((_, Some((name, what)))) => Tech::Known(name, what),
        Some((_, None)) => Tech::Left,
        None => Tech::Unknown,
    }
}

/// The block's `package.json`: one below the repository's top (`root_too`: or at it).
fn npm_manifest(b: &Block, root_too: bool) -> Option<&str> {
    if b.kind != Kind::Node {
        return None;
    }
    b.manifests.iter().map(String::as_str).find(|m| m.ends_with("/package.json") || (root_too && *m == "package.json"))
}

/// An npm manifest that only says how the files beside it are read (`{"type": "module"}`): no
/// package of its own.
fn marker(b: &Block, read: &impl Fn(&str) -> Option<Json>) -> bool {
    let Some(path) = npm_manifest(b, false) else { return false };
    match read(path) {
        Some(Json::Object(p)) => !["name", "dependencies", "devDependencies", "peerDependencies", "scripts", "workspaces", "bin"]
            .iter()
            .any(|k| p.contains_key(*k)),
        Some(Json::Array(_)) => true,
        _ => false,
    }
}

/// `a` is a published npm package that only develops with `b`.
fn dev_only(a: &Block, b: &Block, read: &impl Fn(&str) -> Option<Json>) -> bool {
    let Some(path) = npm_manifest(a, true) else { return false };
    let Some(Json::Object(p)) = read(path) else { return false };
    let truthy = |k: &str| match p.get(k) {
        None | Some(Json::Null) | Some(Json::Bool(false)) => false,
        Some(Json::String(s)) => !s.is_empty(),
        Some(Json::Number(n)) => n.as_f64().is_some_and(|n| n != 0.0),
        Some(_) => true,
    };
    let has = |k: &str| p.get(k).and_then(Json::as_object).is_some_and(|d| d.contains_key(&b.name));
    (truthy("files") || truthy("publishConfig") || truthy("exports"))
        && has("devDependencies")
        && !has("dependencies")
        && !has("peerDependencies")
        && !has("optionalDependencies")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_keep_an_empty_one_at_either_end() {
        assert_eq!(words(".tools"), ["", "tools"]);
        assert_eq!(words("a--b"), ["a", "b"]);
        assert_eq!(words("a-"), ["a", ""]);
        assert_eq!(words(""), [""]);
        assert_eq!(words("e2e tests"), ["e2e", "tests"]);
    }

    #[test]
    fn folders_set_aside() {
        for root in
            ["tests", "packages/e2e-tests", "src/Shop.UnitTests", "TestProject", "Shop.Tests.Helpers", "examples_app", ".tools", "docs"]
        {
            assert!(aside(root), "{root}");
        }
        for root in [".", "src", "JavaScript", "packages/contest", "Testimonials", "latest", "app/doc-viewer"] {
            assert!(!aside(root), "{root}");
        }
    }

    #[test]
    fn what_a_folder_set_aside_is_for() {
        assert_eq!(kind_of("scripts"), "tools");
        assert_eq!(kind_of("src/Shop.UnitTests"), "tests");
        assert_eq!(kind_of("examples-app"), "examples");
        assert_eq!(kind_of("vendor/lib"), "others' code");
        assert_eq!(kind_of("somewhere"), "tests");
    }

    #[test]
    fn slugs_are_names_as_a_repositorys() {
        assert_eq!(slug("@acme/Shop_API.v2"), "shop-api-v2");
        assert_eq!(slug("a - b"), "a-b");
    }

    #[test]
    fn products_by_their_images() {
        assert!(matches!(tech("postgres"), Tech::Known("PostgreSQL", "Database")));
        assert!(matches!(tech("postgres-exporter"), Tech::Left));
        assert!(matches!(tech("redis-commander"), Tech::Left));
        assert!(matches!(tech("bitnami-valkey"), Tech::Known("Valkey", "Cache")));
        assert!(matches!(tech("mailpit"), Tech::Known("Mail", "")));
        assert!(matches!(tech("my-app"), Tech::Unknown));
        assert!(matches!(tech(""), Tech::Unknown));
    }

    #[test]
    fn images_lose_their_digest_and_tag() {
        let b = |image: &str| Block {
            id: "s".into(),
            name: "s".into(),
            description: None,
            kind: Kind::Service,
            role: None,
            roots: vec![".".into()],
            manifests: vec![],
            parent: None,
            image: Some(image.into()),
            files: 0,
            languages: vec![],
            language: None,
            jobs: vec![],
            owners: vec![],
            people: vec![],
            bus_factor: None,
            source: crate::model::Source::Detected,
        };
        assert_eq!(image_of(&b("postgres:16-alpine")), "postgres");
        assert_eq!(image_of(&b("localhost:5000/app")), "localhost:5000/app");
        assert_eq!(image_of(&b("ghcr.io/acme/app:1@sha256:abc")), "ghcr.io/acme/app");
    }
}
