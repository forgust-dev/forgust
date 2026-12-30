//! A project's tags read as versions, and the version each one comes after.
//!
//! By their numbers rather than by the commits they share: many projects tag on branches of their own
//! (`v1.31.0` on `release-1.31`), where the version before (`v1.30.3`) is no ancestor of the next.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

/// The words of what is not out yet: `v2.0.0-rc.1`, `15.2.0-canary.31`.
const PRE: &[&str] = &[
    "alpha",
    "beta",
    "canary",
    "cr",
    "demo",
    "dev",
    "draft",
    "ea",
    "eap",
    "experimental",
    "insiders",
    "milestone",
    "next",
    "nightly",
    "pre",
    "preview",
    "rc",
    "snapshot",
    "test",
    "testing",
    "unstable",
    "wip",
];

/// The same in one letter, before a number: `1.0a1`. Without one it is a patch: `1.0.2u`.
const PRE_LETTERS: &[&str] = &["a", "b", "c", "m"];

/// The words of what is out, after a hyphen: `3.2.1-hotfix`, `1.0-final`.
const OUT: &[&str] = &["final", "ga", "hotfix", "lts", "p", "patch", "post", "release", "sp", "stable"];

/// How many versions of a series have a same unknown word when it is a form they come in: `33.0.0-jre`.
const FORM: usize = 3;

/// What is made every day or from every commit, by the name of its series: `nightly-2024-12-03`.
const OFTEN: &[&str] = &["canary", "nightly", "snapshot"];

/// How many of the last versions say which series is the project's own.
const RECENT: usize = 20;

/// A tag's name read as a version.
#[derive(Debug, Clone)]
pub struct Version<'a> {
    /// What is before its number, the same for all the versions of one thing: `go`, `astro@`. None is a `v` alone.
    pub series: &'a str,
    numbers: Vec<u64>,
    /// What is after: `-rc.1`, `.post1`.
    rest: &'a str,
    /// It comes before the version of its numbers.
    pub pre: bool,
    /// A word after its hyphen that says neither: the other versions tell, one of the forms they come in (`-jre`,
    /// `-ee`), or something that is not out yet ([`Versions::of`]).
    form: Option<&'a str>,
}

impl<'a> Version<'a> {
    /// None for a name without a number (`stable`).
    pub fn of(name: &'a str) -> Option<Self> {
        let b = name.as_bytes();
        let digit = |i: usize| b.get(i).is_some_and(u8::is_ascii_digit);
        // where a number starts: not in the middle of one
        let starts = || (0..b.len()).filter(|i| digit(*i) && (*i == 0 || !digit(i - 1)));
        let end = |i: usize| (i..b.len()).find(|j| !digit(*j)).unwrap_or(b.len());
        let after_v = |i: usize| i > 0 && b[i - 1].eq_ignore_ascii_case(&b'v') && (i == 1 || !b[i - 2].is_ascii_alphanumeric());
        let at = starts()
            .find(|i| b.get(end(*i)) == Some(&b'.') && digit(end(*i) + 1))
            .or_else(|| starts().find(|i| after_v(*i)))
            .or_else(|| starts().find(|i| *i == 0 || !b[i - 1].is_ascii_alphanumeric()))
            .or_else(|| starts().next())?;
        let mut numbers = Vec::new();
        let mut to = at;
        loop {
            let stop = end(to);
            // a number too long to be one (a date and its time, a commit)
            numbers.push(name[to..stop].parse().unwrap_or(u64::MAX));
            to = stop;
            if !(matches!(b.get(to), Some(b'.' | b'-' | b'_')) && digit(to + 1)) {
                break;
            }
            to += 1;
        }
        let rest = &name[to..];
        let word = rest.trim_start_matches(|c: char| !c.is_alphanumeric());
        let (word, tail) = word.split_at(word.find(|c: char| !c.is_alphabetic()).unwrap_or(word.len()));
        let numbered = tail.trim_start_matches(['.', '-', '_']).starts_with(|c: char| c.is_ascii_digit());
        let series = &name[..if after_v(at) { at - 1 } else { at }];
        let often = series.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|w| OFTEN.contains(&w));
        let said = word.to_ascii_lowercase();
        let is = |of: &[&str]| of.contains(&said.as_str());
        let pre = often || is(PRE) || (numbered && is(PRE_LETTERS));
        let form = (!pre && rest.starts_with('-') && !word.is_empty() && !is(OUT)).then_some(word);
        Some(Version { series, numbers, rest, pre, form })
    }

    /// What it is a version of: its series, and in it what goes by dates (`20230401`) apart from what goes by versions.
    fn of_what(&self) -> (&'a str, bool) {
        (self.series, self.numbers.len() == 1 && self.numbers[0] >= 10_000_000)
    }

    /// One people wait for (`v1.2.0`), and not a patch of one (`v1.2.1`) nor what comes before it (`v1.2.0-rc.1`).
    pub fn notable(&self) -> bool {
        !self.pre && self.numbers.iter().skip(2).all(|n| *n == 0)
    }

    /// The name of a branch a version is kept up on, and not of work for it: `release/1.2`, `4.x`, `8-0-stable`.
    pub fn is_line(&self) -> bool {
        let sep = |c: char| !c.is_alphanumeric();
        let is = |text: &str, of: &[&str]| of.contains(&text.trim_matches(sep).to_ascii_lowercase().as_str());
        is(self.series, &["", "maint", "maintenance", "rel", "release", "releases", "stable", "support"])
            && is(self.rest, &["", "stable", "x"])
    }

    /// Which of two of a series comes after the other: `1.10` after `1.9`, `1.0` after `1.0-rc.2`.
    fn order(&self, other: &Self) -> Ordering {
        let long = self.numbers.len().max(other.numbers.len());
        let number = |v: &Self, i: usize| v.numbers.get(i).copied().unwrap_or(0);
        (0..long)
            .map(|i| number(self, i).cmp(&number(other, i)))
            .find(|o| o.is_ne())
            .unwrap_or_else(|| other.pre.cmp(&self.pre).then_with(|| natural(self.after(), other.after())))
    }

    /// What says which of two of the same numbers comes after the other: not the form it has.
    fn after(&self) -> &'a str {
        self.form.and_then(|form| Some(self.rest.split_once(form)?.1)).unwrap_or(self.rest)
    }
}

/// The order of two texts, their numbers by what they are worth: `rc.2` before `rc.10`.
fn natural(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    while !a.is_empty() && !b.is_empty() {
        let part = |s: &str| {
            let digits = s.starts_with(|c: char| c.is_ascii_digit());
            s.find(|c: char| c.is_ascii_digit() != digits).unwrap_or(s.len())
        };
        let ((x, a2), (y, b2)) = (a.split_at(part(a)), b.split_at(part(b)));
        let order = match (x.parse::<u64>(), y.parse::<u64>()) {
            (Ok(x), Ok(y)) => x.cmp(&y),
            _ => x.cmp(y),
        };
        if order.is_ne() {
            return order;
        }
        (a, b) = (a2, b2);
    }
    a.len().cmp(&b.len())
}

/// A tag, and the commit it is on.
#[derive(Debug, Clone)]
pub struct Tagged {
    pub name: String,
    pub commit: String,
    /// When that commit was made.
    pub at: i64,
}

/// A project's tags that are versions.
pub struct Versions<'a> {
    all: Vec<(&'a Tagged, Version<'a>)>,
    by_name: HashMap<&'a str, usize>,
}

impl<'a> Versions<'a> {
    pub fn of(tags: &'a [Tagged]) -> Self {
        let mut all: Vec<_> = tags.iter().filter_map(|t| Some((t, Version::of(&t.name)?))).collect();
        let mut with: HashMap<(&str, &str), HashSet<&[u64]>> = HashMap::new();
        for (_, v) in &all {
            if let Some(form) = v.form {
                with.entry((v.series, form)).or_default().insert(&v.numbers);
            }
        }
        let forms: HashSet<(&str, &str)> = with.into_iter().filter(|(_, of)| of.len() >= FORM).map(|(form, _)| form).collect();
        for (_, v) in &mut all {
            v.form = v.form.filter(|form| {
                let is = forms.contains(&(v.series, form));
                v.pre |= !is;
                is
            });
        }
        let by_name = all.iter().enumerate().map(|(i, (t, _))| (t.name.as_str(), i)).collect();
        Versions { all, by_name }
    }

    /// This tag's version; none for a name that is none (`stable`).
    pub fn get(&self, name: &str) -> Option<&Version<'a>> {
        self.by_name.get(name).map(|i| &self.all[*i].1)
    }

    /// The last of these by its number; of several names for one version, the one that says the most (`v1.2.0`, not
    /// `v1.2`), and not one of its forms (`v1.2.0-ee`).
    fn last<'b>(among: impl Iterator<Item = &'b (&'a Tagged, Version<'a>)>) -> Option<&'a Tagged>
    where
        'a: 'b,
    {
        let most = |a: &Version, b: &Version| a.numbers.len().cmp(&b.numbers.len()).then_with(|| b.form.cmp(&a.form));
        among.max_by(|(_, a), (_, b)| a.order(b).then_with(|| most(a, b))).map(|(t, _)| *t)
    }

    /// The version this tag comes after: of its series, the last by its number among those that were
    /// there before it. What is not out yet is passed over, unless it is one itself or there is nothing else.
    pub fn before(&self, name: &str) -> Option<&'a Tagged> {
        let (tag, version) = &self.all[*self.by_name.get(name)?];
        // `v4`, moved to each `v4.x.y`, stands for the one it is at
        let like = |v: &Version| v.of_what() == version.of_what() && v.pre == version.pre && v.form == version.form;
        let named = self.all.iter().filter(|(t, v)| t.commit == tag.commit && like(v));
        let version = named.map(|(_, v)| v).max_by_key(|v| v.numbers.len()).unwrap_or(version);
        let older = |(t, v): &&(&Tagged, Version)| {
            v.of_what() == version.of_what() && t.commit != tag.commit && t.at <= tag.at && v.order(version).is_lt()
        };
        let out = |v: &Version| version.pre || !v.pre;
        let last = |fits: &dyn Fn(&Version) -> bool| Self::last(self.all.iter().filter(older).filter(|(_, v)| fits(v)));
        // of its form first
        last(&|v| out(v) && v.form == version.form).or_else(|| last(&out)).or_else(|| last(&|_| true))
    }

    /// The last version of the project, by its number, in the series most of its last ones are of. None
    /// when there is no such series: a repository of several packages, each with its own versions, has no
    /// last one. What is not out yet counts only where nothing is.
    pub fn newest(&self) -> Option<&'a Tagged> {
        let out = self.all.iter().any(|(_, v)| !v.pre);
        let mut recent: Vec<_> = self.all.iter().filter(|(_, v)| !(out && v.pre)).collect();
        recent.sort_by_key(|(t, _)| std::cmp::Reverse(t.at));
        recent.truncate(RECENT);
        let mut series: HashMap<(&str, bool), usize> = HashMap::new();
        for (_, v) in &recent {
            *series.entry(v.of_what()).or_default() += 1;
        }
        let (series, _) = series.into_iter().find(|(_, n)| n * 2 > recent.len())?;
        Self::last(self.all.iter().filter(|(_, v)| v.of_what() == series && !(out && v.pre)))
    }
}

/// The version each of these commits is, by the tags on them (a tag and its commit). None where no tag is one (`stable`),
/// nor where they are versions of several things (`api-v1.2.0` and `web-v3.0.0`).
pub fn of_commits(tags: Vec<(String, String)>) -> HashMap<String, String> {
    let mut on: HashMap<String, Vec<Tagged>> = HashMap::new();
    for (name, commit) in tags {
        on.entry(commit.clone()).or_default().push(Tagged { name, commit, at: 0 });
    }
    let version = |tags: &[Tagged]| {
        let versions = Versions::of(tags);
        let out = versions.all.iter().any(|(_, v)| !v.pre);
        let among = || versions.all.iter().filter(|(_, v)| !(out && v.pre));
        let of_what: HashSet<_> = among().map(|(_, v)| v.of_what()).collect();
        (of_what.len() == 1).then(|| Versions::last(among()))?.map(|t| t.name.clone())
    };
    on.into_iter().filter_map(|(commit, tags)| Some((commit, version(&tags)?))).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(name: &str) -> (&str, Vec<u64>, &str, bool) {
        let v = Version::of(name).unwrap();
        (v.series, v.numbers, v.rest, v.pre)
    }

    #[test]
    fn tags_are_read_as_versions() {
        assert_eq!(read("v1.2.0"), ("", vec![1, 2, 0], "", false));
        assert_eq!(read("1.2"), ("", vec![1, 2], "", false));
        assert_eq!(read("v4"), ("", vec![4], "", false));
        assert_eq!(read("v2.0.0-rc.1"), ("", vec![2, 0, 0], "-rc.1", true));
        assert_eq!(read("go1.22rc1"), ("go", vec![1, 22], "rc1", true));
        assert_eq!(read("astro@5.1.0"), ("astro@", vec![5, 1, 0], "", false));
        assert_eq!(read("@acme/ui@0.3.1"), ("@acme/ui@", vec![0, 3, 1], "", false));
        assert_eq!(read("release-v1.4"), ("release-", vec![1, 4], "", false));
        // a number in the name of the thing is not its version
        assert_eq!(read("python3-1.2.0"), ("python3-", vec![1, 2, 0], "", false));
        assert_eq!(read("oauth2-v3"), ("oauth2-", vec![3], "", false));
        // Ruby's, a date's, a build's
        assert_eq!(read("v3_3_0_rc1"), ("", vec![3, 3, 0], "_rc1", true));
        assert_eq!(read("release/2024-10-03"), ("release/", vec![2024, 10, 3], "", false));
        assert_eq!(read("build-1234"), ("build-", vec![1234], "", false));
        // not before it, after it
        assert_eq!(read("1.0.post1"), ("", vec![1, 0], ".post1", false));
        // a letter is a patch, but before a number
        assert_eq!(read("3.5a"), ("", vec![3, 5], "a", false));
        assert_eq!(read("1.0.2u"), ("", vec![1, 0, 2], "u", false));
        assert_eq!(read("1.0b2"), ("", vec![1, 0], "b2", true));
        assert_eq!(read("5.0.0-M3"), ("", vec![5, 0, 0], "-M3", true));
        // of every day, and not the product called next
        assert_eq!(read("nightly-2024-12-03"), ("nightly-", vec![2024, 12, 3], "", true));
        assert_eq!(read("next@15.1.0"), ("next@", vec![15, 1, 0], "", false));
        assert_eq!(read("rev1.2"), ("rev", vec![1, 2], "", false));
        assert_eq!(read("20241003123456789012345"), ("", vec![u64::MAX], "", false));
        assert!(Version::of("stable").is_none());
        assert!(Version::of("").is_none());
        // letters that are not ASCII around the number
        assert_eq!(read("été-1.0-bêta"), ("été-", vec![1, 0], "-bêta", false));
    }

    #[test]
    fn versions_follow_their_numbers() {
        let after = |a: &str, b: &str| Version::of(a).unwrap().order(&Version::of(b).unwrap());
        assert_eq!(after("v1.10.0", "v1.9.0"), Ordering::Greater);
        assert_eq!(after("v1.0", "v1.0.0"), Ordering::Equal);
        assert_eq!(after("v1.0.0", "v1.0.0-rc.2"), Ordering::Greater);
        assert_eq!(after("v1.0.0-rc.10", "v1.0.0-rc.9"), Ordering::Greater);
        assert_eq!(after("v1.0.0-rc.1", "v1.0.0-beta.4"), Ordering::Greater);
        assert_eq!(after("1.0.post1", "1.0"), Ordering::Greater);
    }

    #[test]
    fn a_commit_goes_by_its_version() {
        let on = |tags: &[&str]| of_commits(tags.iter().map(|t| (t.to_string(), "c1".into())).collect()).remove("c1");
        assert_eq!(on(&["v1.2.0"]).as_deref(), Some("v1.2.0"));
        assert_eq!(on(&["latest", "v1.2", "v1.2.0"]).as_deref(), Some("v1.2.0"));
        assert_eq!(on(&["v1.2.0", "v1.2.0-rc.3"]).as_deref(), Some("v1.2.0"));
        assert_eq!(on(&["v1.2.0-rc.3", "v1.2.0-rc.2"]).as_deref(), Some("v1.2.0-rc.3"));
        assert_eq!(on(&["nightly-2024-12-03", "v1.2.0"]).as_deref(), Some("v1.2.0"));
        // a tag that moves names nothing, and two packages are not one
        assert_eq!(on(&["stable"]), None);
        assert_eq!(on(&["api-v1.2.0", "web-v3.0.0"]), None);
        // each commit has its own
        let two = of_commits(vec![("v1.0.0".into(), "c1".into()), ("v1.1.0".into(), "c2".into())]);
        assert_eq!((two["c1"].as_str(), two["c2"].as_str()), ("v1.0.0", "v1.1.0"));
    }

    #[test]
    fn a_version_people_wait_for() {
        let notable = |name: &str| Version::of(name).unwrap().notable();
        assert!(notable("v1.2.0") && notable("v1.2") && notable("v4") && notable("2024.12.0"));
        assert!(!notable("v1.2.1") && !notable("v1.2.0-rc.1") && !notable("v1.2.0-1"));
    }

    #[test]
    fn a_branch_a_version_is_kept_up_on() {
        let line = |name: &str| Version::of(name).unwrap().is_line();
        for name in ["release/1.2", "release-1.31", "v4", "4.x", "1.2.x", "8-0-stable", "REL_17_STABLE", "stable/2024.1"] {
            assert!(line(name), "{name}");
        }
        for name in ["123-fix-login", "issue-123", "release/1.2-notes", "bump-axum-0.8", "feat/v2"] {
            assert!(!line(name), "{name}");
        }
    }

    fn tags(list: &[(&str, &str, i64)]) -> Vec<Tagged> {
        list.iter().map(|(name, commit, at)| Tagged { name: name.to_string(), commit: commit.to_string(), at: *at }).collect()
    }

    #[test]
    fn each_comes_after_the_last_one_there_was() {
        let t = tags(&[
            ("v1.0.0", "a", 1),
            ("v1.1.0-rc.1", "b", 2),
            ("v1.1.0-rc.2", "c", 3),
            ("v1.1.0", "d", 4),
            // 1.0 goes on, on a branch of its own
            ("v1.0.1", "e", 5),
            ("v1.2.0", "f", 6),
            ("v1.1.1", "g", 7),
            ("docs-v1", "h", 8),
            ("nightly", "i", 9),
        ]);
        let v = Versions::of(&t);
        let before = |name: &str| v.before(name).map(|t| t.name.as_str());
        assert_eq!(before("v1.0.0"), None);
        assert_eq!(before("v1.1.0-rc.1"), Some("v1.0.0"));
        assert_eq!(before("v1.1.0-rc.2"), Some("v1.1.0-rc.1"));
        // all it brings to those who had the last one out
        assert_eq!(before("v1.1.0"), Some("v1.0.0"));
        assert_eq!(before("v1.0.1"), Some("v1.0.0"));
        // not 1.1.1, which was not there yet
        assert_eq!(before("v1.2.0"), Some("v1.1.0"));
        assert_eq!(before("v1.1.1"), Some("v1.1.0"));
        assert_eq!(before("docs-v1"), None);
        assert_eq!(before("nightly"), None);
        assert_eq!(v.newest().unwrap().name, "v1.2.0");
    }

    #[test]
    fn a_name_that_moves_stands_for_the_version_it_is_at() {
        let t = tags(&[("v4.1.0", "a", 1), ("v4.2.0", "b", 2), ("v4", "b", 2), ("v4.2", "b", 2), ("v5.0.0-beta.1", "c", 3)]);
        let v = Versions::of(&t);
        for name in ["v4", "v4.2", "v4.2.0"] {
            assert_eq!(v.before(name).unwrap().name, "v4.1.0", "{name}");
        }
        assert_eq!(v.before("v5.0.0-beta.1").unwrap().name, "v4.2.0");
        assert_eq!(v.newest().unwrap().name, "v4.2.0");
    }

    #[test]
    fn a_word_of_its_own_is_not_out_unless_the_others_have_it() {
        let t = tags(&[("v1.4.0", "a", 1), ("v2.0.0-gpu", "b", 2), ("v2.0.0-testing", "c", 3), ("v1.4.1-hotfix", "d", 4)]);
        let v = Versions::of(&t);
        let pre = |name: &str| v.get(name).unwrap().pre;
        assert!(pre("v2.0.0-gpu") && pre("v2.0.0-testing") && !pre("v1.4.1-hotfix"));
        assert_eq!(v.newest().unwrap().name, "v1.4.1-hotfix");
        assert_eq!(v.before("v2.0.0-gpu").unwrap().name, "v1.4.0");

        // two forms of each version, on commits of their own; and a third one, tried once
        let mut list = vec![];
        for n in 0..3 {
            for (form, at) in [("", n * 2), ("-ee", n * 2 + 1)] {
                list.push((format!("v17.{n}.0{form}"), format!("c{at}"), at));
            }
        }
        list.push(("v17.3.0-ce".to_string(), "x".to_string(), 9));
        let list: Vec<_> = list.iter().map(|(n, c, at)| (n.as_str(), c.as_str(), *at)).collect();
        let t = tags(&list);
        let v = Versions::of(&t);
        assert_eq!(v.newest().unwrap().name, "v17.2.0");
        assert_eq!(v.before("v17.2.0-ee").unwrap().name, "v17.1.0-ee");
        assert_eq!(v.before("v17.2.0").unwrap().name, "v17.1.0");
        // the first of its form comes after the last version, whatever its form
        assert_eq!(v.before("v17.0.0-ee").map(|t| &*t.name), None);
        assert_eq!(v.before("v17.3.0-ce").unwrap().name, "v17.2.0");
        assert!(v.get("v17.2.0-ee").unwrap().notable() && !v.get("v17.3.0-ce").unwrap().notable());
    }

    #[test]
    fn dates_are_no_versions_among_versions() {
        let t = tags(&[("20230401", "a", 1), ("v1.2.0", "b", 2), ("20230501", "c", 3), ("v1.3.0", "d", 4), ("v1.4.0", "e", 5)]);
        let v = Versions::of(&t);
        assert_eq!(v.newest().unwrap().name, "v1.4.0");
        assert_eq!(v.before("v1.3.0").unwrap().name, "v1.2.0");
        assert_eq!(v.before("20230501").unwrap().name, "20230401");
        // on their own, they are
        let t = tags(&[("20230401", "a", 1), ("20230501", "b", 2)]);
        assert_eq!(Versions::of(&t).newest().unwrap().name, "20230501");
    }

    #[test]
    fn with_nothing_out_what_is_not_counts() {
        let t = tags(&[("v1.0.0-beta.1", "a", 1), ("v1.0.0-beta.2", "b", 2)]);
        assert_eq!(Versions::of(&t).newest().unwrap().name, "v1.0.0-beta.2");
        let t = tags(&[("v1.0.0-beta.1", "a", 1), ("v1.0.0-beta.2", "b", 2), ("v1.0.0", "c", 3)]);
        assert_eq!(Versions::of(&t).before("v1.0.0").unwrap().name, "v1.0.0-beta.2");
    }

    #[test]
    fn the_last_version_is_of_the_name_in_use() {
        // a name given up, however many versions it had, and what is made every day
        let mut list = vec![("svelte@5.0.0", "x", 500), ("svelte@5.1.0", "y", 600), ("v4.2.19", "z", 550)];
        let old: Vec<(String, String)> = (0..50).map(|i| (format!("v3.{i}.0"), format!("o{i}"))).collect();
        let daily: Vec<(String, String)> = (0..50).map(|i| (format!("nightly-2026-1-{i}"), format!("n{i}"))).collect();
        list.extend(old.iter().enumerate().map(|(i, (n, c))| (n.as_str(), c.as_str(), i as i64)));
        assert_eq!(Versions::of(&tags(&list)).newest().unwrap().name, "v4.2.19");
        let new: Vec<(String, String)> = (2..20).map(|i| (format!("svelte@5.{i}.0"), format!("s{i}"))).collect();
        list.extend(new.iter().enumerate().map(|(i, (n, c))| (n.as_str(), c.as_str(), 700 + i as i64)));
        list.extend(daily.iter().enumerate().map(|(i, (n, c))| (n.as_str(), c.as_str(), 800 + i as i64)));
        assert_eq!(Versions::of(&tags(&list)).newest().unwrap().name, "svelte@5.19.0");
    }

    #[test]
    fn several_packages_have_no_last_version() {
        let t = tags(&[("ui@1.0.0", "a", 1), ("api@1.0.0", "b", 2), ("ui@1.1.0", "c", 3), ("api@1.0.1", "d", 4)]);
        let v = Versions::of(&t);
        assert_eq!(v.before("ui@1.1.0").unwrap().name, "ui@1.0.0");
        assert!(v.newest().is_none());
    }
}
