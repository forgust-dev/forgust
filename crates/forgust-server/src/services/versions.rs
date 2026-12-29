//! A project's tags read as versions, and the version each one comes after.
//!
//! By their numbers rather than by the commits they share: many projects tag on branches of their own
//! (`v1.31.0` on `release-1.31`), where the version before (`v1.30.3`) is no ancestor of the next.

use std::cmp::Ordering;
use std::collections::HashMap;

/// The words of what is not out yet: `v2.0.0-rc.1`, `1.0a1`, `15.2.0-canary.31`.
const PRE: &[&str] = &[
    "a",
    "alpha",
    "b",
    "beta",
    "c",
    "canary",
    "cr",
    "dev",
    "ea",
    "experimental",
    "insiders",
    "m",
    "milestone",
    "next",
    "nightly",
    "pre",
    "preview",
    "rc",
    "snapshot",
    "unstable",
];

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
        let word = &word[..word.find(|c: char| !c.is_alphabetic()).unwrap_or(word.len())];
        let series = &name[..if after_v(at) { at - 1 } else { at }];
        let often = series.to_ascii_lowercase().split(|c: char| !c.is_ascii_alphanumeric()).any(|w| OFTEN.contains(&w));
        let pre = often || PRE.contains(&word.to_ascii_lowercase().as_str());
        Some(Version { series, numbers, rest, pre })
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
            .unwrap_or_else(|| other.pre.cmp(&self.pre).then_with(|| natural(self.rest, other.rest)))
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
        let all: Vec<_> = tags.iter().filter_map(|t| Some((t, Version::of(&t.name)?))).collect();
        let by_name = all.iter().enumerate().map(|(i, (t, _))| (t.name.as_str(), i)).collect();
        Versions { all, by_name }
    }

    /// The last of these by its number, the name that says the most of two for one version (`v1.2.0`, not `v1.2`).
    fn last<'b>(among: impl Iterator<Item = &'b (&'a Tagged, Version<'a>)>) -> Option<&'a Tagged>
    where
        'a: 'b,
    {
        among.max_by(|(_, a), (_, b)| a.order(b).then(a.numbers.len().cmp(&b.numbers.len()))).map(|(t, _)| *t)
    }

    /// The version this tag comes after: of its series, the last by its number among those that were
    /// there before it. What is not out yet is passed over, unless it is one itself or there is nothing else.
    pub fn before(&self, name: &str) -> Option<&'a Tagged> {
        let (tag, version) = &self.all[*self.by_name.get(name)?];
        // `v4`, moved to each `v4.x.y`, stands for the one it is at
        let named = self.all.iter().filter(|(t, v)| t.commit == tag.commit && v.series == version.series && v.pre == version.pre);
        let version = named.map(|(_, v)| v).max_by_key(|v| v.numbers.len()).unwrap_or(version);
        let older = |(t, v): &&(&Tagged, Version)| {
            v.series == version.series && t.commit != tag.commit && t.at <= tag.at && v.order(version).is_lt()
        };
        let out = Self::last(self.all.iter().filter(older).filter(|(_, v)| version.pre || !v.pre));
        out.or_else(|| Self::last(self.all.iter().filter(older)))
    }

    /// The last version of the project, by its number, in the series most of its last ones are of. None
    /// when there is no such series: a repository of several packages, each with its own versions, has no
    /// last one. What is not out yet counts only where nothing is.
    pub fn newest(&self) -> Option<&'a Tagged> {
        let out = self.all.iter().any(|(_, v)| !v.pre);
        let mut recent: Vec<_> = self.all.iter().filter(|(_, v)| !(out && v.pre)).collect();
        recent.sort_by_key(|(t, _)| std::cmp::Reverse(t.at));
        recent.truncate(RECENT);
        let mut series: HashMap<&str, usize> = HashMap::new();
        for (_, v) in &recent {
            *series.entry(v.series).or_default() += 1;
        }
        let (series, _) = series.into_iter().find(|(_, n)| n * 2 > recent.len())?;
        Self::last(self.all.iter().filter(|(_, v)| v.series == series && !(out && v.pre)))
    }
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
    fn a_version_people_wait_for() {
        let notable = |name: &str| Version::of(name).unwrap().notable();
        assert!(notable("v1.2.0") && notable("v1.2") && notable("v4") && notable("2024.12.0"));
        assert!(!notable("v1.2.1") && !notable("v1.2.0-rc.1"));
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
