//! Line coverage from `artifacts:reports:coverage_report` (Cobertura or
//! JaCoCo XML; the older `reports:cobertura` too), read once a job ends and
//! shown on a merge request's diff. A report names files its own way
//! (relative to a `<source>`, often an absolute path on the runner; JaCoCo by
//! package), so each name is resolved to a file of the repository at the
//! pipeline's commit, and stored under that path.

use std::collections::{BTreeMap, HashMap, HashSet};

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
    let attr = |e: &quick_xml::events::BytesStart, name: &str| -> String {
        e.try_get_attribute(name)
            .ok()
            .flatten()
            .and_then(|a| a.normalized_value(quick_xml::XmlVersion::Implicit1_0).ok().map(|v| v.into_owned()))
            .unwrap_or_default()
    };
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
                        let hits = f.lines.entry(n).or_insert(0);
                        *hits = hits.saturating_add(h.min(i64::MAX as u64) as i64);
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
                    match r.resolve_char_ref() {
                        Ok(Some(ch)) => s.push(ch),
                        _ => s.push_str(quick_xml::escape::resolve_predefined_entity(&r.into_inner()).unwrap_or_default()),
                    }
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

/// The repository's files at a commit, to resolve a report's names against.
pub struct RepoFiles {
    paths: HashSet<String>,
    /// File name → the paths that end with it.
    by_name: HashMap<String, Vec<String>>,
    /// The project's path (`group/project`): the runner checks out into a
    /// directory ending with it (`/builds/group/project`).
    project_path: String,
}

impl RepoFiles {
    pub fn new(paths: Vec<String>, project_path: &str) -> Self {
        let mut by_name: HashMap<String, Vec<String>> = HashMap::new();
        for p in &paths {
            let name = p.rsplit('/').next().unwrap_or(p);
            by_name.entry(name.to_string()).or_default().push(p.clone());
        }
        RepoFiles { paths: paths.into_iter().collect(), by_name, project_path: project_path.trim_matches('/').to_string() }
    }

    /// The repository's path of a file the report names, if one matches: the
    /// name joined to each source, then the name alone; an absolute one is
    /// taken from the project's directory on. Failing that, the one file whose
    /// path and the name end alike (JaCoCo's `com/acme/Foo.java` is
    /// `src/main/java/com/acme/Foo.java`), the longest when several do.
    pub fn resolve(&self, f: &ReportFile) -> Option<String> {
        let mut candidates: Vec<String> = f.sources.iter().map(|s| normalize(&format!("{s}/{}", f.name))).collect();
        candidates.push(normalize(&f.name));
        for c in &candidates {
            if self.paths.contains(c.as_str()) {
                return Some(c.clone());
            }
            if c.starts_with('/') || c.as_bytes().get(1) == Some(&b':') {
                let marker = format!("/{}/", self.project_path);
                if !self.project_path.is_empty()
                    && let Some(at) = c.rfind(&marker)
                    && let rel = &c[at + marker.len()..]
                    && self.paths.contains(rel)
                {
                    return Some(rel.to_string());
                }
            }
        }
        // the same file name, then the paths that end alike
        let name = f.name.replace('\\', "/");
        let name = name.rsplit('/').next().unwrap_or_default();
        let list = self.by_name.get(name)?;
        // a file whose whole path ends a name (the name has a directory of the
        // runner before it): the longest, the most specific
        let mut best: Option<&String> = None;
        let mut tie = false;
        for p in list {
            let suffix = format!("/{p}");
            if !candidates.iter().any(|c| c.ends_with(&suffix)) {
                continue;
            }
            match best {
                Some(b) if b.len() == p.len() => tie = true,
                Some(b) if b.len() > p.len() => {}
                _ => {
                    best = Some(p);
                    tie = false;
                }
            }
        }
        if best.is_some() {
            return if tie { None } else { best.cloned() };
        }
        // a name that ends a file's path (it lacks a source root): only one may
        let mut found = list.iter().filter(|p| candidates.iter().any(|c| p.ends_with(&format!("/{}", c.trim_start_matches('/')))));
        match (found.next(), found.next()) {
            (Some(p), None) => Some(p.clone()),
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
        let lines = by_path.entry(path).or_default();
        for (n, h) in f.lines {
            let e = lines.entry(n).or_insert(0);
            *e = e.saturating_add(h);
        }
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
        let m = out.entry(r.path).or_default();
        for (n, h) in r.lines.into_iter().zip(r.hits) {
            let e = m.entry(n).or_insert(0);
            *e = e.saturating_add(h as i64);
        }
    }
    out
}

/// Read and store a finished job's coverage report (a background job, once).
pub async fn store(state: &AppState, build_id: i64) -> anyhow::Result<()> {
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    let mut artifact = None;
    for t in REPORT_TYPES {
        if let Some(a) = forgust_db::ci::artifact(&state.db, build_id, t).await? {
            artifact = Some(a);
            break;
        }
    }
    let Some(a) = artifact else { return Ok(()) };
    let Some(pl) = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await? else { return Ok(()) };
    let Some(project) = forgust_db::projects::find(&state.db, b.project_id).await? else { return Ok(()) };
    let parsed = match crate::ci::reports::read(state, &a.blob_key, &a.file_format, MAX_BYTES).await {
        Ok(data) => parse(&data),
        Err(e) => Err(e.to_string()),
    };
    let (files, unresolved, error) = match parsed {
        Ok(p) => {
            let truncated = p.truncated;
            let (paths, _) = state.storage.list_paths(b.project_id, &pl.sha, MAX_REPO_PATHS).await?;
            let repo = RepoFiles::new(paths, &project.full_path);
            let (files, unresolved) = resolve_all(p, &repo);
            let note = truncated.then(|| format!("the report is larger than {MAX_FILES} files or {MAX_LINES} lines: the rest is left out"));
            (files, unresolved, note)
        }
        Err(e) => (Vec::new(), 0, Some(e)),
    };
    let mut tx = state.db.begin().await?;
    forgust_db::ci::set_coverage_report(&mut tx, build_id, b.pipeline_id, &files, unresolved, error.as_deref()).await?;
    tx.commit().await?;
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
        let paths =
            ["src/cart/cart.py", "lib/cart/cart.py", "README.md", "src/main/java/com/acme/cart/Cart.java", "a/util.py", "b/util.py"];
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
