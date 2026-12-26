//! The bot's labels on merge requests (ADR-0026), by the `[labels]` rules of
//! `.forgust/bot.toml` on the target branch: the paths it changes, its size
//! (`size/XS` … `size/XL`) and the conventional-commit type of its title.
//!
//! Looked at when a merge request is opened, when its source branch moves,
//! and when its title or target changes. The bot remembers what the rules
//! asked for: a label is put on when a rule starts to ask for it, and taken
//! off when none does any more. So `size/S` gives way to `size/M`, and a
//! label somebody took off by hand is not put back at the next push. A label
//! that was on already when a rule started to ask for it is a person's: the
//! bot never takes it off.

use std::collections::{BTreeMap, BTreeSet};

use forgust_db::merge_requests::MergeRequest;
use forgust_db::projects::Project;
use serde_json::json;

use super::config::LabelRules;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// The type of a conventional-commit title, lowercase: `feat` of
/// `Draft: feat(api)!: add a thing`.
pub fn title_type(title: &str) -> Option<String> {
    conventional(title).map(|(kind, _)| kind)
}

/// Whether what uses it must change, as Conventional Commits say it: a `!` before the title's
/// colon, or a line of the message that starts with `BREAKING CHANGE:`.
pub fn is_breaking(title: &str, message: &str) -> bool {
    conventional(title).is_some_and(|(_, breaking)| breaking)
        || message.lines().any(|l| ["BREAKING CHANGE:", "BREAKING-CHANGE:"].iter().any(|b| l.starts_with(b)))
}

/// A conventional-commit title's type, lowercase, and whether a `!` follows it.
fn conventional(title: &str) -> Option<(String, bool)> {
    let mut t = title.trim_start();
    for prefix in crate::services::mr::DRAFT_PREFIXES {
        if t.get(..prefix.len()).is_some_and(|p| p.eq_ignore_ascii_case(prefix)) {
            t = t[prefix.len()..].trim_start();
            break;
        }
    }
    let (head, rest) = t.split_once(':')?;
    // `feat:x` and `http://…` are no types
    if !rest.starts_with(' ') {
        return None;
    }
    let (head, breaking) = head.strip_suffix('!').map_or((head, false), |h| (h, true));
    let kind = match head.split_once('(') {
        Some((kind, scope)) if scope.ends_with(')') && !scope[..scope.len() - 1].contains(['(', ')']) => kind,
        Some(_) => return None,
        None => head,
    };
    (!kind.is_empty() && kind.chars().all(|c| c.is_ascii_alphabetic())).then(|| (kind.to_ascii_lowercase(), breaking))
}

/// The labels the rules ask for.
pub fn wanted(rules: &LabelRules, title: &str, paths: &[String], lines: u32) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (label, patterns) in &rules.paths {
        let globs: Vec<_> = patterns.iter().flat_map(|p| crate::services::codeowners::matchers(p)).collect();
        if paths.iter().any(|path| globs.iter().any(|g| g.is_match(path))) {
            out.insert(label.clone());
        }
    }
    if let Some(sizes) = &rules.size {
        out.insert(sizes.label(lines).to_string());
    }
    if let Some(label) = title_type(title).and_then(|t| rules.title.get(&t)) {
        out.insert(label.clone());
    }
    out
}

/// Label an open merge request by `rules` ([`super::on_merge_request`]).
pub(super) async fn sync(state: &AppState, p: &Project, m: &MergeRequest, rules: &LabelRules) -> ApiResult<()> {
    // what the rules asked for last time → whether the bot put it on
    let before: BTreeMap<String, bool> = forgust_db::bot::auto_labels(&state.db, m.id).await?.into_iter().collect();
    if rules.is_empty() && before.is_empty() {
        return Ok(());
    }
    let Some(diff) = forgust_db::merge_requests::latest_diff(&state.db, m.id).await? else { return Ok(()) };
    let paths = match rules.paths.is_empty() {
        true => Vec::new(),
        false => state.storage.changed_paths(p.id, None, &diff.base_sha, &diff.head_sha).await?,
    };
    let lines = (diff.additions.max(0) as u32).saturating_add(diff.deletions.max(0) as u32);
    let wanted = wanted(rules, &m.title, &paths, lines);
    if wanted.iter().eq(before.keys()) {
        return Ok(());
    }
    let current: BTreeSet<String> = forgust_db::issues::labels_of_mrs(&state.db, &[m.id]).await?.into_iter().map(|(_, l)| l.name).collect();
    let added: Vec<String> = wanted.iter().filter(|n| !before.contains_key(*n) && !current.contains(*n)).cloned().collect();
    let removed: Vec<String> =
        before.iter().filter(|(n, ours)| **ours && !wanted.contains(*n) && current.contains(*n)).map(|(n, _)| n.clone()).collect();
    if !added.is_empty() || !removed.is_empty() {
        let (bot, bot_id) = super::member(state, p).await?;
        let names: Vec<String> = current.iter().filter(|n| !removed.contains(n)).chain(&added).cloned().collect();
        match crate::services::issues::ensure_labels(state, &bot, p, &added).await {
            Ok(()) => {}
            // an archived project, a bot made a Reporter: nothing to label with
            Err(ApiError::Forbidden(_)) => return Ok(()),
            Err(e) => return Err(e),
        }
        crate::services::mr::set_labels(state, &bot, p, m, &names).await?;
        let details = json!({ "merge_request": m.iid, "added": added, "removed": removed });
        crate::services::write_audit(state, "bot", Some(bot_id), "bot_labels", Some(("project", p.id)), details, None).await;
    }
    let mut conn = state.db.acquire().await?;
    // asked for before: as it was; new: the bot's if it put it on
    let remembered: Vec<(String, bool)> = wanted
        .into_iter()
        .map(|n| {
            let ours = before.get(&n).copied().unwrap_or_else(|| added.contains(&n));
            (n, ours)
        })
        .collect();
    forgust_db::bot::set_auto_labels(&mut conn, m.id, &remembered).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::config;
    use super::*;

    #[test]
    fn the_type_of_a_title() {
        for (title, kind) in [
            ("feat: add a thing", Some("feat")),
            ("Fix(api)!: no more crash", Some("fix")),
            ("Draft: chore(deps): bump", Some("chore")),
            ("[WIP] docs: typo", Some("docs")),
            ("feat:no space", None),
            ("see http://example.com: it fails", None),
            ("Add a thing", None),
            ("fix(a(b)): x", None),
            ("fix (api): x", None),
            (": x", None),
        ] {
            assert_eq!(title_type(title).as_deref(), kind, "{title}");
        }
    }

    #[test]
    fn what_breaks_says_so() {
        for (title, message, breaking) in [
            ("feat!: drop the old API", "", true),
            ("Draft: refactor(api)!: rename", "", true),
            ("feat: a thing", "Longer.\n\nBREAKING CHANGE: the config moved", true),
            ("Rename it", "BREAKING-CHANGE: the key too", true),
            ("feat: a thing", "Says what a `BREAKING CHANGE:` is", false),
            ("Watch out! It moves: a lot", "", false),
            ("fix: hey!: no", "", false),
        ] {
            assert_eq!(is_breaking(title, message), breaking, "{title}");
        }
    }

    #[test]
    fn labels_by_path_size_and_title() {
        let rules = config::parse(
            "[labels.paths]\ndocs = [\"*.md\", \"/docs/\"]\n\"area/web\" = [\"/web/\"]\n[labels.size]\n[labels.title]\nfix = \"bug\"\n",
        )
        .unwrap()
        .labels;
        let paths = |ps: &[&str]| ps.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let got = |title: &str, ps: &[&str], lines| wanted(&rules, title, &paths(ps), lines).into_iter().collect::<Vec<_>>();
        assert_eq!(got("fix: crash", &["src/a.rs", "web/src/x/README.md"], 12), ["area/web", "bug", "docs", "size/S"]);
        assert_eq!(got("Tidy up", &["src/docs/a.rs"], 3), ["size/XS"]);
        assert_eq!(got("feat: x", &["docs/a/b.txt"], 5000), ["docs", "size/XL"]);
        assert!(wanted(&LabelRules::default(), "fix: x", &paths(&["a.md"]), 1).is_empty());
    }
}
