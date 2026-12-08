//! Workspace path patterns, as transfer steps take them (the agent packs
//! with them, the runner splits what it packed with them).
//!
//! Relative and `/`-separated: `*` and `?` match within a name, `**` any
//! number of directories, and a pattern that names a directory takes
//! everything under it.

use crate::job::Paths;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Seg {
    /// `**`
    Any,
    Name(Vec<char>),
}

/// A workspace path pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pattern(Vec<Seg>);

impl Pattern {
    pub fn new(s: &str) -> Self {
        let segs = s
            .split('/')
            .filter(|p| !p.is_empty() && *p != ".")
            .map(|p| if p == "**" { Seg::Any } else { Seg::Name(p.chars().collect()) })
            .collect();
        Self(segs)
    }

    /// Whether it matches `path`, or a directory `path` is under. An empty
    /// pattern (`.`) is the workspace: it takes everything.
    pub fn takes(&self, path: &[&str]) -> bool {
        (1..=path.len()).any(|n| segs_match(&self.0, &path[..n])) || (self.0.is_empty() && !path.is_empty())
    }

    /// Whether something under the directory `dir` could match.
    pub fn may_take_under(&self, dir: &[&str]) -> bool {
        prefix_ok(&self.0, dir)
    }
}

fn name_match(p: &[char], s: &[char]) -> bool {
    match p.split_first() {
        None => s.is_empty(),
        Some(('*', rest)) => (0..=s.len()).any(|i| name_match(rest, &s[i..])),
        Some(('?', rest)) => !s.is_empty() && name_match(rest, &s[1..]),
        Some((c, rest)) => s.first() == Some(c) && name_match(rest, &s[1..]),
    }
}

fn seg_match(p: &[char], s: &str) -> bool {
    let s: Vec<char> = s.chars().collect();
    name_match(p, &s)
}

fn segs_match(p: &[Seg], path: &[&str]) -> bool {
    match p.split_first() {
        None => path.is_empty(),
        Some((Seg::Any, rest)) => (0..=path.len()).any(|i| segs_match(rest, &path[i..])),
        Some((Seg::Name(n), rest)) => path.first().is_some_and(|s| seg_match(n, s)) && segs_match(rest, &path[1..]),
    }
}

fn prefix_ok(p: &[Seg], dir: &[&str]) -> bool {
    match (p.split_first(), dir.split_first()) {
        // the pattern took an ancestor, or the directory is where it continues
        (None, _) | (_, None) => true,
        (Some((Seg::Any, _)), _) => true,
        (Some((Seg::Name(n), rest)), Some((d, dirs))) => seg_match(n, d) && prefix_ok(rest, dirs),
    }
}

/// One [`Paths`]: its patterns, less its excluded ones.
#[derive(Debug, Clone)]
struct Group {
    paths: Vec<Pattern>,
    exclude: Vec<Pattern>,
}

/// Which workspace paths a transfer takes: what any of its groups takes.
#[derive(Debug, Clone)]
pub struct Selection(Vec<Group>);

impl Selection {
    pub fn new(p: &Paths) -> Self {
        Self::union([p])
    }

    pub fn union<'a>(groups: impl IntoIterator<Item = &'a Paths>) -> Self {
        let pats = |v: &[String]| v.iter().map(|s| Pattern::new(s)).collect();
        Self(groups.into_iter().map(|p| Group { paths: pats(&p.paths), exclude: pats(&p.exclude) }).collect())
    }

    /// Whether it takes `path` (`/`-separated, relative), or a directory it's under.
    pub fn takes(&self, path: &str) -> bool {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
        self.takes_segs(&segs)
    }

    pub fn takes_segs(&self, path: &[&str]) -> bool {
        self.0.iter().any(|g| g.paths.iter().any(|p| p.takes(path)) && !g.exclude.iter().any(|e| e.takes(path)))
    }

    /// Whether nothing at or under `path` can be taken.
    pub fn excludes_all_under(&self, path: &[&str]) -> bool {
        self.0.iter().all(|g| g.exclude.iter().any(|e| e.takes(path)))
    }

    /// Whether something under the directory `dir` could be taken.
    pub fn worth_entering(&self, dir: &[&str]) -> bool {
        self.0.iter().any(|g| g.paths.iter().any(|p| p.may_take_under(dir)) && !g.exclude.iter().any(|e| e.takes(dir)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let p = |s: &str, path: &str| Pattern::new(s).takes(&path.split('/').collect::<Vec<_>>());
        assert!(p("target/", "target/debug/app"));
        assert!(p("target", "target"));
        assert!(!p("target", "targets/x"));
        assert!(p("*.xml", "junit.xml"));
        assert!(!p("*.xml", "dir/junit.xml"));
        assert!(p("**/*.xml", "dir/sub/junit.xml"));
        assert!(p("**/*.xml", "junit.xml"));
        assert!(p("dist/**/app?", "dist/a/b/app1"));
        assert!(p("./out", "out/x"));
        assert!(p(".", "out/x") && p("./", "README.md"));
        let under = |s: &str, dir: &str| Pattern::new(s).may_take_under(&dir.split('/').collect::<Vec<_>>());
        assert!(under("target/debug/app", "target"));
        assert!(!under("target/debug/app", "src"));
        assert!(under("**/*.xml", "src"));
        assert!(under("t*/x", "target"));
    }

    #[test]
    fn a_group_excludes_only_from_itself() {
        let archive = Paths { paths: vec!["out".into()], exclude: vec!["out/tmp".into()] };
        let report = Paths { paths: vec!["out/tmp/junit.xml".into()], exclude: vec![] };
        let s = Selection::union([&archive, &report]);
        assert!(s.takes("out/app"));
        assert!(!s.takes("out/tmp/other"));
        assert!(s.takes("out/tmp/junit.xml"), "the report's file, under the archive's exclude");
        assert!(s.worth_entering(&["out", "tmp"]));
        assert!(!Selection::new(&archive).worth_entering(&["out", "tmp"]));
    }
}
