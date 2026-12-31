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

    /// Whether it matches `path`, or a directory `path` is under (the
    /// workspace too: `.` takes everything).
    pub fn takes(&self, path: &[&str]) -> bool {
        !path.is_empty() && (0..=path.len()).filter_map(|n| path.get(..n)).any(|dir| segs_match(&self.0, dir))
    }

    /// Whether something under the directory `dir` could match.
    pub fn may_take_under(&self, dir: &[&str]) -> bool {
        prefix_ok(&self.0, dir)
    }
}

/// Whether `pattern` takes all of `items`: each of its elements one that `one` accepts, or any
/// number of them where `any` says so. When what follows fails, only the last of those takes one
/// more (an earlier one would gain nothing), so the time stays within the product of the two
/// lengths however many there are.
fn matches<P, I: Iterator<Item: Copy> + Clone>(
    pattern: &[P],
    items: I,
    any: impl Fn(&P) -> bool,
    one: impl Fn(&P, I::Item) -> bool,
) -> bool {
    let (mut p, mut rest) = (pattern, items);
    // what follows the last "any", and the items it has not taken yet
    let mut last: Option<(&[P], I)> = None;
    loop {
        let mut more = rest.clone();
        match (p.split_first(), more.next()) {
            (Some((e, after)), _) if any(e) => {
                last = Some((after, rest.clone()));
                p = after;
            }
            (None, None) => return true,
            (Some((e, after)), Some(item)) if one(e, item) => (p, rest) = (after, more),
            _ => {
                let Some((after, left)) = &mut last else { return false };
                if left.next().is_none() {
                    return false;
                }
                (p, rest) = (*after, left.clone());
            }
        }
    }
}

fn seg_match(p: &[char], s: &str) -> bool {
    matches(p, s.chars(), |p| *p == '*', |p, c| *p == '?' || *p == c)
}

fn segs_match(p: &[Seg], path: &[&str]) -> bool {
    matches(p, path.iter(), |p| *p == Seg::Any, |p, s| matches!(p, Seg::Name(n) if seg_match(n, s)))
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
        assert!(p("a*b*c", "aXbXbXc") && !p("a*b*c", "aXbXbX"));
        assert!(p("*", "é") && p("é?*", "éa") && !p("?", "ab"));
        assert!(p("a/**/b/**/c", "a/b/x/b/y/c") && !p("a/**/b/**/c", "a/x/c"));
        let under = |s: &str, dir: &str| Pattern::new(s).may_take_under(&dir.split('/').collect::<Vec<_>>());
        assert!(under("target/debug/app", "target"));
        assert!(!under("target/debug/app", "src"));
        assert!(under("**/*.xml", "src"));
        assert!(under("t*/x", "target"));
    }

    #[test]
    fn many_wildcards_take_no_longer() {
        // tried each way, these take longer than anyone waits
        let began = std::time::Instant::now();
        let name = "a".repeat(200);
        assert!(!Pattern::new(&format!("{}b", "a*".repeat(50))).takes(&[&name]));
        assert!(!Pattern::new(&format!("{}b", "**/a/".repeat(20))).takes(&["a"; 100]));
        assert!(began.elapsed().as_secs() < 5, "{:?}", began.elapsed());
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
