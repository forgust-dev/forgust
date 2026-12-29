//! Does an event start a workflow? `on:` filters follow GitHub's rules:
//! `*` stays within a `/` segment, `**` crosses them, a `!pattern` later in
//! the list excludes again, and a path filter passes when one changed file
//! passes (`paths`) or when one changed file isn't ignored (`paths-ignore`).

use std::str::FromStr as _;

pub use croner::Cron;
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

/// A cron line of five fields (minute, hour, day of month, month, day of
/// week), as every schedule reads it: `croner`'s way, and `5/10` too, from 5
/// on, like GitHub.
pub fn read_cron(cron: &str) -> Result<Cron, String> {
    let fields: Vec<&str> = cron.split_whitespace().collect();
    if fields.len() != 5 {
        return Err(format!("`{cron}`: a cron line has 5 fields (minute hour day month weekday), e.g. `0 3 * * *`"));
    }
    let line: Vec<String> = fields.iter().zip([59, 23, 31, 12, 6]).map(|(f, last)| steps_to_the_end(f, last)).collect();
    Cron::from_str(&line.join(" ")).map_err(|e| format!("`{cron}`: {e}"))
}

/// A field whose steps from one value (`5/10`) go to its `last` (`5-59/10`),
/// which `croner` wants said.
fn steps_to_the_end(field: &str, last: u32) -> String {
    let item = |item: &str| match item.split_once('/') {
        // Sunday's other number, past the last day
        Some(("7", step)) if last == 6 => format!("7-7/{step}"),
        Some((from, step)) if !from.is_empty() && from.chars().all(|c| c.is_ascii_alphanumeric()) => format!("{from}-{last}/{step}"),
        _ => item.to_owned(),
    };
    field.split(',').map(item).collect::<Vec<_>>().join(",")
}

/// Whether schedules can run by `cron`: it reads ([`read_cron`]), and some
/// date matches it.
pub fn check_cron(cron: &str) -> Result<(), String> {
    let line = read_cron(cron)?;
    // from a fixed date: the same line is always as good
    match line.find_next_occurrence(&chrono::DateTime::UNIX_EPOCH, false) {
        Ok(_) => Ok(()),
        Err(_) => Err(format!("`{cron}`: no date matches it, it would never run")),
    }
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
        // what the schedules' own reader refuses, or finds no date for
        assert!(check_cron("+5 * * * *").is_err());
        assert!(check_cron("0 0 31 2 *").unwrap_err().contains("no date matches it"));
        assert!(check_cron("0 0 29 2 *").is_ok());
        assert!(check_cron("0 0 L * *").is_ok());
    }

    #[test]
    fn cron_steps_from_a_value() {
        // the same times as the line that says where the steps end
        let times = |cron: &str| {
            let line = read_cron(cron).unwrap();
            line.iter_after(chrono::DateTime::UNIX_EPOCH).take(50).collect::<Vec<_>>()
        };
        for (short, long) in [
            ("5/10 * * * *", "5,15,25,35,45,55 * * * *"),
            ("20/15 * * * *", "20,35,50 * * * *"),
            ("0 8/6 * * *", "0 8,14,20 * * *"),
            ("0 0 10/10 * *", "0 0 10,20,30 * *"),
            ("0 0 1 3/4 *", "0 0 1 3,7,11 *"),
            ("0 0 1 mar/4 *", "0 0 1 3,7,11 *"),
            ("0 0 * * 1/2", "0 0 * * 1,3,5"),
            ("0 0 * * MON/2", "0 0 * * 1,3,5"),
            ("0 0 * * 7/2", "0 0 * * 0"),
            ("1,30/20 * * * *", "1,30,50 * * * *"),
        ] {
            assert_eq!(times(short), times(long), "{short}");
        }
        for bad in ["60/10 * * * *", "5/0 * * * *", "5/ * * * *", "/5 * * * *", "x/5 * * * *", "0 0 * * 8/2"] {
            assert!(check_cron(bad).unwrap_err().contains(&format!("`{bad}`")), "{bad}");
        }
    }
}
