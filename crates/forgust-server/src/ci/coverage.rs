//! Line coverage from `artifacts:reports:coverage_report` (Cobertura or
//! JaCoCo XML; the older `reports:cobertura` too), read once a job ends and
//! shown on a merge request's diff. A report names files its own way
//! (relative to a `<source>`, often an absolute path on the runner; JaCoCo by
//! package), so each name is resolved to a file of the repository at the
//! pipeline's commit, and stored under that path.

use std::collections::{BTreeMap, HashMap};

use forgust_db::ci::CoverageFile;

use crate::state::AppState;

/// The artifact types that carry a coverage report.
pub const REPORT_TYPES: &[&str] = &["coverage_report", "cobertura"];
/// GitLab's limit is per file; several files concatenate into one report.
pub const MAX_BYTES: usize = 64 << 20;
/// Files kept from one report.
const MAX_FILES: usize = 20_000;
/// Lines kept from one report, all files together.
const MAX_LINES: usize = 2_000_000;
/// Paths of the repository looked at to resolve the report's.
const MAX_REPO_PATHS: usize = 500_000;

/// A file as the report names it, with its lines' hits.
#[derive(Debug, Default, PartialEq)]
pub struct ReportFile {
    /// Cobertura's `filename`, or JaCoCo's package and source file.
    pub name: String,
    /// Cobertura's `<source>` directories (the name is relative to one).
    pub sources: Vec<String>,
    pub lines: BTreeMap<i32, i64>,
}

#[derive(Debug, Default)]
pub struct Parsed {
    pub files: Vec<ReportFile>,
    /// Set when the report held more than the limits: the rest is dropped.
    pub truncated: bool,
}

/// The files of one or more concatenated Cobertura or JaCoCo documents. A file
/// named twice (Cobertura lists a class per Python module, several per file)
/// adds up its hits. Cobertura's lines under `<methods>` repeat the class's
/// own and are skipped, as GitLab does.
pub fn parse(data: &[u8]) -> Result<Parsed, String> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_reader(data);
    let mut buf = Vec::new();
    let attr = crate::ci::reports::xml_attr;
    let mut out = Parsed::default();
    // a file's index in `out.files`, by name and sources
    let mut index: HashMap<(String, Vec<String>), usize> = HashMap::new();
    let mut lines = 0usize;
    // the current document's `<source>` directories
    let mut sources: Vec<String> = Vec::new();
    let mut source_text: Option<String> = None;
    let mut in_methods = false;
    // JaCoCo's current package (a `/`-separated path)
    let mut package = String::new();
    let mut current: Option<usize> = None;
    let mut known = false;
    loop {
        let ev = reader.read_event_into(&mut buf).map_err(|e| format!("coverage XML: {e}"))?;
        match ev {
            Event::Start(ref e) | Event::Empty(ref e) => {
                let empty = matches!(ev, Event::Empty(_));
                match e.local_name().into_inner() {
                    // a new document (Cobertura or JaCoCo)
                    "coverage" | "report" => {
                        known = true;
                        sources.clear();
                        package.clear();
                        current = None;
                    }
                    "source" if !empty => source_text = Some(String::new()),
                    "methods" if !empty => in_methods = true,
                    "package" if !empty => package = attr(e, "name"),
                    tag @ ("class" | "sourcefile") => {
                        current = None;
                        let name = if tag == "class" {
                            attr(e, "filename")
                        } else {
                            let n = attr(e, "name");
                            if package.is_empty() { n } else { format!("{package}/{n}") }
                        };
                        // JaCoCo's `<class>` elements hold no lines, nor a file name
                        if name.is_empty() || empty {
                            continue;
                        }
                        let srcs = if tag == "class" { sources.clone() } else { Vec::new() };
                        let key = (name.clone(), srcs.clone());
                        let i = match index.get(&key) {
                            Some(i) => *i,
                            None if out.files.len() >= MAX_FILES => {
                                out.truncated = true;
                                continue;
                            }
                            None => {
                                out.files.push(ReportFile { name, sources: srcs, lines: BTreeMap::new() });
                                index.insert(key, out.files.len() - 1);
                                out.files.len() - 1
                            }
                        };
                        current = Some(i);
                    }
                    "line" if !in_methods => {
                        let Some(i) = current else { continue };
                        // Cobertura: number and hits; JaCoCo: nr and ci (covered instructions)
                        let (n, h) = match (attr(e, "number"), attr(e, "nr")) {
                            (n, _) if !n.is_empty() => (n, attr(e, "hits")),
                            (_, nr) => (nr, attr(e, "ci")),
                        };
                        let (Ok(n), Ok(h)) = (n.trim().parse::<i32>(), h.trim().parse::<u64>()) else { continue };
                        if n <= 0 {
                            continue;
                        }
                        let f = &mut out.files[i];
                        if !f.lines.contains_key(&n) {
                            if lines >= MAX_LINES {
                                out.truncated = true;
                                continue;
                            }
                            lines += 1;
                        }
                        add_hits(&mut f.lines, [(n, h.min(i64::MAX as u64) as i64)]);
                    }
                    _ => {}
                }
            }
            Event::Text(t) => {
                if let Some(s) = source_text.as_mut() {
                    s.push_str(&t.into_inner());
                }
            }
            Event::CData(t) => {
                if let Some(s) = source_text.as_mut() {
                    s.push_str(&t.into_inner());
                }
            }
            Event::GeneralRef(r) => {
                if let Some(s) = source_text.as_mut() {
                    s.push_str(&crate::ci::reports::xml_ref(r).unwrap_or_default());
                }
            }
            Event::End(ref e) => match e.local_name().into_inner() {
                "source" => {
                    if let Some(s) = source_text.take() {
                        let s = s.trim();
                        if !s.is_empty() {
                            sources.push(s.to_string());
                        }
                    }
                }
                "methods" => in_methods = false,
                "class" | "sourcefile" => current = None,
                "package" => package.clear(),
                _ => {}
            },
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    if !known {
        return Err("not a Cobertura or JaCoCo XML report".into());
    }
    Ok(out)
}

/// Hits of lines, added to those already counted (a line one class or job
/// runs is covered).
fn add_hits(into: &mut BTreeMap<i32, i64>, lines: impl IntoIterator<Item = (i32, i64)>) {
    for (n, h) in lines {
        let e = into.entry(n).or_insert(0);
        *e = e.saturating_add(h);
    }
}

/// `a/./b/../c` as `a/c`, with `/` separators; a leading `/` (or a drive) kept.
fn normalize(p: &str) -> String {
    let p = p.replace('\\', "/");
    let absolute = p.starts_with('/');
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    let joined = parts.join("/");
    if absolute { format!("/{joined}") } else { joined }
}

/// A path from the root (`/…`, or a drive's: `C:/…`).
fn is_absolute(p: &str) -> bool {
    p.starts_with('/') || p.as_bytes().get(1) == Some(&b':')
}

/// `p` is `s` or a path ending `s` (whole segments).
fn ends_with_path(s: &str, p: &str) -> bool {
    s.strip_suffix(p).is_some_and(|head| head.is_empty() || head.ends_with('/'))
}

/// The repository's files at a commit, to resolve a report's names against.
pub struct RepoFiles {
    /// Sorted, for lookups.
    paths: Vec<String>,
    /// File name → the paths (indexes) that end with it.
    by_name: HashMap<String, Vec<usize>>,
    /// `/group/project/`: the runner checks out into a directory ending with
    /// the project's path (`/builds/group/project`).
    marker: Option<String>,
}

impl RepoFiles {
    pub fn new(mut paths: Vec<String>, project_path: &str) -> Self {
        paths.sort_unstable();
        paths.dedup();
        let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
        for (i, p) in paths.iter().enumerate() {
            by_name.entry(p.rsplit('/').next().unwrap_or(p).to_string()).or_default().push(i);
        }
        let project_path = project_path.trim_matches('/');
        RepoFiles { paths, by_name, marker: (!project_path.is_empty()).then(|| format!("/{project_path}/")) }
    }

    fn has(&self, p: &str) -> bool {
        self.paths.binary_search_by(|x| x.as_str().cmp(p)).is_ok()
    }

    /// The repository's path of a file the report names, if one matches: the
    /// name joined to each source, then the name alone; an absolute one is
    /// taken from the project's directory on. Failing that, a file whose path
    /// ends with the whole name (JaCoCo's `com/acme/Foo.java` is
    /// `src/main/java/com/acme/Foo.java`): the longest that a source joined to
    /// the name ends with, else the only one.
    pub fn resolve(&self, f: &ReportFile) -> Option<String> {
        let name = normalize(&f.name);
        let mut candidates: Vec<String> = f.sources.iter().map(|s| normalize(&format!("{s}/{}", f.name))).collect();
        candidates.push(name.clone());
        for c in &candidates {
            if self.has(c) {
                return Some(c.clone());
            }
            if is_absolute(c)
                && let Some(m) = &self.marker
                && let Some(at) = c.rfind(m.as_str())
                && let rel = &c[at + m.len()..]
                && self.has(rel)
            {
                return Some(rel.to_string());
            }
        }
        // a file of the same name that holds the whole name: a relative name is
        // the file's path from a source root, its directories included; an
        // absolute one has the runner's directories in front of the file's path
        let list = self.by_name.get(name.rsplit('/').next().unwrap_or_default())?;
        let absolute = is_absolute(&name);
        let held: Vec<&str> = list
            .iter()
            .map(|&i| self.paths[i].as_str())
            .filter(|p| if absolute { ends_with_path(&name, p) } else { ends_with_path(p, &name) })
            .collect();
        // the longest a source joined to the name ends with, else the only one
        let mut joined: Vec<&str> = held.iter().copied().filter(|p| candidates.iter().any(|c| ends_with_path(c, p))).collect();
        joined.sort_by_key(|p| std::cmp::Reverse(p.len()));
        match (joined.as_slice(), held.as_slice()) {
            ([a, b, ..], _) if a.len() == b.len() => None,
            ([a, ..], _) | ([], [a]) => Some(a.to_string()),
            _ => None,
        }
    }
}

/// The report's files under the repository's paths (two names of one file add
/// up), and how many names matched no file.
pub fn resolve_all(parsed: Parsed, repo: &RepoFiles) -> (Vec<CoverageFile>, i32) {
    let mut by_path: BTreeMap<String, BTreeMap<i32, i64>> = BTreeMap::new();
    let mut unresolved = 0;
    for f in parsed.files {
        let Some(path) = repo.resolve(&f) else {
            unresolved += 1;
            continue;
        };
        add_hits(by_path.entry(path).or_default(), f.lines);
    }
    let files = by_path
        .into_iter()
        .map(|(path, lines)| {
            let (lines, hits) = lines.into_iter().map(|(n, h)| (n, h.min(i32::MAX as i64) as i32)).unzip();
            CoverageFile { path, lines, hits }
        })
        .collect();
    (files, unresolved)
}

/// Several jobs' rows for the same files, as one line → hits map per file
/// (hits add up: a line one job runs is covered).
pub fn merge(rows: Vec<CoverageFile>) -> BTreeMap<String, BTreeMap<i32, i64>> {
    let mut out: BTreeMap<String, BTreeMap<i32, i64>> = BTreeMap::new();
    for r in rows {
        add_hits(out.entry(r.path).or_default(), r.lines.into_iter().zip(r.hits.into_iter().map(i64::from)));
    }
    out
}

/// Read and store a finished job's coverage report (a background job, once).
pub async fn store(state: &AppState, build_id: i64) -> anyhow::Result<()> {
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    let artifacts: Vec<_> = forgust_db::ci::artifacts_of_build(&state.db, build_id)
        .await?
        .into_iter()
        .filter(|a| REPORT_TYPES.contains(&a.file_type.as_str()))
        .collect();
    if artifacts.is_empty() {
        return Ok(());
    }
    let Some(pl) = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await? else { return Ok(()) };
    let Some(project) = forgust_db::projects::find(&state.db, b.project_id).await? else { return Ok(()) };
    // each report the job uploaded (`coverage_report`, the older `cobertura`);
    // one that cannot be read is told, the others still count
    let mut parsed = Parsed::default();
    let mut error = None;
    for a in artifacts {
        match crate::ci::reports::read(state, &a.blob_key, &a.file_format, MAX_BYTES)
            .await
            .map_err(|e| e.to_string())
            .and_then(|d| parse(&d))
        {
            Ok(p) => {
                parsed.files.extend(p.files);
                parsed.truncated |= p.truncated;
            }
            Err(e) => {
                error.get_or_insert(e);
            }
        }
    }
    let (paths, partial_tree) = state.storage.list_paths(b.project_id, &pl.sha, MAX_REPO_PATHS).await?;
    let truncated = parsed.truncated || partial_tree;
    let (files, unresolved) = resolve_all(parsed, &RepoFiles::new(paths, &project.full_path));
    let report = forgust_db::ci::NewCoverageReport { build_id, pipeline_id: b.pipeline_id, unresolved, truncated, error: error.as_deref() };
    let mut tx = state.db.begin().await?;
    forgust_db::ci::set_coverage_report(&mut tx, report, &files).await?;
    // the pipeline's totals, for the coverage history (Analytics)
    forgust_db::analytics_ci::refresh_pipeline_coverage(&mut *tx, b.pipeline_id).await?;
    tx.commit().await?;
    crate::ci::reports::read_out(state, &b);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lines(f: &ReportFile) -> Vec<(i32, i64)> {
        f.lines.iter().map(|(n, h)| (*n, *h)).collect()
    }

    #[test]
    fn cobertura() {
        let x = br#"<?xml version="1.0" ?>
<!DOCTYPE coverage SYSTEM "http://cobertura.sourceforge.net/xml/coverage-04.dtd">
<coverage line-rate="0.5" version="7.6">
  <sources><source>/builds/acme/api/src</source><source>lib &amp; more</source></sources>
  <packages><package name="cart"><classes>
    <class name="cart" filename="cart/cart.py" line-rate="0.5">
      <methods><method name="add"><lines><line number="1" hits="99"/></lines></method></methods>
      <lines><line number="1" hits="3"/><line number="2" hits="0"/><line number="3" hits="1" branch="true" condition-coverage="50% (1/2)"/></lines>
    </class>
    <class name="cart2" filename="cart/cart.py"><lines><line number="2" hits="2"/></lines></class>
    <class name="empty" filename="cart/empty.py"/>
  </classes></package></packages>
</coverage>"#;
        let p = parse(x).unwrap();
        assert_eq!(p.files.len(), 1, "{p:?}");
        assert_eq!(p.files[0].name, "cart/cart.py");
        assert_eq!(p.files[0].sources, vec!["/builds/acme/api/src", "lib & more"]);
        assert_eq!(lines(&p.files[0]), vec![(1, 3), (2, 2), (3, 1)], "method lines skipped, classes of one file add up");
        assert!(!p.truncated);
    }

    #[test]
    fn jacoco() {
        let x = br#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>
<!DOCTYPE report PUBLIC "-//JACOCO//DTD Report 1.1//EN" "report.dtd">
<report name="api">
  <sessioninfo id="x" start="1" dump="2"/>
  <package name="com/acme/cart">
    <class name="com/acme/cart/Cart" sourcefilename="Cart.java"><method name="add" desc="()V" line="3"/></class>
    <sourcefile name="Cart.java">
      <line nr="3" mi="0" ci="4" mb="0" cb="0"/>
      <line nr="4" mi="2" ci="0" mb="0" cb="0"/>
      <counter type="LINE" missed="1" covered="1"/>
    </sourcefile>
  </package>
</report>"#;
        let p = parse(x).unwrap();
        assert_eq!(p.files.len(), 1);
        assert_eq!(p.files[0].name, "com/acme/cart/Cart.java");
        assert_eq!(lines(&p.files[0]), vec![(3, 4), (4, 0)]);
    }

    #[test]
    fn concatenated_and_rejected() {
        let mut both = br#"<coverage><sources><source>a</source></sources><packages><package><classes><class filename="x.py"><lines><line number="1" hits="1"/></lines></class></classes></package></packages></coverage>"#.to_vec();
        both.extend_from_slice(br#"<?xml version="1.0"?><coverage><packages><package><classes><class filename="b/y.py"><lines><line number="2" hits="0"/></lines></class></classes></package></packages></coverage>"#);
        let p = parse(&both).unwrap();
        assert_eq!(p.files.len(), 2);
        assert_eq!(p.files[1].sources, Vec::<String>::new(), "each document has its own sources");
        assert!(parse(b"<testsuite/>").is_err());
        assert!(parse(b"<coverage><class filename=\"a\"><lines><line").is_err());
    }

    fn repo() -> RepoFiles {
        let paths = [
            "src/cart/cart.py",
            "lib/cart/cart.py",
            "README.md",
            "src/main/java/com/acme/cart/Cart.java",
            "Cart.java",
            "config.py",
            "a/util.py",
            "b/util.py",
        ];
        RepoFiles::new(paths.iter().map(|s| s.to_string()).collect(), "acme/api")
    }

    fn named(name: &str, sources: &[&str]) -> ReportFile {
        ReportFile { name: name.into(), sources: sources.iter().map(|s| s.to_string()).collect(), lines: BTreeMap::new() }
    }

    #[test]
    fn resolves_report_paths() {
        let r = repo();
        // relative to a source on the runner (absolute), under the project's directory
        assert_eq!(r.resolve(&named("cart/cart.py", &["/builds/acme/api/src"])).as_deref(), Some("src/cart/cart.py"));
        // another builds dir, or a Windows one: taken from the project's directory on
        assert_eq!(r.resolve(&named("cart.py", &["C:\\ci\\acme\\api\\lib\\cart"])).as_deref(), Some("lib/cart/cart.py"));
        // relative to the checkout
        assert_eq!(r.resolve(&named("./src/cart/../cart/cart.py", &[])).as_deref(), Some("src/cart/cart.py"));
        // JaCoCo: package path under a source root
        assert_eq!(r.resolve(&named("com/acme/cart/Cart.java", &[])).as_deref(), Some("src/main/java/com/acme/cart/Cart.java"));
        // a source outside the checkout (another directory name): by the path's end
        assert_eq!(r.resolve(&named("cart/cart.py", &["/tmp/build-1/src"])).as_deref(), Some("src/cart/cart.py"));
        // ambiguous: two files end alike
        assert_eq!(r.resolve(&named("cart/cart.py", &[])), None);
        assert_eq!(r.resolve(&named("util.py", &[])), None);
        assert_eq!(r.resolve(&named("gone.py", &["/builds/acme/api"])), None);
        // a shorter file of the same name is not the one named
        assert_eq!(r.resolve(&named("build/generated/config.py", &["/builds/acme/api"])), None);
        assert_eq!(
            r.resolve(&named("/opt/app/build/generated/config.py", &[])).as_deref(),
            Some("config.py"),
            "absolute: what it ends with"
        );
    }

    #[test]
    fn resolve_all_merges_names_of_one_file() {
        let mut a = named("src/cart/cart.py", &[]);
        a.lines.insert(1, 1);
        a.lines.insert(2, 0);
        let mut b = named("cart.py", &["/builds/acme/api/src/cart"]);
        b.lines.insert(2, 5);
        let c = named("nowhere.py", &[]);
        let (files, unresolved) = resolve_all(Parsed { files: vec![a, b, c], truncated: false }, &repo());
        assert_eq!(unresolved, 1);
        assert_eq!(files, vec![CoverageFile { path: "src/cart/cart.py".into(), lines: vec![1, 2], hits: vec![1, 5] }]);
        let m = merge(vec![files[0].clone(), CoverageFile { path: "src/cart/cart.py".into(), lines: vec![2, 7], hits: vec![1, 0] }]);
        assert_eq!(m["src/cart/cart.py"].iter().map(|(n, h)| (*n, *h)).collect::<Vec<_>>(), vec![(1, 1), (2, 6), (7, 0)]);
    }
}
