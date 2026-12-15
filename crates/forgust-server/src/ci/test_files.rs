//! Where the tests of a JUnit report are written, so the Smart View can tell a block's tests: a
//! test belongs to the block of its file, and its file is read from what the report already
//! writes, nothing to configure:
//! - cargo-nextest (`<testsuites name="nextest-run">`): the binary `crate[::binary]` stands for the
//!   folder of the crate of that name (its `Cargo.toml`);
//! - pytest (`<testsuite name="pytest">`): the dotted classname is the module's path
//!   (`tests.test_cart.TestCart` is `tests/test_cart.py`); it wins over a `file`, which names where
//!   an inherited test's function is written rather than the module that runs it;
//! - a path written as one: the case's `file`, else its suite's, else a classname or suite name
//!   that is a path (vitest, Playwright);
//! - Go: an import path stands for its package's folder, by the `go.mod` of its module.
//!
//! A name stands for a file only when exactly one file of the commit ends with it (whole path
//! segments; a file at the root has no priority), else the one the folder the job writes its
//! report in, or one of that folder's parents, holds at that name: the real file is among those
//! that end with the name, so the only one is it. Nothing found: the test is in no block.

use std::collections::{BTreeMap, HashMap, HashSet};

use forgust_db::ci::{Build, TestFileCount};
use forgust_storage::EntryKind;

use super::coverage::{ends_with_path, is_absolute, normalize};
use super::reports::TestSummary;
use crate::state::AppState;

/// The files of a commit listed to find tests' files in, at most.
const MAX_REPO_PATHS: usize = 500_000;
/// The go.mod and Cargo.toml files read, at most each, and the bytes read of each.
const MAX_MANIFESTS: usize = 500;
const MAX_MANIFEST_BYTES: usize = 256 << 10;
/// The deepest a pytest module is looked for in its dotted classname.
const MAX_MODULE_DEPTH: usize = 32;

/// What a report says of where a test case is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Hash)]
pub struct Locator {
    /// The name of the report's first element: `nextest-run` for cargo-nextest.
    pub run: String,
    /// The name of the case's suite: `pytest` for pytest.
    pub suite: String,
    pub classname: String,
    /// The case's `file`.
    pub file: String,
    /// The `file` of its nearest suite with one.
    pub suite_file: String,
}

/// The repository's files at a pipeline's commit, to find tests' files in.
pub struct TestFiles {
    paths: HashSet<String>,
    /// File name → the files of that name.
    by_name: HashMap<String, Vec<String>>,
    /// `/group/project/`: the runner checks out into a folder ending with the project's path.
    marker: Option<String>,
    /// The folders holding a Go test file.
    go_tests: HashSet<String>,
    /// Each Go module's path and the folder of its go.mod.
    go_modules: Vec<(String, String)>,
    /// Crate name → the folders of the Cargo.toml naming it.
    crates: HashMap<String, Vec<String>>,
}

/// What a name finds among the files.
enum Found {
    One(String),
    Several,
    None,
}

/// A file's name, the last segment of its path.
fn file_name(p: &str) -> &str {
    p.rsplit('/').next().unwrap_or(p)
}

/// A file's folder ("" at the root).
fn folder(p: &str) -> &str {
    p.rsplit_once('/').map(|(f, _)| f).unwrap_or("")
}

/// The folder a test is in, written as a path: the root's is ".".
fn as_path(folder: &str) -> String {
    if folder.is_empty() { ".".into() } else { folder.to_string() }
}

const SOURCE_EXTENSIONS: &[&str] = &[
    "py", "rb", "php", "phpt", "js", "jsx", "ts", "tsx", "mjs", "cjs", "mts", "cts", "vue", "svelte", "go", "rs", "java", "kt", "scala",
    "groovy", "cs", "swift", "dart", "ex", "exs", "c", "cc", "cpp", "h", "hpp", "lua", "pl", "sh", "bats", "feature", "robot",
];

/// A Go import path: a host with a dot, then a path (`gitlab.com/acme/shop/orders`).
fn is_import_path(s: &str) -> bool {
    let Some((host, rest)) = s.split_once('/') else { return false };
    let Some((_, tld)) = host.rsplit_once('.') else { return false };
    tld.len() >= 2
        && tld.bytes().all(|c| c.is_ascii_lowercase())
        && host.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'.' || c == b'-')
        && !rest.is_empty()
        && rest.split('/').all(|seg| !seg.is_empty() && seg.chars().all(|c| c.is_alphanumeric() || "_.~+-".contains(c)))
}

/// A classname or suite name written as a path: a `/`, or a source file's extension, no space.
fn looks_like_path(s: &str) -> bool {
    let s = s.trim();
    !s.is_empty()
        && !s.contains(' ')
        && !is_import_path(s)
        && (s.contains('/') || s.rsplit_once('.').is_some_and(|(_, ext)| SOURCE_EXTENSIONS.contains(&ext)))
}

fn is_identifier(s: &str) -> bool {
    s.chars().next().is_some_and(|c| c.is_alphabetic() || c == '_') && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

impl TestFiles {
    pub fn new(paths: Vec<String>, project_path: &str) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        let mut go_tests = HashSet::new();
        for p in &paths {
            by_name.entry(file_name(p).to_string()).or_default().push(p.clone());
            if p.ends_with("_test.go") {
                go_tests.insert(folder(p).to_string());
            }
        }
        let project_path = project_path.trim_matches('/');
        TestFiles {
            paths: paths.into_iter().collect(),
            by_name,
            marker: (!project_path.is_empty()).then(|| format!("/{project_path}/")),
            go_tests,
            go_modules: Vec::new(),
            crates: HashMap::new(),
        }
    }

    /// The files of this name: the go.mod files to read (`add_go_module`) when a report names Go
    /// packages, the Cargo.toml manifests (`add_crate`) when a report is cargo-nextest's.
    pub fn named(&self, name: &str) -> &[String] {
        self.by_name.get(name).map_or(&[], Vec::as_slice)
    }

    pub fn add_go_module(&mut self, go_mod: &str, text: &str) {
        let module =
            text.lines().find_map(|l| l.trim().strip_prefix("module")?.split("//").next().map(|m| m.trim().trim_matches('"').to_string()));
        if let Some(m) = module.filter(|m| !m.is_empty()) {
            self.go_modules.push((m, folder(go_mod).to_string()));
        }
    }

    pub fn add_crate(&mut self, manifest: &str, text: &str) {
        let Ok(t) = text.parse::<toml::Table>() else { return };
        if let Some(name) = t.get("package").and_then(|p| p.get("name")).and_then(|n| n.as_str()) {
            self.crates.entry(name.to_string()).or_default().push(folder(manifest).to_string());
        }
    }

    /// The file of the commit a name stands for (see the module's doc).
    fn find(&self, name: &str, folders: &[String]) -> Found {
        let n = normalize(name.trim());
        let Some(same) = self.by_name.get(file_name(&n)) else { return Found::None };
        if is_absolute(&n) {
            if let Some(m) = &self.marker
                && let Some(at) = n.rfind(m.as_str())
                && self.paths.contains(&n[at + m.len()..])
            {
                return Found::One(n[at + m.len()..].to_string());
            }
            // the longest file it ends with: the runner's folders are in front of its path
            let mut held: Vec<&String> = same.iter().filter(|p| ends_with_path(&n, p)).collect();
            held.sort_by_key(|p| std::cmp::Reverse(p.len()));
            return match held.as_slice() {
                [] => Found::None,
                [one] => Found::One(one.to_string()),
                [a, b, ..] if a.len() > b.len() => Found::One(a.to_string()),
                _ => Found::Several,
            };
        }
        let held: Vec<&String> = same.iter().filter(|p| ends_with_path(p, &n)).collect();
        match held.as_slice() {
            [] => Found::None,
            [one] => Found::One(one.to_string()),
            _ => {
                // the one the report's folder, or the deepest of its parents, holds at that name
                for f in folders {
                    let mut f = normalize(f);
                    while !f.is_empty() && !is_absolute(&f) {
                        let joined = format!("{f}/{n}");
                        if held.iter().any(|p| **p == joined) {
                            return Found::One(joined);
                        }
                        f = folder(&f).to_string();
                    }
                }
                Found::Several
            }
        }
    }

    /// pytest's dotted classname as its module's file: the longest `a/b/c.py` it can be, while
    /// one file is it (several at one length: none, rather than a shorter guess).
    fn pytest_module(&self, classname: &str, folders: &[String]) -> Option<String> {
        let c = classname.split('[').next().unwrap_or(classname);
        let parts: Vec<&str> = c.split('.').collect();
        if !parts.iter().all(|p| is_identifier(p)) {
            return None;
        }
        for k in (1..=parts.len().min(MAX_MODULE_DEPTH)).rev() {
            match self.find(&format!("{}.py", parts[..k].join("/")), folders) {
                Found::One(p) => return Some(p),
                Found::Several => return None,
                Found::None => {}
            }
        }
        None
    }

    /// A Go package's folder: its module's go.mod (the longest module path it starts with), then
    /// the rest of the path, a folder holding a test file.
    fn go_folder(&self, import_path: &str) -> Option<String> {
        let (module, at) = self
            .go_modules
            .iter()
            .filter(|(m, _)| import_path == m || import_path.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with('/')))
            .max_by_key(|(m, _)| m.len())?;
        let rest = import_path[module.len()..].trim_matches('/');
        let f = match (at.is_empty(), rest.is_empty()) {
            (true, _) => rest.to_string(),
            (false, true) => at.clone(),
            (false, false) => format!("{at}/{rest}"),
        };
        self.go_tests.contains(&f).then(|| as_path(&f))
    }

    /// A cargo-nextest binary (`crate`, `crate::binary`, `crate::bin/name`): the folder of the
    /// one crate of that name.
    fn crate_folder(&self, binary: &str) -> Option<String> {
        let name = binary.split("::").next()?;
        match self.crates.get(name).map(Vec::as_slice) {
            Some([one]) => Some(as_path(one)),
            _ => None,
        }
    }

    /// The file (or a package's or crate's folder) a test case is in, if the report tells it.
    pub fn place(&self, l: &Locator, folders: &[String]) -> Option<String> {
        if l.run == "nextest-run"
            && let Some(f) = self.crate_folder(if l.suite.is_empty() { &l.classname } else { &l.suite })
        {
            return Some(f);
        }
        if l.suite == "pytest"
            && let Some(p) = self.pytest_module(&l.classname, folders)
        {
            return Some(p);
        }
        for f in [&l.file, &l.suite_file] {
            if !f.trim().is_empty()
                && let Found::One(p) = self.find(f, folders)
            {
                return Some(p);
            }
        }
        for v in [&l.classname, &l.suite] {
            if looks_like_path(v)
                && let Found::One(p) = self.find(v, folders)
            {
                return Some(p);
            }
        }
        [&l.classname, &l.suite].into_iter().filter(|v| is_import_path(v)).find_map(|v| self.go_folder(v))
    }
}

impl Locator {
    /// Without a suite or classname [`TestFiles::place`] does not read (Jest's classname is the
    /// test's title): each case would be a place of its own.
    pub fn trimmed(mut self) -> Self {
        let reads = |v: &str| looks_like_path(v) || is_import_path(v);
        if !((self.run == "nextest-run" && self.suite.is_empty()) || self.suite == "pytest" || reads(&self.classname)) {
            self.classname.clear();
        }
        if !(self.run == "nextest-run" || self.suite == "pytest" || reads(&self.suite)) {
            self.suite.clear();
        }
        self
    }

    /// Whether it may tell a file: else the commit's files need not be listed.
    fn tells(&self) -> bool {
        self.run == "nextest-run"
            || self.suite == "pytest"
            || !self.file.trim().is_empty()
            || !self.suite_file.trim().is_empty()
            || [&self.classname, &self.suite].iter().any(|v| looks_like_path(v) || is_import_path(v))
    }
}

/// A report's tests by the file they are in, how many it does not tell the file of, and the
/// file of each failure it keeps (in its order).
#[derive(Debug, Default, PartialEq)]
pub struct Placed {
    pub files: Vec<TestFileCount>,
    pub unplaced: i32,
    pub failures: Vec<Option<String>>,
}

/// Where the tests of a job's report are, in the files of its pipeline's commit. A commit that
/// cannot be listed leaves them all in no file (the report itself is still kept).
pub async fn place_report(state: &AppState, b: &Build, s: &TestSummary) -> anyhow::Result<Placed> {
    let mut placed = Placed { unplaced: s.total, failures: vec![None; s.failures.len()], ..Placed::default() };
    if !s.located.keys().any(Locator::tells) {
        return Ok(placed);
    }
    let Some(pl) = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await? else { return Ok(placed) };
    let Some(project) = forgust_db::projects::find(&state.db, b.project_id).await? else { return Ok(placed) };
    let paths = match state.storage.list_paths(b.project_id, &pl.sha, MAX_REPO_PATHS).await {
        Ok((paths, false)) => paths,
        // a file left out of the list would make another of its name taken for it
        Ok((_, true)) => {
            tracing::info!(build_id = b.id, "tests not placed: the commit holds more files than are listed");
            return Ok(placed);
        }
        Err(e) => {
            tracing::warn!(build_id = b.id, error = %e, "tests not placed: the commit's files not listed");
            return Ok(placed);
        }
    };
    let mut files = TestFiles::new(paths, &project.full_path);
    let named = |f: fn(&Locator) -> bool| s.located.keys().any(f);
    let mut manifests = Vec::new();
    if named(|l| is_import_path(&l.classname) || is_import_path(&l.suite)) {
        manifests.extend(own_manifests(&files, "go.mod").cloned());
    }
    if named(|l| l.run == "nextest-run") {
        manifests.extend(own_manifests(&files, "Cargo.toml").cloned());
    }
    for m in manifests {
        let Ok(blob) = state.storage.blob(b.project_id, &pl.sha, &m, MAX_MANIFEST_BYTES).await else { continue };
        if !matches!(blob.kind, EntryKind::Blob | EntryKind::Executable) || blob.truncated {
            continue;
        }
        let text = String::from_utf8_lossy(&blob.data);
        if m.ends_with("go.mod") {
            files.add_go_module(&m, &text);
        } else {
            files.add_crate(&m, &text);
        }
    }
    let folders = report_folders(&b.spec);
    let mut by: BTreeMap<String, TestFileCount> = BTreeMap::new();
    for (l, t) in &s.located {
        let Some(path) = files.place(l, &folders) else { continue };
        let f = by.entry(path.clone()).or_insert_with(|| TestFileCount { path, total: 0, failed: 0, skipped: 0 });
        f.total += t.total;
        f.failed += t.failed;
        f.skipped += t.skipped;
        placed.unplaced -= t.total;
    }
    placed.files = by.into_values().collect();
    placed.failures = s.failures.iter().map(|c| files.place(&c.at, &folders)).collect();
    Ok(placed)
}

/// The folders a job writes its JUnit reports in, from its `artifacts:reports:junit` paths: each
/// path's folder up to its first pattern or variable (the project's folder is the root).
pub fn report_folders(spec: &serde_json::Value) -> Vec<String> {
    let paths: Vec<&str> = match spec.pointer("/artifacts/reports/junit") {
        Some(serde_json::Value::Array(a)) => a.iter().filter_map(|v| v.as_str()).collect(),
        Some(serde_json::Value::String(s)) => vec![s.as_str()],
        _ => Vec::new(),
    };
    let mut out = Vec::new();
    for p in paths {
        let p = ["${CI_PROJECT_DIR}/", "$CI_PROJECT_DIR/"].iter().find_map(|v| p.strip_prefix(v)).unwrap_or(p);
        let kept: Vec<&str> = folder(p).split('/').take_while(|seg| !seg.contains(['*', '?', '[', '{', '$'])).collect();
        let f = normalize(&kept.join("/"));
        if !f.is_empty() && !is_absolute(&f) && !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// The manifests of this name to read, at most [`MAX_MANIFESTS`]: not those the map leaves out
/// (others' code, `vendor/`, `third_party/`; test data, `testdata/`), so that a project vendoring
/// hundreds of crates has its own read.
fn own_manifests<'a>(files: &'a TestFiles, name: &str) -> impl Iterator<Item = &'a String> {
    files.named(name).iter().filter(|m| !forgust_assay::excluded_by_default(m)).take(MAX_MANIFESTS)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> TestFiles {
        TestFiles::new(paths.iter().map(|p| p.to_string()).collect(), "acme/shop")
    }

    fn at(run: &str, suite: &str, classname: &str, file: &str) -> Locator {
        Locator { run: run.into(), suite: suite.into(), classname: classname.into(), file: file.into(), suite_file: String::new() }
    }

    #[test]
    fn a_path_the_report_writes() {
        let f = files(&["web/src/cart.test.ts", "web/e2e/sub/cart.spec.ts", "app/src/FooTest.php", "spec/models/user_spec.rb"]);
        let none: &[String] = &[];
        // vitest: the classname is the path from the root
        assert_eq!(
            f.place(&at("vitest tests", "web/src/cart.test.ts", "web/src/cart.test.ts", ""), none).as_deref(),
            Some("web/src/cart.test.ts")
        );
        // Playwright: from its tests' folder, the one file ending so
        assert_eq!(f.place(&at("", "sub/cart.spec.ts", "sub/cart.spec.ts", ""), none).as_deref(), Some("web/e2e/sub/cart.spec.ts"));
        // PHPUnit: absolute, in the runner's folder named after the project, or anywhere else
        assert_eq!(f.place(&at("", "S", "FooTest", "/builds/acme/shop/app/src/FooTest.php"), none).as_deref(), Some("app/src/FooTest.php"));
        assert_eq!(
            f.place(&at("", "S", "FooTest", "/home/runner/work/x/app/src/FooTest.php"), none).as_deref(),
            Some("app/src/FooTest.php")
        );
        // rspec's ./spec/…; a suite's file when the case has none
        assert_eq!(
            f.place(&at("", "rspec", "spec.models.user_spec", "./spec/models/user_spec.rb"), none).as_deref(),
            Some("spec/models/user_spec.rb")
        );
        let mocha = Locator {
            suite: "Config files".into(),
            classname: "reads it".into(),
            suite_file: "/w/spec/models/user_spec.rb".into(),
            ..Locator::default()
        };
        assert_eq!(f.place(&mocha, none).as_deref(), Some("spec/models/user_spec.rb"));
        // nothing that is a path: jest's describe titles, a spaced title
        assert_eq!(f.place(&at("jest tests", "cart", "cart adds an item", ""), none), None);
        assert_eq!(f.place(&at("", "GET /users", "GET /users", ""), none), None);
    }

    #[test]
    fn several_files_end_with_it() {
        let f = files(&["sub/cart.spec.ts", "web/e2e/sub/cart.spec.ts", "api/tests/test_cart.py", "admin/tests/test_cart.py"]);
        let none: &[String] = &[];
        // a file at the root has no priority
        assert_eq!(f.place(&at("", "sub/cart.spec.ts", "sub/cart.spec.ts", ""), none), None);
        // the folder the job writes its report in, or a parent of it, picks one
        let folders = vec!["web/e2e/results".to_string()];
        assert_eq!(f.place(&at("", "sub/cart.spec.ts", "sub/cart.spec.ts", ""), &folders).as_deref(), Some("web/e2e/sub/cart.spec.ts"));
        assert_eq!(f.place(&at("", "pytest", "tests.test_cart.TestCart", ""), none), None);
        let api = vec!["api/reports".to_string()];
        assert_eq!(f.place(&at("", "pytest", "tests.test_cart.TestCart", ""), &api).as_deref(), Some("api/tests/test_cart.py"));
    }

    #[test]
    fn pytest_modules() {
        let f = files(&["services/indexer/tests/test_feed.py", "services/indexer/tests/base.py", "tests/test_x.py"]);
        let none: &[String] = &[];
        assert_eq!(
            f.place(&at("", "pytest", "tests.test_feed.TestFeed", ""), none).as_deref(),
            Some("services/indexer/tests/test_feed.py")
        );
        assert_eq!(
            f.place(&at("", "pytest", "services.indexer.tests.test_feed", ""), none).as_deref(),
            Some("services/indexer/tests/test_feed.py")
        );
        // the module that runs an inherited test wins over the file its function is written in
        let inherited = at("", "pytest", "tests.test_feed.TestFeed", "services/indexer/tests/base.py");
        assert_eq!(f.place(&inherited, none).as_deref(), Some("services/indexer/tests/test_feed.py"));
        // parameters cut; a module of another tool's name is not read so
        assert_eq!(f.place(&at("", "pytest", "tests.test_x[a.b]", ""), none).as_deref(), Some("tests/test_x.py"));
        assert_eq!(f.place(&at("", "unit", "tests.test_x", ""), none), None);
        // looked for in so many folders only
        let deep = format!("{}test_x", "a.".repeat(200_000));
        assert_eq!(f.place(&at("", "pytest", &deep, ""), none), None);
    }

    #[test]
    fn vendored_manifests_are_not_read_in_place_of_the_projects() {
        let mut paths: Vec<String> = (0..MAX_MANIFESTS).map(|i| format!("vendor/dep{i}/Cargo.toml")).collect();
        paths.extend(["Cargo.toml", "crates/store/Cargo.toml", "third_party/go/x/go.mod", "go.mod"].map(String::from));
        let f = TestFiles::new(paths, "acme/shop");
        assert_eq!(own_manifests(&f, "Cargo.toml").collect::<Vec<_>>(), ["Cargo.toml", "crates/store/Cargo.toml"]);
        assert_eq!(own_manifests(&f, "go.mod").collect::<Vec<_>>(), ["go.mod"]);
    }

    #[test]
    fn go_packages_and_crates() {
        let mut f = files(&[
            "go.mod",
            "main_test.go",
            "services/worker/go.mod",
            "services/worker/internal/orders/retry_test.go",
            "services/worker/internal/orders/retry.go",
            "crates/store/Cargo.toml",
            "crates/store/src/lib.rs",
            "Cargo.toml",
        ]);
        f.add_go_module("go.mod", "module gitlab.com/acme/shop\n\ngo 1.23\n");
        f.add_go_module("services/worker/go.mod", "module gitlab.com/acme/shop/services/worker // the worker\n");
        f.add_crate("crates/store/Cargo.toml", "[package]\nname = \"store\"\nversion = \"0.1.0\"\n");
        f.add_crate("Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n");
        let none: &[String] = &[];
        // the longest module wins: the worker's own go.mod
        let worker = "gitlab.com/acme/shop/services/worker/internal/orders";
        assert_eq!(f.place(&at("", worker, worker, ""), none).as_deref(), Some("services/worker/internal/orders"));
        assert_eq!(f.place(&at("", "gitlab.com/acme/shop", "gitlab.com/acme/shop", ""), none).as_deref(), Some("."));
        // a package without tests here, another module: none
        assert_eq!(f.place(&at("", "gitlab.com/acme/shop/docs", "gitlab.com/acme/shop/docs", ""), none), None);
        assert_eq!(f.place(&at("", "github.com/x/y/z", "github.com/x/y/z", ""), none), None);
        // nextest: the crate of the binary, only in nextest's reports
        assert_eq!(f.place(&at("nextest-run", "store::orders", "store::orders", ""), none).as_deref(), Some("crates/store"));
        assert_eq!(f.place(&at("nextest-run", "store", "store", ""), none).as_deref(), Some("crates/store"));
        assert_eq!(f.place(&at("", "store::orders", "store::orders", ""), none), None);
        assert_eq!(f.place(&at("nextest-run", "web::e2e", "web::e2e", ""), none), None);
    }

    #[test]
    fn where_a_job_writes_its_reports() {
        let spec = serde_json::json!({"artifacts": {"reports": {"junit": [
            "services/api/reports/junit.xml", "web/test-results/*.xml", "${CI_PROJECT_DIR}/_build/reports/x.xml", "$OUT/a.xml", "report.xml"
        ]}}});
        assert_eq!(report_folders(&spec), vec!["services/api/reports", "web/test-results", "_build/reports"]);
        assert_eq!(report_folders(&serde_json::json!({"artifacts": {"reports": {"junit": "a/b.xml"}}})), vec!["a"]);
        assert!(report_folders(&serde_json::json!({})).is_empty());
    }
}
