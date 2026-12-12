//! Where a name is defined: in its own file first, then in the files the code
//! index says define it, read at the commit being viewed.

use std::time::{Duration, Instant};

use forgust_db::projects::Project;
use forgust_storage::EntryKind;
use serde::Serialize;
use utoipa::ToSchema;

use super::{Parsed, parse};
use crate::code_search::index::Candidate;
use crate::code_search::search::cut;
use crate::code_search::searchable_text;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Files the index names that are read and parsed for one lookup.
const MAX_FILES: usize = 40;
/// Definitions sent.
const MAX_DEFINITIONS: usize = 50;
/// Time a lookup may spend parsing, its own file included.
const LOOKUP_TIME: Duration = Duration::from_secs(3);
/// Time a lookup may spend reading the files the index names, at a commit it
/// does not hold (one read at a time); apart from `LOOKUP_TIME`, so slow reads
/// leave the parsing its time.
const READ_TIME: Duration = Duration::from_secs(2);
/// Lookups running at once on this server: each parses for up to `LOOKUP_TIME`,
/// on the blocking threads.
const MAX_LOOKUPS: usize = 8;
/// Time a lookup waits for its turn before the server says it is busy.
const QUEUE_TIME: Duration = Duration::from_secs(2);

static LOOKUPS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_LOOKUPS);

/// How close a definition is to the file the name is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    File,
    Directory,
    Project,
}

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Definition {
    pub path: String,
    /// From 1.
    pub line: usize,
    /// `function`, `class`, `method`, `module`…, as the language's grammar names it.
    pub kind: String,
    /// The definition's line, trimmed.
    pub text: String,
    pub place: Place,
}

/// Search-based: found by name, with a parser. A name defined in several
/// places gives them all, and what a language resolves otherwise (imports,
/// types) is not followed.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Definitions {
    /// The name at that place; none when it is not one (a keyword, a string, a
    /// comment) or the file's language is not supported.
    pub name: Option<String>,
    /// The file's language (`Rust`), as code search filters by it.
    pub language: Option<String>,
    /// Closest first: the file, its directory, then the rest of the project.
    pub definitions: Vec<Definition>,
    /// Only the file itself was looked at: code search is off, or the
    /// project is not indexed yet.
    pub this_file_only: bool,
    /// Some files that may define the name were not looked at.
    pub partial: bool,
}

/// Directories two paths share from the top.
fn shared_dirs(a: &str, b: &str) -> usize {
    dir_of(a).split('/').zip(dir_of(b).split('/')).take_while(|(x, y)| !x.is_empty() && x == y).count()
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// The files to read, closest to `from` first.
fn rank(from: &str, mut files: Vec<Candidate>) -> Vec<(Place, Candidate)> {
    files.sort_by_cached_key(|c| (dir_of(&c.path) != dir_of(from), std::cmp::Reverse(shared_dirs(from, &c.path)), c.path.clone()));
    files.into_iter().map(|c| (if dir_of(&c.path) == dir_of(from) { Place::Directory } else { Place::Project }, c)).collect()
}

/// The definitions of `name` in a parsed file.
fn defined_in(parsed: &Parsed<'_>, path: &str, name: &str, place: Place) -> Vec<Definition> {
    parsed
        .definitions(Some(name))
        .into_iter()
        .map(|d| Definition {
            path: path.to_string(),
            line: d.line + 1,
            text: parsed.line(d.line).map(|l| cut(l.trim()).to_string()).unwrap_or_default(),
            kind: d.kind,
            place,
        })
        .collect()
}

/// A blob's text, when it is one we can read.
fn readable_text(state: &AppState, size: u64, data: &[u8]) -> Option<Vec<u8>> {
    searchable_text(size, data, state.cfg.code_search.max_file_bytes).map(String::into_bytes)
}

/// The text of a file at a commit, when it is one we can read (not found: `ApiError::NotFound`).
async fn text_at(state: &AppState, project_id: i64, commit: &str, path: &str) -> ApiResult<Option<Vec<u8>>> {
    let max = state.cfg.code_search.max_file_bytes as usize + 1;
    let blob = state.storage.blob(project_id, commit, path, max).await?;
    if !matches!(blob.kind, EntryKind::Blob | EntryKind::Executable) || blob.truncated {
        return Ok(None);
    }
    Ok(readable_text(state, blob.size, &blob.data))
}

/// The texts of the files at `commit` (`None`: not there, or not text), and
/// whether `until` came first: then the files after the last read are left out.
/// At the commit the index holds, they are its blobs, read in one go.
async fn texts_at(
    state: &AppState,
    project_id: i64,
    commit: &str,
    indexed: bool,
    files: &[Candidate],
    until: Instant,
) -> ApiResult<(Vec<Option<Vec<u8>>>, bool)> {
    if indexed {
        let oids: Vec<String> = files.iter().map(|c| c.oid.clone()).collect();
        let max = state.cfg.code_search.max_file_bytes as usize + 1;
        let blobs = state.storage.blobs_by_id(project_id, &oids, max).await?;
        return Ok((blobs.into_iter().map(|b| b.and_then(|(size, data)| readable_text(state, size, &data))).collect(), false));
    }
    // another commit: the files may have changed or gone. The time is checked
    // between reads, never by dropping one: the repo's cat-file process is shared
    let mut out = Vec::with_capacity(files.len());
    for c in files {
        if Instant::now() >= until {
            return Ok((out, true));
        }
        out.push(match text_at(state, project_id, commit, &c.path).await {
            Ok(text) => text,
            Err(ApiError::NotFound) => None,
            Err(e) => return Err(e),
        });
    }
    Ok((out, false))
}

/// The definitions of the name at `line` (from 1) and `utf16_column` (from 0)
/// of `path` at `commit`, which the caller may read.
pub async fn definitions(
    state: &AppState,
    p: &Project,
    commit: &str,
    path: &str,
    line: usize,
    utf16_column: usize,
) -> ApiResult<Definitions> {
    let language = crate::languages::file_type_of(path).map(str::to_string);
    let mut out = Definitions { name: None, language, definitions: Vec::new(), this_file_only: false, partial: false };
    if line == 0 {
        return Err(ApiError::bad("line counts from 1"));
    }
    let Some(source) = text_at(state, p.id, commit, path).await? else { return Ok(out) };
    let _turn = tokio::time::timeout(QUEUE_TIME, LOOKUPS.acquire())
        .await
        .map_err(|_| ApiError::Unavailable("too many code navigation lookups are running; try again".into()))?
        .map_err(|e| ApiError::Internal(e.into()))?;
    let deadline = Instant::now() + LOOKUP_TIME;
    let (from, at) = (path.to_string(), line - 1);
    let found = tokio::task::spawn_blocking(move || {
        let parsed = parse(&from, &source, deadline)?;
        let name = parsed.name_at(at, utf16_column)?;
        let here = defined_in(&parsed, &from, &name, Place::File);
        Some((name, parsed.grammar.family, here))
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))?;
    // what the other files may still parse for, once they are read
    let parse_left = deadline.saturating_duration_since(Instant::now());
    let Some((name, family, here)) = found else { return Ok(out) };
    out.name = Some(name.clone());
    out.definitions = here;

    // the other files that define it, by the index of the default branch
    let Some(index) = state.code_index.clone() else {
        out.this_file_only = true;
        return Ok(out);
    };
    let held = forgust_db::code_search::state(&state.db, p.id).await?.filter(|s| s.generation == index.generation());
    let Some(indexed_commit) = held.and_then(|s| s.indexed_commit) else {
        out.this_file_only = true;
        return Ok(out);
    };
    let (project_id, wanted) = (p.id, name.clone());
    let (definers, capped) = tokio::task::spawn_blocking(move || index.definers(project_id, &wanted, &super::family_languages(family)))
        .await
        .map_err(|e| ApiError::Internal(e.into()))??;
    out.partial = capped;
    let mut ranked = rank(path, definers.into_iter().filter(|c| c.path != path).collect());
    if ranked.len() > MAX_FILES {
        ranked.truncate(MAX_FILES);
        out.partial = true;
    }
    let files: Vec<Candidate> = ranked.iter().map(|(_, c)| c.clone()).collect();
    let (texts, read_short) = texts_at(state, p.id, commit, commit == indexed_commit, &files, Instant::now() + READ_TIME).await?;
    let deadline = Instant::now() + parse_left;
    let (found, cut_short) = tokio::task::spawn_blocking(move || {
        let mut found = Vec::new();
        for ((place, file), text) in ranked.into_iter().zip(texts) {
            if found.len() >= MAX_DEFINITIONS || Instant::now() >= deadline {
                return (found, true);
            }
            let Some(text) = text else { continue };
            if let Some(parsed) = parse(&file.path, &text, deadline) {
                found.extend(defined_in(&parsed, &file.path, &name, place));
            }
        }
        (found, false)
    })
    .await
    .map_err(|e| ApiError::Internal(e.into()))?;
    out.definitions.extend(found);
    out.partial |= read_short || cut_short || out.definitions.len() > MAX_DEFINITIONS;
    out.definitions.truncate(MAX_DEFINITIONS);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> Vec<Candidate> {
        paths.iter().map(|p| Candidate { project_id: 1, path: p.to_string(), oid: String::new() }).collect()
    }

    #[test]
    fn closest_first() {
        let ranked = rank("src/x/main.rs", files(&["web/src/b.ts", "src/x/deep/a.rs", "src/x/b.rs", "lib/z.rs", "src/y/c.rs"]));
        let ranked: Vec<(Place, &str)> = ranked.iter().map(|(place, c)| (*place, c.path.as_str())).collect();
        assert_eq!(
            ranked,
            [
                (Place::Directory, "src/x/b.rs"),
                (Place::Project, "src/x/deep/a.rs"),
                (Place::Project, "src/y/c.rs"),
                (Place::Project, "lib/z.rs"),
                (Place::Project, "web/src/b.ts"),
            ]
        );
        let first = &rank("main.rs", files(&["src/b.rs", "a.rs"]))[0];
        assert_eq!((first.0, first.1.path.as_str()), (Place::Directory, "a.rs"));
    }

    #[test]
    fn shared_directories() {
        assert_eq!(shared_dirs("a/b/c.rs", "a/b/d.rs"), 2);
        assert_eq!(shared_dirs("a/b/c.rs", "a/x/d.rs"), 1);
        assert_eq!(shared_dirs("c.rs", "a/d.rs"), 0);
    }
}
