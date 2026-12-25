//! Does an event start a workflow? `on:` filters follow GitHub's rules:
//! `*` stays within a `/` segment, `**` crosses them, a `!pattern` later in
//! the list excludes again, and a path filter passes when one changed file
//! passes (`paths`) or when one changed file isn't ignored (`paths-ignore`).

use globset::{Glob, GlobBuilder, GlobMatcher};
use serde::{Deserialize, Serialize};

use crate::model::{MergeRequestAction, RefFilter, Workflow};

/// The ref a pipeline is for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "name", rename_all = "snake_case")]
pub enum GitRef {
    Branch(String),
    Tag(String),
}

impl GitRef {
    /// From `refs/heads/x` or `refs/tags/x`.
    pub fn parse(full: &str) -> Option<Self> {
        if let Some(b) = full.strip_prefix("refs/heads/") {
            Some(Self::Branch(b.to_owned()))
        } else {
            full.strip_prefix("refs/tags/").map(|t| Self::Tag(t.to_owned()))
        }
    }

    pub fn short(&self) -> &str {
        match self {
            Self::Branch(n) | Self::Tag(n) => n,
        }
    }

    pub fn full(&self) -> String {
        match self {
            Self::Branch(n) => format!("refs/heads/{n}"),
            Self::Tag(n) => format!("refs/tags/{n}"),
        }
    }
}

/// What happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    /// A push of a branch or a tag. `changed`: the files the push changed,
    /// when known (not for a new branch).
    Push {
        git_ref: GitRef,
        changed: Option<Vec<String>>,
    },
    MergeRequest {
        target_branch: String,
        action: MergeRequestAction,
        changed: Option<Vec<String>>,
    },
    /// One of the workflow's `schedule:` lines came due.
    Schedule {
        cron: String,
    },
    /// Someone pressed Run.
    Manual,
    /// A trigger token.
    Api,
    /// Another workflow of this commit ended.
    Workflow {
        name: String,
        conclusion: String,
    },
}

impl Event {
    /// The files a push or merge request changed, when they were read.
    pub fn changed(&self) -> Option<&[String]> {
        match self {
            Event::Push { changed, .. } | Event::MergeRequest { changed, .. } => changed.as_deref(),
            _ => None,
        }
    }

    /// The `event` expressions see.
    pub fn name(&self) -> &'static str {
        match self {
            Event::Push { git_ref: GitRef::Branch(_), .. } => "push",
            Event::Push { git_ref: GitRef::Tag(_), .. } => "tag",
            Event::MergeRequest { .. } => "merge_request",
            Event::Schedule { .. } => "schedule",
            Event::Manual => "manual",
            Event::Api => "api",
            Event::Workflow { .. } => "workflow",
        }
    }
}

impl Workflow {
    /// Whether `event` starts this workflow.
    pub fn triggered_by(&self, event: &Event) -> bool {
        let on = &self.on;
        match event {
            Event::Push { git_ref: GitRef::Branch(b), changed } => on.push.as_ref().is_some_and(|f| {
                let ref_ok = match (&f.branches, &f.branches_ignore) {
                    (Some(p), _) => matches_list(p, b),
                    (None, Some(p)) => !matches_list(p, b),
                    // only tag filters: branch pushes don't count
                    (None, None) => f.tags.is_none() && f.tags_ignore.is_none(),
                };
                ref_ok && paths_ok(f.paths.as_deref(), f.paths_ignore.as_deref(), changed.as_deref())
            }),
            Event::Push { git_ref: GitRef::Tag(t), .. } => {
                // `push` takes the tags its tag filters let through, none without
                // them (a bare `on: push` is for branches); `tag` takes every tag
                let by = |f: &RefFilter, needs_filter: bool| match (&f.tags, &f.tags_ignore) {
                    (Some(p), _) => matches_list(p, t),
                    (None, Some(p)) => !matches_list(p, t),
                    (None, None) => !needs_filter,
                };
                on.push.as_ref().is_some_and(|f| by(f, true)) || on.tag.as_ref().is_some_and(|f| by(f, false))
            }
            Event::MergeRequest { target_branch, action, changed } => on.merge_request.as_ref().is_some_and(|f| {
                let ref_ok = match (&f.branches, &f.branches_ignore) {
                    (Some(p), _) => matches_list(p, target_branch),
                    (None, Some(p)) => !matches_list(p, target_branch),
                    (None, None) => true,
                };
                let type_ok = f.types.is_empty() || f.types.contains(action);
                ref_ok && type_ok && paths_ok(f.paths.as_deref(), f.paths_ignore.as_deref(), changed.as_deref())
            }),
            Event::Schedule { cron } => on.schedule.iter().any(|c| c.cron == *cron),
            Event::Manual => on.manual.is_some(),
            Event::Api => on.api,
            Event::Workflow { name, conclusion } => on.workflow.as_ref().is_some_and(|f| {
                f.workflows.iter().any(|w| w == name) && (f.conclusions.is_empty() || f.conclusions.iter().any(|c| c == conclusion))
            }),
        }
    }
}

fn glob(pattern: &str) -> Result<GlobMatcher, globset::Error> {
    GlobBuilder::new(pattern).literal_separator(true).backslash_escape(true).build().map(|g: Glob| g.compile_matcher())
}

/// Whether a filter pattern is valid.
pub fn check_pattern(p: &str) -> Result<(), String> {
    let body = p.strip_prefix('!').unwrap_or(p);
    if body.is_empty() {
        return Err("an empty pattern".into());
    }
    glob(body).map(|_| ()).map_err(|e| format!("`{p}` is not a valid pattern: {}", e.kind()))
}

/// A filter's patterns, compiled once. Invalid patterns never match.
struct Patterns(Vec<(bool, GlobMatcher)>);

impl Patterns {
    fn new(patterns: &[String]) -> Self {
        Self(
            patterns
                .iter()
                .filter_map(|p| {
                    let (negated, body) = match p.strip_prefix('!') {
                        Some(b) => (true, b),
                        None => (false, p.as_str()),
                    };
                    glob(body).ok().map(|g| (negated, g))
                })
                .collect(),
        )
    }

    /// The last pattern that matches decides; `!` patterns exclude.
    fn is_match(&self, s: &str) -> bool {
        self.0.iter().rev().find(|(_, g)| g.is_match(s)).is_some_and(|(negated, _)| !negated)
    }
}

fn matches_list(patterns: &[String], s: &str) -> bool {
    Patterns::new(patterns).is_match(s)
}

pub(crate) fn paths_ok(paths: Option<&[String]>, ignore: Option<&[String]>, changed: Option<&[String]>) -> bool {
    let Some(changed) = changed else { return true };
    match (paths, ignore) {
        (Some(p), _) => {
            let p = Patterns::new(p);
            changed.iter().any(|f| p.is_match(f))
        }
        (None, Some(i)) => {
            let i = Patterns::new(i);
            changed.iter().any(|f| !i.is_match(f))
        }
        (None, None) => true,
    }
}

/// Whether a job's `exists:` finds one of the commit's `files`.
pub(crate) fn exists_ok(patterns: &[String], files: &[String]) -> bool {
    let patterns = Patterns::new(patterns);
    files.iter().any(|f| patterns.is_match(f))
}

/// Five cron fields (minute, hour, day of month, month, day of week).
pub fn check_cron(cron: &str) -> Result<(), String> {
    const FIELDS: [(&str, u32, u32); 5] =
        [("minute", 0, 59), ("hour", 0, 23), ("day of month", 1, 31), ("month", 1, 12), ("day of week", 0, 7)];
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    const DAYS: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];
    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!("`{cron}`: a cron line has 5 fields (minute hour day month weekday), e.g. `0 3 * * *`"));
    }
    for (i, (field, (what, min, max))) in fields.iter().zip(FIELDS).enumerate() {
        let num = |s: &str| -> Result<u32, String> {
            let lower = s.to_ascii_lowercase();
            let named = match i {
                3 => MONTHS.iter().position(|m| *m == lower).map(|p| p as u32 + 1),
                4 => DAYS.iter().position(|d| *d == lower).map(|p| p as u32),
                _ => None,
            };
            let n = named.or_else(|| s.parse().ok()).ok_or_else(|| format!("`{cron}`: `{s}` is not a valid {what}"))?;
            if (min..=max).contains(&n) { Ok(n) } else { Err(format!("`{cron}`: the {what} goes from {min} to {max}")) }
        };
        for item in field.split(',') {
            let (range, step) = match item.split_once('/') {
                Some((r, s)) => (r, Some(s)),
                None => (item, None),
            };
            if let Some(s) = step
                && !s.parse::<u32>().is_ok_and(|s| s > 0)
            {
                return Err(format!("`{cron}`: `/{s}` is not a valid step"));
            }
            if range != "*" {
                match range.split_once('-') {
                    Some((a, b)) => {
                        if num(a)? > num(b)? {
                            return Err(format!("`{cron}`: the range `{range}` goes backwards"));
                        }
                    }
                    None => {
                        num(range)?;
                    }
                }
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns() {
        let l = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(matches_list(&l(&["main"]), "main"));
        assert!(matches_list(&l(&["release/*"]), "release/1.0"));
        assert!(!matches_list(&l(&["release/*"]), "release/1.0/hotfix"));
        assert!(matches_list(&l(&["release/**"]), "release/1.0/hotfix"));
        assert!(!matches_list(&l(&["release/**", "!release/**-alpha"]), "release/2-alpha"));
        assert!(matches_list(&l(&["!x", "*"]), "x"));
        assert!(check_pattern("[").is_err());
        assert!(check_pattern("!").is_err());
    }

    #[test]
    fn paths() {
        let docs = vec!["docs/**".to_string()];
        let changed = |f: &[&str]| f.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert!(!paths_ok(None, Some(&docs), Some(&changed(&["docs/a.md"]))));
        assert!(paths_ok(None, Some(&docs), Some(&changed(&["docs/a.md", "src/main.rs"]))));
        assert!(paths_ok(Some(&docs), None, Some(&changed(&["docs/a.md", "src/main.rs"]))));
        assert!(!paths_ok(Some(&docs), None, Some(&changed(&["src/main.rs"]))));
        assert!(paths_ok(Some(&docs), None, None));
    }

    #[test]
    fn cron() {
        assert!(check_cron("0 3 * * *").is_ok());
        assert!(check_cron("*/15 9-17 * jan-dec mon-fri").is_ok());
        assert!(check_cron("0 3 * *").is_err());
        assert!(check_cron("60 3 * * *").is_err());
        assert!(check_cron("0 3 * * 8").is_err());
        assert!(check_cron("5-1 * * * *").is_err());
        assert!(check_cron("*/0 * * * *").is_err());
    }
}
