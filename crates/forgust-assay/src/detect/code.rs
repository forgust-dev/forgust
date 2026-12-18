//! Whose a folder is: the language's that fills it. A manifest says what can be built there, not
//! what it is made of: the `package.json` beside a Go server may hold its web part, or only its
//! formatter. So a folder of packages goes to the one whose language has the most code in it; the
//! others keep the folders their own language fills, or are part of it. Code that no manifest
//! read here tells (Java, PHP, Ruby, C…) is a block too, named after its folder.
//!
//! What counts is the code a folder is made of: not its tests, its samples, the scripts and the
//! tools' configuration around it, nor what a tool writes.

use std::collections::{BTreeMap, HashMap, HashSet};

use super::{Ctx, Draft, PLAIN_NAMES, dir_of, file_name, join, slug, telling};
use crate::lang;
use crate::model::{Block, Kind, Language, above, depth, holds};

/// Folders of tests and what they read, wherever they are.
#[rustfmt::skip]
const TESTS: &[&str] = &[
    "test", "tests", "testing", "testsuite", "testsuites", "unittest", "unittests", "spec", "specs", "e2e", "cypress", "playwright",
    "__tests__", "__mocks__", "__snapshots__", "mocks", "fixture", "fixtures", "testdata", "testcases",
];
/// The other folders beside the code, wherever they are: its samples, others' code, what a tool
/// writes.
#[rustfmt::skip]
const BESIDE: &[&str] = &[
    "sample", "samples", "example", "examples", "bench", "benches", "benchmark", "benchmarks", "vendor", "thirdparty", "third-party",
    "3rdparty", "external", "externals", "extern", "deps", "pods", "carthage", "bower_components", "generated", "__generated__",
];
/// Folders around the code, at the top of a project: its documents, its scripts, what packs and
/// deploys it, what it is tried with.
#[rustfmt::skip]
const AROUND: &[&str] = &[
    "doc", "docs", "documentation", "script", "scripts", "tool", "tools", "hack", "dev", "ci", "contrib", "misc", "packaging", "build",
    "dist", "out", "docker", "deploy", "deployment", "infra", "ops", "nix", "demo", "demos", "playground", "playgrounds", "tutorial",
    "tutorials", "sandbox", "showcase", "storybook",
];
/// Of the folders around the code, those of its tools: a repository's code, when it has no other
/// (a list of links its scripts check and publish).
#[rustfmt::skip]
const TOOLS: &[&str] = &[
    "script", "scripts", "tool", "tools", "hack", "dev", "ci", "contrib", "misc", "packaging", "docker", "deploy", "deployment", "infra",
    "ops", "nix",
];
/// Folders whose JavaScript a browser is sent as it is (libraries, what a build wrote), and of
/// translations, which Qt keeps in `.ts` files.
#[rustfmt::skip]
const SERVED: &[&str] = &[
    "static", "public", "assets", "wwwroot", "webroot", "www", "dist", "locale", "locales", "translation", "translations", "i18n", "l10n",
    "lang", "langs", "languages",
];
/// Languages written together, by the name of the first ([`lang::family`]).
type Family = &'static str;
const JAVASCRIPT: Family = "JavaScript";
const NATIVE: Family = "C++";
/// C's headers, which C++'s and Objective-C's may be named like: counted apart, then with those of
/// the three that has the most sources beside them.
const HEADER: Family = ".h";

/// Fewer files of code than this do not take a folder from the package its manifest names, nor
/// make a block beside another's.
const FEW: usize = 5;

/// The languages whose headers are named `.h`; of two with as many sources, the later here wins.
const WITH_HEADERS: [&str; 4] = ["Objective-C++", "Objective-C", "C++", "C"];
/// The sources of CUDA's kernels: their headers are theirs when no other sources are there.
const CUDA: &str = "Cuda";

/// What an extension two languages share stands for, by the other files of the repository: `.m` is
/// Objective-C's or MATLAB's, `.fs` F#'s or a shader's, `.ts` TypeScript's or a translation of Qt's
/// (`app_de.ts`, an XML file), and the `.h` files of a library of headers only are in the
/// language of the repository's sources.
#[derive(Clone, Copy)]
pub(crate) struct Shared {
    objective_c: bool,
    fsharp: bool,
    qt: bool,
    /// Pkl's projects: elsewhere a `.pkl` file is a pickle of Python's.
    pkl: bool,
    headers: &'static str,
}

impl Shared {
    pub fn new(files: &[String]) -> Self {
        let any = |ends: &[&str]| files.iter().any(|f| ends.iter().any(|e| f.ends_with(e)));
        let mut shared = Self {
            objective_c: any(&[".swift", ".h", ".mm", ".pbxproj"]),
            fsharp: any(&[".fsproj"]),
            qt: any(&[".pro", ".qrc", ".ui"]),
            pkl: files.iter().any(|f| f == "PklProject" || f.ends_with("/PklProject")),
            headers: "C",
        };
        let mut sources: HashMap<&str, usize> = HashMap::new();
        for l in files.iter().filter_map(|f| shared.language(f)).filter(|l| WITH_HEADERS.contains(l) || *l == CUDA) {
            *sources.entry(l).or_default() += 1;
        }
        shared.headers = shared.headers(|l| sources.get(l).copied().unwrap_or(0), false);
        shared
    }

    /// The language of headers beside these sources: of the one there are the most of. With none,
    /// those of CUDA's kernels are CUDA's, a library of headers only (`alone`) is in the
    /// repository's, others are C (a Rust crate's C interface).
    fn headers(self, sources: impl Fn(&str) -> usize, alone: bool) -> &'static str {
        if WITH_HEADERS.iter().all(|l| sources(l) == 0) {
            return if sources(CUDA) > 0 {
                CUDA
            } else if alone {
                self.headers
            } else {
                "C"
            };
        }
        WITH_HEADERS.into_iter().max_by_key(|l| sources(l)).unwrap_or("C")
    }

    fn language(self, path: &str) -> Option<&'static str> {
        match lang::of(path)? {
            "C" if lang::named(path).ends_with(".h") => Some(HEADER),
            "Objective-C" if !self.objective_c => Some("MATLAB"),
            "F#" if !self.fsharp => None,
            "Pkl" if !self.pkl => None,
            "TypeScript" if self.qt && translation(path) => None,
            l => Some(l),
        }
    }
}

/// Whether a `.ts` file is named as a translation is (`app_de.ts`, `app_zh_CN.ts`), or is in a
/// folder of them.
fn translation(path: &str) -> bool {
    #[rustfmt::skip]
    const LANGUAGES: &[&str] = &[
        "ar", "bg", "bn", "ca", "cs", "cy", "da", "de", "el", "en", "eo", "es", "et", "eu", "fa", "fi", "fr", "ga", "gl", "he", "hi", "hr",
        "hu", "hy", "id", "is", "it", "ja", "ka", "kk", "ko", "lt", "lv", "mk", "ms", "nb", "nl", "nn", "no", "pl", "pt", "ro", "ru", "sk",
        "sl", "sq", "sr", "sv", "ta", "th", "tr", "uk", "ur", "uz", "vi", "zh",
    ];
    const FOLDERS: &[&str] = &["locale", "locales", "translation", "translations", "i18n", "lang", "langs", "languages"];
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let Some(stem) = name.strip_suffix(".ts") else { return false };
    let folder = dir.rsplit('/').next().unwrap_or(dir);
    // the language after the name, then perhaps its region: `app_pt_BR`
    let language = |w: &&str| LANGUAGES.contains(w);
    let region = |w: &&str| (2..=4).contains(&w.len()) && w.starts_with(|c: char| c.is_ascii_uppercase());
    let named = match stem.split(['_', '-', '.']).collect::<Vec<_>>().as_slice() {
        [_, .., l, r] if language(l) && region(r) => true,
        [_, .., l] => language(l),
        _ => false,
    };
    named || FOLDERS.iter().any(|n| n.eq_ignore_ascii_case(folder))
}

/// Where a folder is in its project: in its code, beside it, or where only JavaScript is beside it.
#[derive(Clone, Copy, PartialEq)]
enum Place {
    Code,
    Served,
    Beside,
}

/// The place of `folder`, by its path from the top of its project ("" for the top).
fn place(folder: &str) -> Place {
    let is = |names: &[&str], seg: &str| names.iter().any(|n| n.eq_ignore_ascii_case(seg));
    let mut out = Place::Code;
    for (i, seg) in folder.split('/').filter(|s| !s.is_empty()).enumerate() {
        if aside(seg) || (i == 0 && is(AROUND, seg)) {
            return Place::Beside;
        }
        if is(SERVED, seg) || seg.starts_with("dist-") {
            out = Place::Served;
        }
        // the folders below it are a package's name: `com/example/app`
        if matches!(seg, "java" | "kotlin" | "scala" | "groovy") {
            break;
        }
    }
    out
}

/// Whether a folder of this name is beside the code, wherever it is: tests, samples, others'
/// code, a tool's own.
pub(super) fn aside(seg: &str) -> bool {
    of_tests(seg) || BESIDE.iter().any(|n| n.eq_ignore_ascii_case(seg))
}

/// Whether a folder of this name holds tests, or a tool's own files (a hidden one).
fn of_tests(seg: &str) -> bool {
    seg.starts_with('.') || TESTS.iter().any(|n| n.eq_ignore_ascii_case(seg)) || named_for_tests(seg)
}

/// Whether a folder is named for tests: `integration-tests`, `tests.unit`, `Shop.Tests`,
/// `ShopTests`, `androidTest`.
fn named_for_tests(seg: &str) -> bool {
    let is = |w: &str| w.eq_ignore_ascii_case("test") || w.eq_ignore_ascii_case("tests");
    let mut words = seg.split(['-', '_', '.']);
    words.next().is_some_and(is) || words.next_back().is_some_and(is) || ends_as_word(seg, &["Test", "Tests"])
}

/// Whether a name ends with one of these words, after another: `OrderTest`, not `Test`.
fn ends_as_word(name: &str, words: &[&str]) -> bool {
    words.iter().any(|w| name.strip_suffix(w).is_some_and(|s| s.ends_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())))
}

/// Whether a source file is beside the code, by its name: a test, a tool's configuration, what a
/// tool writes.
fn beside(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    let Some((stem, ext)) = low.rsplit_once('.') else { return true };
    let ends = |words: &[&str]| words.iter().any(|w| stem.ends_with(w));
    // a hidden file is a tool's; Kotlin's and Elixir's scripts build the project, or set it up
    if stem.is_empty() || name.starts_with('.') || matches!(ext, "kts" | "exs") {
        return true;
    }
    let test = ends(&["_test", "_tests", "-test", ".test", ".tests", "_spec", "-spec", ".spec", ".e2e", ".cy", ".bench", ".mock"])
        || (ext == "py" && stem.starts_with("test_"))
        || ends_as_word(&name[..stem.len()], &["Test", "Tests", "Spec", "IT"]);
    let written = ends(&[".generated", "_generated", ".gen", ".pb", "_pb2", "_pb2_grpc", ".g", ".gr", ".freezed", ".mocks", ".designer"])
        || stem.starts_with("zz_generated");
    test || written
        || match ext {
            "js" | "cjs" | "mjs" | "jsx" | "ts" | "cts" | "mts" | "tsx" | "coffee" => {
                ends(&[".config", ".conf", ".setup", ".stories", ".story", ".min", ".bundle", ".d"])
                    || matches!(stem, "gulpfile" | "gruntfile" | "jakefile")
                    || stem.starts_with("webpack.")
            }
            "py" => matches!(stem, "setup" | "conftest" | "noxfile" | "fabfile" | "conanfile"),
            "swift" => stem == "package",
            "rb" => stem == "extconf",
            // what builds the project with Nix, or sets up its shell
            "nix" => matches!(stem, "flake" | "shell"),
            _ => false,
        }
}

/// Whether a file of `language`, named `name` in a folder at `place`, is the project's code.
fn is_code(place: Place, language: &'static str, name: &str) -> bool {
    match place {
        Place::Code => !beside(name),
        Place::Served => lang::family(language) != Some(JAVASCRIPT) && !beside(name),
        Place::Beside => false,
    }
}

/// `folder` from `dir`, one above it or itself: "" for itself.
fn from<'a>(dir: &str, folder: &'a str) -> &'a str {
    if dir == "." { folder } else { folder.strip_prefix(dir).unwrap_or("") }
}

/// The languages of a block, the one it is made of first. Of what holds code, those of its own
/// (a linter of C++ written in Python is Python's), its package's before the others; its tests'
/// only when it is made of nothing else; then what comes with any code (pages, scripts). Of the
/// rest, every file's. Prose and data are last; each by its number of files.
pub(crate) fn languages(files: &[&str], b: &Block, shared: Shared) -> Vec<Language> {
    let (mut code, mut others) = (HashMap::new(), HashMap::new());
    let mut declared = 0;
    let mut places: HashMap<&str, Place> = HashMap::new();
    for f in files {
        let Some(l) = shared.language(f) else { continue };
        let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
        let own = !b.kind.is_code()
            || lang::family(l).is_some() && {
                let place = *places.entry(dir).or_insert_with(|| {
                    let root = b.roots.iter().filter(|r| holds(r, f)).max_by_key(|r| depth(r));
                    place(from(root.map_or(".", String::as_str), dir))
                });
                declared += usize::from(place == Place::Code && name.ends_with(".d.ts"));
                is_code(place, l, name)
            };
        *(if own { &mut code } else { &mut others }).entry(l).or_insert(0) += 1;
    }
    for languages in [&mut code, &mut others] {
        let Some(n) = languages.remove(HEADER) else { continue };
        // headers with no other code beside them are a library of headers only
        let alone = !languages.keys().any(|l| lang::family(l).is_some());
        let of = shared.headers(|l| languages.get(l).copied().unwrap_or(0), alone);
        *languages.entry(of).or_insert(0) += n;
    }
    let most = |languages: &HashMap<&'static str, usize>| {
        let mut by: BTreeMap<Family, usize> = BTreeMap::new();
        for (l, n) in languages {
            if let Some(f) = lang::family(l) {
                *by.entry(f).or_default() += n;
            }
        }
        by.into_iter().max_by_key(|(_, n)| *n).map(|(f, _)| f)
    };
    let first = family_of(b.kind).or_else(|| most(&code)).or_else(|| most(&others));
    let is_first = |l: &str| first.is_some() && lang::family(l) == first;
    let tests = !code.keys().any(|l| is_first(l));
    let group = |l: &str| match l {
        _ if lang::is_prose(l) => 3,
        _ if !b.kind.is_code() || is_first(l) => 0,
        _ => 1 + u8::from(lang::family(l).is_none()),
    };
    others.retain(|l, _| lang::family(l).is_none() || (tests && is_first(l)));
    let mut out: Vec<(u8, Language)> =
        code.iter().chain(&others).map(|(name, files)| (group(name), Language { name: name.to_string(), files: *files })).collect();
    // the types of a package written in JavaScript: its own, if not what it is made of
    if declared > 0 && !out.iter().any(|(_, l)| l.name == "TypeScript") {
        out.push((1, Language { name: "TypeScript".to_string(), files: declared }));
    }
    out.sort_by(|(a, x), (b, y)| a.cmp(b).then_with(|| y.files.cmp(&x.files)).then_with(|| x.name.cmp(&y.name)));
    out.into_iter().map(|(_, l)| l).collect()
}

/// The language a block of code is told by, of those it has ([`languages`]): the first, when it
/// makes half of the code or more (of its scripts and its pages, when it has no other).
pub(crate) fn written_in(languages: &[Language]) -> Option<&str> {
    let coded = |l: &Language| lang::family(&l.name).is_some();
    let any = languages.iter().any(coded);
    let counts = |l: &&Language| if any { coded(l) } else { !lang::is_prose(&l.name) };
    let all: usize = languages.iter().filter(counts).map(|l| l.files).sum();
    languages.first().filter(counts).filter(|l| l.files * 2 >= all).map(|l| l.name.as_str())
}

/// A folder's code by family: its files', and those of the folders in it.
#[derive(Default)]
struct Folder {
    files: BTreeMap<Family, usize>,
    folders: BTreeMap<String, Folder>,
}

impl Folder {
    fn of(&self, family: Family) -> usize {
        self.files.get(family).copied().unwrap_or(0)
    }

    fn total(&self) -> usize {
        self.files.values().sum()
    }

    /// The files of `family` in the folder itself, not in the folders in it.
    fn own_files(&self, family: Family) -> usize {
        self.of(family) - self.folders.values().map(|f| f.of(family)).sum::<usize>()
    }

    /// The folder at this path, from this one.
    fn get(&self, path: &str) -> Option<&Folder> {
        path.split('/').filter(|s| !s.is_empty()).try_fold(self, |f, name| f.folders.get(name))
    }

    fn add(&mut self, path: &str, family: Family, n: usize) {
        *self.files.entry(family).or_default() += n;
        if let Some((first, rest)) = path.split_once('/').or_else(|| (!path.is_empty()).then_some((path, ""))) {
            self.folders.entry(first.to_string()).or_default().add(rest, family, n);
        }
    }
}

/// A folder whose code is told apart: a package's, a service's (an image is built in it), or the
/// repository's top.
struct Home {
    dir: String,
    /// The packages whose manifest it holds, by their place among the drafts.
    packages: Vec<usize>,
    code: Folder,
    /// The files beside its code (its tests, its scripts), by family.
    beside: HashMap<Family, usize>,
}

impl Home {
    fn at(dir: &str) -> Self {
        Self { dir: dir.to_string(), packages: Vec::new(), code: Folder::default(), beside: HashMap::new() }
    }
}

/// The code of a repository, by the folders it is told apart in.
struct Homes {
    all: Vec<Home>,
    /// Their files of code together.
    total: usize,
    /// Whether the top is another block's (a Terraform module, a chart): the code no package holds
    /// is then around it.
    top_taken: bool,
}

/// Each folder that holds a home, or another block (a chart, the migrations): none.
type At = HashMap<String, Option<usize>>;

impl Homes {
    fn new(cx: &Ctx) -> Self {
        let mut all = vec![Home::at(".")];
        let mut at: At = HashMap::from([(".".to_string(), Some(0))]);
        for d in cx.drafts.iter().filter(|d| !d.is_package() && !matches!(d.kind, Kind::Docker | Kind::Service)) {
            at.extend(d.roots.iter().map(|r| (r.clone(), None)));
        }
        let top_taken = at["."].is_none();
        for (i, d) in cx.drafts.iter().enumerate().filter(|(_, d)| d.is_package()) {
            for root in &d.roots {
                let home = match at.get(root) {
                    Some(Some(home)) => *home,
                    _ if root == "." => 0,
                    _ => {
                        all.push(Home::at(root));
                        all.len() - 1
                    }
                };
                at.insert(root.clone(), Some(home));
                all[home].packages.push(i);
            }
        }
        // a folder an image is built in, that no package holds: a service with no manifest read here
        let services = all.len();
        for f in cx.files.iter().filter(|f| matches!(file_name(f), "Dockerfile" | "Containerfile")) {
            let dir = telling(&dir_of(f));
            if dir != "." && place(&dir) == Place::Code && climb(&at, &dir).0 == "." {
                at.insert(dir.clone(), Some(all.len()));
                all.push(Home::at(&dir));
            }
        }
        let mut code = count(cx, &at, &mut all);
        // no code of its own (beside its tests), and nothing else tells what it is: the folders of
        // its tools with enough code hold it
        let own: usize = code.iter().filter(|(_, dir, _, _)| !dir.split('/').any(aside)).map(|(.., n)| n).sum();
        let tools = if own < FEW && !top_taken && !told(cx) { tools(cx, &at) } else { Vec::new() };
        if !tools.is_empty() {
            at.extend(tools.into_iter().map(|dir| (dir, Some(0))));
            all.iter_mut().for_each(|h| h.beside.clear());
            code = count(cx, &at, &mut all);
        }
        let mut files = vec![0; all.len()];
        for (home, _, _, n) in &code {
            files[*home] += n;
        }
        // one file beside a Dockerfile is no service: it is with the rest
        let none = |home: usize| home >= services && files[home] < 2;
        for (home, dir, family, n) in code {
            let home = if !none(home) {
                home
            } else if top_taken {
                continue;
            } else {
                0
            };
            let path = from(&all[home].dir, dir).trim_start_matches('/').to_string();
            all[home].code.add(&path, family, n);
        }
        let all: Vec<Home> = all.into_iter().enumerate().filter(|(i, _)| !none(*i)).map(|(_, h)| h).collect();
        let total = all.iter().map(|h| h.code.total()).sum();
        Self { all, total, top_taken }
    }

    /// The code of the homes in the folders under `dir`.
    fn under(&self, dir: &str) -> usize {
        self.all.iter().filter(|h| h.dir != dir && holds(dir, &h.dir)).map(|h| h.code.total()).sum()
    }

    /// The folders `family` has to itself in a home: the highest where two files of code in three
    /// are its, the homes under them holding next to nothing beside it; or the one in there where
    /// nearly all of them are (`app/javascript`, not `app`). None unless a few of them (the ones
    /// with a tenth of its code) hold nearly all of it.
    fn own(&self, home: &Home, family: Family) -> Vec<String> {
        fn walk(homes: &Homes, folder: &Folder, path: &str, family: Family, all: usize, out: &mut Vec<(usize, String)>) {
            for (name, f) in &folder.folders {
                let n = f.of(family);
                if n == 0 || n * 10 < all {
                    continue;
                }
                let path = join(path, name);
                let nearly_all = |(name, f): (&String, &Folder)| !PLAIN_NAMES.contains(&name.as_str()) && f.of(family) * 10 >= n * 9;
                let closer = n * 10 < f.total() * 9 && f.folders.iter().any(nearly_all);
                if n * 3 >= f.total() * 2 && homes.under(&path) * 10 <= n && !closer {
                    out.push((n, path));
                } else {
                    walk(homes, f, &path, family, all, out);
                }
            }
        }
        let all = home.code.of(family);
        let mut out = Vec::new();
        walk(self, &home.code, &home.dir, family, all, &mut out);
        if out.len() > 3 || out.iter().map(|(n, _)| n).sum::<usize>() * 10 < all * 9 {
            return Vec::new();
        }
        out.sort_by(|(a, x), (b, y)| b.cmp(a).then_with(|| x.cmp(y)));
        out.into_iter().map(|(_, dir)| dir).collect()
    }
}

/// The nearest folder above `dir`, or itself, that is a home or another block's.
fn climb<'a>(at: &At, dir: &'a str) -> (&'a str, Option<usize>) {
    above(dir).find_map(|d| at.get(d).map(|home| (d, *home))).unwrap_or((".", None))
}

/// Whether a block tells what a repository is: not its CI, its documents, its images, the root of
/// a workspace.
fn tells(d: &Draft) -> bool {
    !matches!(d.kind, Kind::Ci | Kind::Docs | Kind::Docker | Kind::Service) && !d.gathers
}

/// Whether a block other than its tests' and samples' tells what a repository is.
fn told(cx: &Ctx) -> bool {
    let aside = |r: &String| r != "." && r.split('/').any(aside);
    cx.drafts.iter().any(|d| tells(d) && !d.roots.iter().all(aside))
}

/// The folders of tools at the top of a repository (`scripts`) that are no other block's, and hold
/// enough code to be one.
fn tools(cx: &Ctx, at: &At) -> Vec<String> {
    let shared = Shared::new(cx.files);
    let mut code: BTreeMap<&str, usize> = BTreeMap::new();
    for f in cx.files {
        let Some((top, rest)) = f.split_once('/') else { continue };
        let (dir, name) = rest.rsplit_once('/').unwrap_or(("", rest));
        let coded = || shared.language(f).is_some_and(|l| lang::family(l).is_some() && is_code(place(dir), l, name));
        if TOOLS.iter().any(|t| t.eq_ignore_ascii_case(top)) && !at.contains_key(top) && coded() {
            *code.entry(top).or_default() += 1;
        }
    }
    code.into_iter().filter(|(_, n)| *n >= FEW).map(|(dir, _)| dir.to_string()).collect()
}

/// The files of code of each home, by folder and family; those beside it are counted on the homes.
fn count<'a>(cx: &Ctx<'a>, at: &At, homes: &mut [Home]) -> Vec<(usize, &'a str, Family, usize)> {
    let shared = Shared::new(cx.files);
    let mut folders: HashMap<&str, (Option<usize>, Place)> = HashMap::new();
    let mut code: HashMap<(usize, &str, Family), usize> = HashMap::new();
    for f in cx.files {
        let Some(l) = shared.language(f) else { continue };
        let Some(family) = lang::family(l) else { continue };
        let (dir, name) = f.rsplit_once('/').unwrap_or(("", f));
        let (home, place) = *folders.entry(dir).or_insert_with(|| {
            let (top, home) = climb(at, if dir.is_empty() { "." } else { dir });
            (home, place(from(top, dir)))
        });
        let Some(home) = home else { continue };
        if is_code(place, l, name) {
            *code.entry((home, dir, family)).or_default() += 1;
        } else {
            *homes[home].beside.entry(family).or_default() += 1;
        }
    }
    // the headers go with the sources there are the most of in their home
    let mut sources: HashMap<(usize, Family), usize> = HashMap::new();
    for ((home, _, family), n) in &code {
        *sources.entry((*home, family)).or_default() += n;
    }
    let of = |home: usize, family: Family| sources.get(&(home, family)).copied().unwrap_or(0);
    code.into_iter()
        .map(|((home, dir, family), n)| {
            let family = match family {
                HEADER if of(home, "Swift") > of(home, NATIVE) => "Swift",
                HEADER => NATIVE,
                f => f,
            };
            (home, dir, family, n)
        })
        .collect()
}

/// The family of languages of a package.
fn family_of(k: Kind) -> Option<Family> {
    match k {
        Kind::Rust => Some("Rust"),
        Kind::Node => Some(JAVASCRIPT),
        Kind::Python => Some("Python"),
        Kind::Go => Some("Go"),
        _ => None,
    }
}

/// What becomes of the packages found, and the blocks of the code that has none.
#[derive(Default)]
struct Settled {
    /// A package, and the folders it keeps.
    roots: Vec<(usize, Vec<String>)>,
    /// A package that is part of its folder's block, by its key.
    parts: Vec<(usize, String)>,
    /// A package that is none: it gathers others, or holds their tools.
    gone: Vec<usize>,
    found: Vec<Draft>,
}

/// Gives each folder to the language that fills it, once every block is found.
pub(super) fn settle(cx: &mut Ctx) {
    let homes = Homes::new(cx);
    let mut out = Settled::default();
    for home in &homes.all {
        settle_home(cx, &homes, home, &mut out);
    }
    if homes.total == 0 && !homes.top_taken {
        out.found.extend(of_anything(cx, &out.gone));
    }
    out.apply(cx);
}

fn settle_home(cx: &Ctx, homes: &Homes, home: &Home, out: &mut Settled) {
    let top = home.dir == ".";
    let of = |f: Family| home.code.of(f);
    let family = |p: usize| family_of(cx.drafts[p].kind).or(cx.drafts[p].family).unwrap_or_default();
    // a workspace's root only gathers packages, unless a fifth of the code in its folder is its own
    let whole = home.code.total() + homes.under(&home.dir);
    let (gathers, packages): (Vec<usize>, Vec<usize>) = home.packages.iter().partition(|p| {
        let own = of(family(**p));
        cx.drafts[**p].gathers && (own == 0 || own * 5 < whole)
    });
    // the top's package that holds the tools of what is in the folders
    let only_tools = |p: usize| {
        let beside = home.beside.get(family(p)).copied().unwrap_or(0);
        top && homes.total > 0 && of(family(p)) == 0 && beside * 5 < homes.total && !cx.drafts[p].published
    };

    let package = |f: Family| packages.iter().copied().find(|p| family(*p) == f);
    // C in the folder of a package is compiled with it (a `-sys` crate, a Python extension, what a
    // binding.gyp says), unless it is most of what the repository is, or a build of C's own is there
    // (ReAgent's serving platform, beside the setup.py of its client)
    let native = packages.iter().any(|p| family(*p) == NATIVE);
    let compiles = !native
        && packages.iter().any(|p| {
            let n = of(family(*p));
            let built = cx.drafts[*p].kind != Kind::Node || cx.exists(&join(&home.dir, "binding.gyp"));
            n > 0 && built && (!top || of(NATIVE) <= n * 4)
        });
    let mut families: Vec<(Family, usize)> = home
        .code
        .files
        .iter()
        .map(|(f, n)| (*f, *n))
        // the few files beside a workspace's packages are none's
        .filter(|(f, _)| !gathers.iter().any(|p| family(*p) == *f) && !(compiles && *f == NATIVE))
        .collect();
    out.gone.extend(gathers.iter().copied());
    let rank = |f: Family| package(f).map_or(u8::MAX, |p| crate::order(cx.drafts[p].kind));
    families.sort_by_key(|(f, n)| (std::cmp::Reverse(*n), rank(f)));
    let here: usize = families.iter().map(|(_, n)| n).sum();
    // a manifest with nothing of its language around it but itself (a recipe's setup.py, a project
    // of Visual C++ that compiles the sources of another folder, a port of vcpkg's) is no part: what
    // it builds is elsewhere, or nowhere. Not npm's (a package of styles, icons or data is one), nor
    // a module of Java's or .NET's: its code may be written by its build (from YANG, protobuf),
    // linked from another folder (MvvmCross's platforms), or its resources (Android's strings)
    let stray = |p: usize| {
        let d = &cx.drafts[p];
        let manifests = d.manifests.iter().filter(|m| lang::of(m).and_then(lang::family) == Some(family(p))).count();
        let kind = matches!(d.kind, Kind::Python | Kind::Rust | Kind::Go) || d.family == Some(NATIVE);
        !top && kind && home.beside.get(family(p)).copied().unwrap_or(0) <= manifests
    };
    let Some((first, most)) = families.first().copied() else {
        out.gone.extend(packages.into_iter().filter(|p| only_tools(*p) || stray(*p)));
        return;
    };
    if families.len() == 1 && packages.len() == 1 && package(first).is_some() {
        return;
    }
    let own: HashMap<Family, Vec<String>> = families.iter().map(|(f, _)| (*f, homes.own(home, f))).collect();
    let apart = |f: Family| !own[f].is_empty() && !own[f].iter().any(|d| PLAIN_NAMES.contains(&file_name(d)));

    // whose the folder is: the language with the most code in it; but when that one has folders to
    // itself (`app/javascript`), the one written around them (Ruby), if there is enough of it. Not
    // Nix: beside another language's code, it builds it
    let around = families[1..].iter().filter(|(f, _)| *f != "Nix").find(|(f, n)| {
        let enough = match (package(f), package(first)) {
            (Some(_), _) => n * 10 >= here,
            (None, Some(_)) => n * 2 >= most,
            (None, None) => n * 3 >= here,
        };
        enough && !apart(f)
    });
    let (owner, n) = around.filter(|_| apart(first)).copied().unwrap_or((first, most));

    // the others': a package keeps the folders its language has to itself; code with no package has
    // a block in each, and is no detail
    let kept = |f: Family, n: usize| match package(f) {
        Some(_) => n >= FEW || n * 10 >= here,
        None => n >= FEW && n * 10 >= here && apart(f),
    };
    // the folders of each language that makes a block, the folder's own included
    let claimed: Vec<(Family, &str)> =
        families.iter().filter(|(f, n)| *f == owner || kept(f, *n)).flat_map(|(f, _)| own[f].iter().map(|d| (*f, d.as_str()))).collect();
    // another language's folder in the sources of one (`src/main/kotlin` in a folder of C++) is part of it
    let within = |f: Family, dir: &str| {
        claimed
            .iter()
            .any(|(g, c)| *g != f && dir.len() > c.len() && holds(c, dir) && dir[c.len()..].split('/').any(|s| PLAIN_NAMES.contains(&s)))
    };
    let mut others = Vec::new();
    let found = out.found.len();
    for (f, _) in families.iter().copied().filter(|(f, n)| *f != owner && kept(f, *n)) {
        match (package(f), &own[f][..]) {
            (Some(p), dirs @ [_, ..]) => {
                out.roots.push((p, dirs.iter().chain(&cx.drafts[p].manifests).cloned().collect()));
                others.push(p);
            }
            (None, dirs) => {
                let files = |dir: &str| home.code.get(from(&home.dir, dir)).map_or(0, |d| d.of(f));
                out.found.extend(dirs.iter().filter(|d| files(d) >= FEW && !within(f, d)).map(|d| block(cx, d)));
            }
            _ => {}
        }
    }
    let alone = homes.total == home.code.total() && others.is_empty() && out.found.len() == found;

    // the folder's own block: its package, else one for its code
    let key = match package(owner) {
        Some(p) => Some(cx.drafts[p].key.clone()),
        None => {
            let root = if top {
                top_folder(cx, homes, n, &own[owner], home.code.own_files(owner), alone)
            } else {
                // too little code to say that the manifest is wrong, or to be more than the few
                // files beside the packages a folder gathers (Azure's scripts in `sdk/attestation`);
                // a folder an image is built in has no package
                (home.packages.is_empty() || n >= FEW).then(|| home.dir.clone())
            };
            root.and_then(|root| {
                let d = block(cx, &root);
                let key = (root == home.dir).then(|| d.key.clone());
                out.found.push(d);
                key
            })
        }
    };
    for p in packages.into_iter().filter(|p| family(*p) != owner && !others.contains(p)) {
        match &key {
            Some(key) => out.parts.push((p, key.clone())),
            None if only_tools(p) => out.gone.push(p),
            None => {}
        }
    }
}

/// The folder of the block for the `n` files of code at the top of a repository that no package
/// holds, `own` being those they have to themselves, `at_top` how many are in the top folder
/// itself, `alone` that no other code is there: none when they are a detail of it.
fn top_folder(cx: &Ctx, homes: &Homes, n: usize, own: &[String], at_top: usize, alone: bool) -> Option<String> {
    // a few scripts in a set of data (not that of their tests, nor the tools' files), or beside
    // more pages than them
    let rest = || cx.files.iter().filter(|f| !f.rsplit_once('/').is_some_and(|(dir, _)| dir.split('/').any(of_tests))).count();
    let pages = || cx.files.iter().filter(|f| lang::of(f) == Some("HTML")).count();
    if n < 2 * FEW && n * 50 < rest() || n < FEW && pages() > n {
        return None;
    }
    let whole = n * 5 >= homes.total;
    match own {
        _ if alone => Some(".".to_string()),
        // `src`, when it is most of what there is
        [dir] if (dir == "app" || PLAIN_NAMES.contains(&dir.as_str())) && n * 3 >= homes.total * 2 => Some(".".to_string()),
        // the code at the top goes with its folder (`turbobench.c` beside `EC/`)
        [_] if at_top > 0 && whole => Some(".".to_string()),
        [dir] => (n >= FEW || whole).then(|| dir.clone()),
        _ => whole.then(|| ".".to_string()),
    }
}

/// The block of the code in `dir`, named after it.
fn block(cx: &Ctx, dir: &str) -> Draft {
    let mut d = Draft::new(format!("code:{dir}"), &cx.name_of(dir), Kind::Code);
    d.roots.push(dir.to_string());
    d
}

/// A repository with no code but scripts, pages, samples or tests: what it is made of, when that is
/// a part of it to tell, and nothing else tells what it is.
fn of_anything(cx: &Ctx, gone: &[usize]) -> Option<Draft> {
    if cx.drafts.iter().enumerate().any(|(i, d)| tells(d) && !gone.contains(&i)) {
        return None;
    }
    let shared = Shared::new(cx.files);
    let mut files: BTreeMap<Family, usize> = BTreeMap::new();
    for f in cx.files.iter().filter(|f| !f.split('/').any(|s| s.starts_with('.'))) {
        if let Some(family) = shared.language(f).and_then(|l| lang::family(l).or_else(|| lang::plain(l))) {
            *files.entry(family).or_default() += 1;
        }
    }
    // pages around a script are not told by it, nor it by them
    let (first, most) = files.iter().max_by_key(|(_, n)| **n).map(|(f, n)| (*f, *n))?;
    let mixed = lang::family(first).is_none() && files.keys().any(|f| lang::family(f).is_some());
    (!mixed && most >= 3 && most * 5 >= cx.files.len()).then(|| block(cx, "."))
}

impl Settled {
    fn apply(self, cx: &mut Ctx) {
        for (i, roots) in self.roots {
            let d = &mut cx.drafts[i];
            // a manifest at the top says what the repository is, not the folders its package keeps
            if d.manifests.iter().any(|m| !m.contains('/')) {
                d.description = None;
            }
            d.roots = roots;
        }
        let parts: HashMap<usize, String> = self.parts.into_iter().collect();
        let gone: HashSet<usize> = self.gone.into_iter().collect();
        for (i, d) in std::mem::take(&mut cx.drafts).into_iter().enumerate() {
            match parts.get(&i) {
                Some(key) => cx.parts.push((d, key.clone())),
                None if gone.contains(&i) => {}
                None => cx.drafts.push(d),
            }
        }
        cx.drafts.extend(self.found);
        for (part, key) in &cx.parts {
            if let Some(d) = cx.drafts.iter_mut().find(|d| d.key == *key) {
                d.manifests.extend(part.manifests.iter().cloned());
            }
        }
        // named as the whole, a block beside the one at the top is named after its folder
        let short = |name: &str| slug(name.rsplit('/').next().unwrap_or(name));
        let at_top = |d: &Draft| d.roots.iter().any(|r| r == ".");
        let Some(top) = cx.drafts.iter().find(|d| d.kind.is_code() && at_top(d)) else { return };
        let whole = [short(&top.name), slug(&cx.folder_name("."))];
        let of_folder = |dir: &str| {
            let name = cx.name_of(dir);
            if whole.contains(&slug(&name)) { file_name(dir).to_string() } else { name }
        };
        // a folder named as the whole too tells nothing more: the name stays as its manifest has it
        let named: Vec<(usize, String)> = (cx.drafts.iter().enumerate())
            .filter(|(_, d)| d.kind.is_code() && !at_top(d) && whole.contains(&short(&d.name)))
            .filter_map(|(i, d)| Some((i, of_folder(d.roots.first()?))))
            .filter(|(i, name)| slug(name) != short(&cx.drafts[*i].name))
            .collect();
        for (i, name) in named {
            cx.drafts[i].name = name;
        }
    }
}
