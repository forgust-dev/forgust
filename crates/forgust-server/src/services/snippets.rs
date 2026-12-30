//! A link to lines of a file at a commit, alone on its line in a text, shown as the code itself.
//!
//! The text is stored as written, and emails and webhooks carry the link: the code is put in as
//! the text is shown, for whoever reads it, and only for a reader of that project's code. The
//! others see the link, and learn nothing more from it. What is cached is the code of a commit,
//! which never changes, looked up once the reader's right to it is known.

use std::collections::{HashMap, HashSet};

use bytes::Bytes;
use forgust_db::projects::Project;
use forgust_storage::EntryKind;
use percent_encoding::percent_decode_str;

use crate::auth::Principal;
use crate::auth::authz;
use crate::render::{HereLink, escape_html, lone_links};
use crate::state::{AppState, ResponseCache};

use super::origin_links::{encoded, line_range};

/// The lines a snippet shows; past them, "See all" leads to the file.
const MAX_LINES: usize = 30;
/// The snippets of one text, and those of all the texts of a page: further links stay links.
const MAX_PER_TEXT: usize = 10;
const MAX_PER_PAGE: usize = 100;
/// The files read at a time for one page.
const FILES_AT_ONCE: usize = 4;
/// The most code a snippet shows, in bytes: a minified file is one endless line.
const MAX_BYTES: usize = 16 << 10;

/// Lines of a file at a commit, as an address names them.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Lines {
    project: String,
    sha: String,
    path: String,
    first: usize,
    last: usize,
}

/// An address of a text, and the lines it names.
type Link<'a> = (&'a String, &'a Lines);

/// What `address` names, on the instance at `own` (empty: an address without its host). Only at a
/// commit's whole id: what a branch or a short id names changes.
fn read(address: &str, own: &str) -> Option<Lines> {
    let (rest, fragment) = address.strip_prefix(own)?.strip_prefix('/')?.split_once('#')?;
    let rest = rest.split_once('?').map_or(rest, |(path, _)| path);
    let (project, at) = rest.split_once("/-/blob/")?;
    let (sha, path) = at.split_once('/')?;
    let sha = sha.to_ascii_lowercase();
    if !forgust_storage::is_valid_oid(&sha) {
        return None;
    }
    let (a, b) = line_range(fragment)?;
    let decoded = |s: &str| Some(percent_decode_str(s).decode_utf8().ok()?.into_owned());
    let found = Lines { project: decoded(project)?, sha, path: decoded(path)?, first: a.min(b), last: a.max(b) };
    (found.first > 0 && forgust_storage::validate_path(&found.path)).then_some(found)
}

/// The addresses of `html` (one text) that may be shown as code.
pub fn candidates(html: &str) -> Vec<String> {
    let mut found = Vec::new();
    // most texts have none
    if html.contains("#L") {
        lone_links(html, |address| {
            found.push(address.to_string());
            None
        });
    }
    found
}

/// The code each of `texts`' addresses leads to, as HTML, for `reader`, who reads the code of `p`,
/// the page's project, or not (`code`). `here`: where those of the forge it came from lead.
pub async fn find(
    state: &AppState,
    p: &Project,
    texts: &[Vec<String>],
    here: &HashMap<String, HereLink>,
    code: bool,
    reader: &Principal,
) -> HashMap<String, String> {
    let own = state.cfg.server.external_url.as_str();
    let named = |a: &String| match here.get(a) {
        Some(place) => read(&place.href, ""),
        None => read(a, own),
    };
    let mut seen = HashSet::new();
    let links: Vec<(&String, Lines)> = texts
        .iter()
        .flat_map(|text| text.iter().filter_map(|a| Some((a, named(a)?))).take(MAX_PER_TEXT))
        .filter(|(a, _)| seen.insert(*a))
        .take(MAX_PER_PAGE)
        .collect();
    let mut projects: HashMap<String, Option<Project>> = HashMap::new();
    for (_, lines) in &links {
        if !projects.contains_key(&lines.project) {
            let readable = readable(state, p, &lines.project, code, reader).await;
            projects.insert(lines.project.clone(), readable);
        }
    }
    // a file is read once, however many of its lines the page shows
    let mut files: HashMap<(&str, &str, &str), Vec<Link>> = HashMap::new();
    for (address, lines) in &links {
        files.entry((&lines.project, &lines.sha, &lines.path)).or_default().push((*address, lines));
    }
    let files: Vec<(&Project, Vec<Link>)> =
        files.into_iter().filter_map(|((project, ..), links)| Some((projects.get(project)?.as_ref()?, links))).collect();
    let mut found = HashMap::new();
    for some in files.chunks(FILES_AT_ONCE) {
        let read = futures::future::join_all(some.iter().map(|(of, links)| of_file(state, of, links))).await;
        for ((of, _), shown) in some.iter().zip(read) {
            found.extend(shown.into_iter().map(|(address, at, shown)| (address.clone(), html(of, at, &shown, of.id != p.id))));
        }
    }
    found
}

/// `html` with the code of `found` in the place of its links.
pub fn show(html: &str, found: &HashMap<String, String>) -> String {
    if found.is_empty() {
        return html.to_string();
    }
    let mut left = MAX_PER_TEXT;
    lone_links(html, |address| {
        let code = found.get(address).filter(|_| left > 0)?;
        left -= 1;
        Some(code.clone())
    })
}

/// The project at `path`, for a reader of its code only (`code`: whether they read that of `page`).
async fn readable(state: &AppState, page: &Project, path: &str, code: bool, reader: &Principal) -> Option<Project> {
    if path == page.full_path {
        return code.then(|| page.clone());
    }
    let (p, _) = crate::git_http::find_project(state, path).await.ok()??;
    // many links of one text, a preview at each pause: an administrator's look is audited once an
    // hour, as a page's
    authz::one_of_many(super::releases::sees_code(state, reader, &p)).await.then_some(p)
}

/// What a snippet shows: the last line named that the file has, and the code of the first ones,
/// highlighted.
type Shown = (usize, Vec<String>);

/// The code of `links`, lines of one file of `p`; without those that are not there, or are no text.
async fn of_file<'a>(state: &AppState, p: &Project, links: &[Link<'a>]) -> Vec<(&'a String, &'a Lines, Shown)> {
    let key = |at: &Lines| ResponseCache::key(p.id, "snippet", &[&at.sha, &at.path, &at.first.to_string(), &at.last.to_string()]);
    let mut found = Vec::new();
    let mut unread = Vec::new();
    for (address, at) in links {
        let known = state.cache.get(&key(at)).await;
        match known.and_then(|known| serde_json::from_slice::<Option<Shown>>(&known).ok()) {
            Some(shown) => found.extend(shown.map(|shown| (*address, *at, shown))),
            None => unread.push((*address, *at)),
        }
    }
    let Some((_, file)) = unread.first() else { return found };
    let ranges = unread.iter().map(|(_, at)| (at.first, at.last)).collect();
    let read = highlighted(state, p, file, ranges).await.unwrap_or_default();
    for ((address, at), shown) in unread.into_iter().zip(read) {
        if let Ok(json) = serde_json::to_vec(&shown) {
            state.cache.put(key(at), Bytes::from(json)).await;
        }
        found.extend(shown.map(|shown| (address, at, shown)));
    }
    found
}

/// Each of `ranges` of the file `at` names, none for one that can't be shown, which stays so; none
/// at all when the file was not read: its commit may yet be pushed.
async fn highlighted(state: &AppState, p: &Project, at: &Lines, ranges: Vec<(usize, usize)>) -> Option<Vec<Option<Shown>>> {
    let blob = state.storage.blob(p.id, &at.sha, &at.path, state.cfg.limits.max_render_bytes).await.ok()?;
    let is_text = !blob.truncated
        && blob.kind != EntryKind::Submodule
        && !crate::languages::is_binary(&blob.data)
        && crate::lfs::parse_pointer(&blob.data).is_none();
    if !is_text {
        return Some(vec![None; ranges.len()]);
    }
    let (hl, path) = (state.highlighter.clone(), at.path.clone());
    tokio::task::spawn_blocking(move || {
        let text = String::from_utf8_lossy_owned(blob.data);
        let total = text.lines().count();
        let shown = |(first, last): (usize, usize)| {
            let last = last.min(total);
            let count = (last + 1).checked_sub(first).filter(|n| *n > 0)?.min(MAX_LINES);
            let bytes: usize = text.lines().skip(first - 1).take(count).map(str::len).sum();
            (bytes <= MAX_BYTES).then(|| (last, hl.highlight_range(&path, &text, first, count)))
        };
        ranges.into_iter().map(shown).collect()
    })
    .await
    .ok()
}

/// No word in it: the web app writes "See all" in the reader's language.
fn html(p: &Project, at: &Lines, (last, lines): &Shown, elsewhere: bool) -> String {
    let range = if at.first == *last { last.to_string() } else { format!("{}-{last}", at.first) };
    let file = escape_html(&format!("/{}/-/blob/{}/{}#L{range}", p.full_path, at.sha, encoded(&at.path)));
    let commit = escape_html(&format!("/{}/-/commit/{}", p.full_path, at.sha));
    let project = if elsewhere { format!("{}: ", p.full_path) } else { String::new() };
    let name = escape_html(&format!("{project}{}:{range}", at.path));
    let mut out = format!(
        r#"<div class="snippet"><div class="snippet-head"><a class="snippet-file" href="{file}">{name}</a><a class="snippet-commit" href="{commit}">{}</a></div><pre><code>"#,
        &at.sha[..8]
    );
    for (i, line) in lines.iter().enumerate() {
        out.push_str(&format!("<span class=\"snippet-line\" data-line=\"{}\">{line}</span>\n", at.first + i));
    }
    out.push_str("</code></pre>");
    let all = last - at.first + 1;
    if all > lines.len() {
        out.push_str(&format!(r#"<a class="snippet-more" href="{file}" data-count="{all}">…</a>"#));
    }
    out.push_str("</div>");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHA: &str = "4a5f7c0de1b2a3948576a1b2c3d4e5f60718293a";

    #[test]
    fn only_lines_at_a_commit_of_this_instance() {
        let own = "https://git.example.com";
        let at = |rest: &str| read(&format!("{own}/acme/shop/-/blob/{rest}"), own);
        let lines = |path: &str, first, last| Some(Lines { project: "acme/shop".into(), sha: SHA.into(), path: path.into(), first, last });
        assert_eq!(at(&format!("{SHA}/src/a.rs#L3-10")), lines("src/a.rs", 3, 10));
        assert_eq!(at(&format!("{SHA}/src/a.rs#L10-L3")), lines("src/a.rs", 3, 10), "the other way round");
        assert_eq!(at(&format!("{SHA}/a%20b.md?plain=1#L7")), lines("a b.md", 7, 7));
        assert_eq!(read(&format!("/acme/shop/-/blob/{SHA}/a#L1"), ""), lines("a", 1, 1));
        for rest in [
            "main/src/a.rs#L3".to_string(),
            "4a5f7c0/src/a.rs#L3".into(),
            format!("{SHA}/src/a.rs"),
            format!("{SHA}/src/a.rs#usage"),
            format!("{SHA}/src/a.rs#L0"),
            format!("{SHA}/../a.rs#L1"),
            format!("{SHA}#L1"),
        ] {
            assert_eq!(at(&rest), None, "{rest}");
        }
        assert_eq!(read(&format!("https://git.example.com.evil.example/a/b/-/blob/{SHA}/a#L1"), own), None);
        assert_eq!(read(&format!("{own}/a/b/-/raw/{SHA}/a#L1"), own), None);
    }
}
