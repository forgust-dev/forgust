//! Exact answers, from the SCIP index a CI job uploaded for the commit viewed
//! or for one of its ancestors: used when the clicked file has not changed
//! since, else the lookup is search-based.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use forgust_db::code_nav::{CodeNavDocument, CodeNavIndex, CodeNavSymbol};
use forgust_db::projects::Project;
use futures::{StreamExt, TryStreamExt};
use moka::future::Cache;
use serde::Serialize;
use utoipa::ToSchema;

use super::lookup::{Definition, Definitions, Hover, IndexSource, Place, Precision, dir_of, place_of, text_at};
use super::scip::{self, Occ, Sym};
use crate::code_search::search::cut;
use crate::error::{ApiError, ApiResult};
use crate::state::AppState;

/// Commits looked back for an index, from the one viewed.
const MAX_ANCESTORS: usize = 100;
/// Files whose references are listed, and references sent.
const MAX_REFERENCE_FILES: usize = 100;
const MAX_REFERENCES: usize = 500;
/// Changed paths kept in memory, over all pairs of commits.
const MAX_CACHED_PATHS: u64 = 500_000;
/// Time spent reading the files of references.
const REFERENCES_TIME: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct Reference {
    pub path: String,
    /// From 1.
    pub line: usize,
    /// The line, trimmed.
    pub text: String,
    /// `text` as HTML, highlighted as its file is, the name inside `<mark>`.
    pub html: String,
    /// It defines the symbol.
    pub definition: bool,
    /// The commit to open it at, when not the one viewed (its file changed
    /// since the index's commit).
    pub commit: Option<String>,
}

/// Where a symbol is used, from a SCIP index.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct References {
    /// `search` when no index covers the file as it is viewed: nothing is
    /// listed then (code search finds the name instead).
    pub precision: Precision,
    /// The clicked file first, then by path and line.
    pub references: Vec<Reference>,
    /// Some were left out (too many, or no time to read them).
    pub partial: bool,
    pub index: Option<IndexSource>,
}

/// An index that answers for `path` at `commit`, and the paths changed since its commit.
struct Covering {
    /// The index of the commit that holds the file (a commit has one per job that indexed it).
    index: CodeNavIndex,
    changed: Arc<HashSet<String>>,
}

impl Covering {
    /// Where to open a file of the index: `None` at the commit viewed, its
    /// index's commit when it changed since.
    fn commit_of(&self, path: &str) -> Option<String> {
        self.changed.contains(path).then(|| self.index.commit_sha.clone())
    }

    fn source(&self) -> IndexSource {
        IndexSource { commit: self.index.commit_sha.clone(), pipeline_iid: self.index.pipeline_iid, tool: self.index.tool.clone() }
    }
}

/// (project, index's commit, commit viewed) → the paths changed between them.
type ChangedCache = Cache<(i64, String, String), Arc<HashSet<String>>>;

/// Paths changed between two commits (an index's and the one viewed), kept a
/// while: commits never change, and each click on a page asks again.
fn changed_cache() -> &'static ChangedCache {
    static CACHE: OnceLock<ChangedCache> = OnceLock::new();
    CACHE.get_or_init(|| {
        Cache::builder()
            .weigher(|_, v: &Arc<HashSet<String>>| u32::try_from(v.len()).unwrap_or(u32::MAX).max(1))
            .max_capacity(MAX_CACHED_PATHS)
            .time_to_live(Duration::from_secs(3600))
            .build()
    })
}

/// The index of `commit`, or of its nearest ancestor, that holds `path`, its
/// document of it, and the paths changed since; `None` when the file changed
/// since the nearest index that holds it (an older one would hold an older
/// file still). A commit indexed by jobs of other languages only is passed.
async fn covering(state: &AppState, project_id: i64, commit: &str, path: &str) -> ApiResult<Option<(Covering, CodeNavDocument)>> {
    let indexes = forgust_db::code_nav::indexes(&state.db, project_id).await?;
    if indexes.is_empty() {
        return Ok(None);
    }
    // the commit viewed, then its ancestors, asked of git only when needed
    let mut commits = vec![commit.to_string()];
    let mut walked = false;
    let mut next = 0;
    loop {
        if next == commits.len() {
            if walked {
                return Ok(None);
            }
            walked = true;
            let ancestors = state.storage.log(project_id, commit, None, 0, MAX_ANCESTORS).await?;
            commits.extend(ancestors.into_iter().map(|c| c.id).filter(|c| c != commit));
            continue;
        }
        let indexed = commits[next].clone();
        next += 1;
        let ids: Vec<i64> = indexes.iter().filter(|i| i.commit_sha == indexed).map(|i| i.id).collect();
        if ids.is_empty() {
            continue;
        }
        let Some(changed) = changed_since(state, project_id, &indexed, commit).await else { return Ok(None) };
        if changed.contains(path) {
            return Ok(None);
        }
        if let Some((id, doc)) = forgust_db::code_nav::document(&state.db, &ids, path).await? {
            let Some(index) = indexes.into_iter().find(|i| i.id == id) else { return Ok(None) };
            return Ok(Some((Covering { index, changed }, doc)));
        }
    }
}

/// The paths changed from an index's commit to the one viewed; `None` when
/// they are too far apart to tell.
async fn changed_since(state: &AppState, project_id: i64, indexed: &str, commit: &str) -> Option<Arc<HashSet<String>>> {
    if indexed == commit {
        return Some(Arc::new(HashSet::new()));
    }
    // clicks at once wait for the one asking git
    let key = (project_id, indexed.to_string(), commit.to_string());
    let ask = async {
        let changes = state.storage.changed_blobs(project_id, indexed, commit).await?;
        Ok::<_, forgust_storage::StorageError>(Arc::new(changes.into_iter().map(|c| c.path).collect::<HashSet<_>>()))
    };
    changed_cache().try_get_with(key, ask).await.ok()
}

/// A character's width in a document's units (1 UTF-8 bytes, 2 UTF-16 units, 3 characters).
fn width(c: char, encoding: i16) -> usize {
    match encoding {
        1 => c.len_utf8(),
        3 => 1,
        _ => c.len_utf16(),
    }
}

/// A column of `line` counted in UTF-16 units, in the document's units.
fn to_units(line: &str, utf16_column: usize, encoding: i16) -> u32 {
    let (mut u16s, mut units) = (0, 0);
    for c in line.chars() {
        if u16s >= utf16_column {
            break;
        }
        u16s += c.len_utf16();
        units += width(c, encoding);
    }
    units as u32
}

/// The byte offset of a column in the document's units.
fn byte_at(line: &str, units: u32, encoding: i16) -> usize {
    let mut n = 0;
    for (at, c) in line.char_indices() {
        if n >= units as usize {
            return at;
        }
        n += width(c, encoding);
    }
    line.len()
}

/// The clicked occurrence: in its file, at its place (its name and what it names).
struct Clicked {
    covering: Covering,
    /// The file's occurrences of the same symbol.
    same: Vec<Occ>,
    /// Its document's units for columns.
    encoding: i16,
    occ: Occ,
    name: String,
    symbol: Option<CodeNavSymbol>,
}

/// What the index says is at `line` (from 0) and `utf16_column` of `path`;
/// `None` when no index covers it there.
async fn clicked(
    state: &AppState,
    p: &Project,
    commit: &str,
    path: &str,
    text: &str,
    line: usize,
    utf16_column: usize,
) -> ApiResult<Option<Clicked>> {
    let Some((covering, doc)) = covering(state, p.id, commit, path).await? else { return Ok(None) };
    let Some(occs) = scip::decode(&doc.occurrences) else { return Ok(None) };
    let Some(line_text) = text.lines().nth(line) else { return Ok(None) };
    let col = to_units(line_text, utf16_column, doc.encoding);
    // the narrowest at that place (a name inside a longer one)
    let Some(occ) =
        occs.iter().filter(|o| o.line as usize == line && o.start <= col && col < o.end).min_by_key(|o| o.end - o.start).copied()
    else {
        return Ok(None);
    };
    let name = line_text[byte_at(line_text, occ.start, doc.encoding)..byte_at(line_text, occ.end, doc.encoding)].to_string();
    let symbol = match occ.sym {
        Sym::Global(id) => forgust_db::code_nav::symbol(&state.db, covering.index.id, id as i32).await?,
        Sym::Local(_) => None,
    };
    let same = occs.into_iter().filter(|o| o.sym == occ.sym).collect();
    Ok(Some(Clicked { covering, same, encoding: doc.encoding, occ, name, symbol }))
}

/// A line of a file (from 0), trimmed and cut.
fn line_of(lines: &[&str], line: usize) -> String {
    lines.get(line).map(|l| cut(l.trim()).to_string()).unwrap_or_default()
}

/// The text of a file of the index, where it is opened (`commit_of`).
async fn text_of(state: &AppState, project_id: i64, at: &str, path: &str) -> ApiResult<String> {
    Ok(match text_at(state, project_id, at, path).await {
        Ok(text) => text.map(|t| String::from_utf8_lossy(&t).into_owned()).unwrap_or_default(),
        Err(ApiError::NotFound) => String::new(),
        Err(e) => return Err(e),
    })
}

/// The exact definitions of what is at `line` (from 0) of `path`, or `None`
/// when no SCIP index covers it as it is at `commit`.
pub async fn definitions(
    state: &AppState,
    p: &Project,
    commit: &str,
    path: &str,
    text: &str,
    at: (usize, usize),
    language: Option<String>,
) -> ApiResult<Option<Definitions>> {
    let Some(c) = clicked(state, p, commit, path, text, at.0, at.1).await? else { return Ok(None) };
    let mut out = Definitions::search(Some(c.name.clone()), language);
    out.precision = Precision::Exact;
    out.index = Some(c.covering.source());
    out.partial = c.covering.index.partial;
    let lines: Vec<&str> = text.lines().collect();
    match (&c.occ.sym, &c.symbol) {
        // a local: defined in this file
        (Sym::Local(_), _) => {
            out.definitions = c
                .same
                .iter()
                .filter(|o| o.definition)
                .map(|o| Definition {
                    path: path.to_string(),
                    line: o.line as usize + 1,
                    kind: "local".into(),
                    text: line_of(&lines, o.line as usize),
                    html: String::new(),
                    place: Place::File,
                    commit: None,
                })
                .collect();
        }
        (Sym::Global(_), Some(s)) => {
            if !s.signature.is_empty() || !s.documentation.is_empty() {
                // its relative links resolve from where it is defined
                let dir = s.def_path.as_deref().map_or("", dir_of);
                let documentation_html = crate::render::markdown(&s.documentation, &format!("/{}", p.full_path), commit, dir);
                let signature_html = state.highlighter.highlight_lines(s.def_path.as_deref().unwrap_or(path), &s.signature).join("\n");
                out.hover = Some(Hover { signature_html, documentation_html });
            }
            if let (Some(def_path), Some(def_line)) = (&s.def_path, s.def_line) {
                let at = c.covering.commit_of(def_path);
                let def_line = def_line as usize;
                let def_text = if def_path == path {
                    line_of(&lines, def_line)
                } else {
                    let other = text_of(state, p.id, at.as_deref().unwrap_or(commit), def_path).await?;
                    line_of(&other.lines().collect::<Vec<_>>(), def_line)
                };
                out.definitions.push(Definition {
                    path: def_path.clone(),
                    line: def_line + 1,
                    kind: scip::kind_name(s.kind).unwrap_or("symbol").into(),
                    text: def_text,
                    html: String::new(),
                    place: place_of(path, def_path),
                    commit: at,
                });
            }
            // none: defined outside the project (a dependency, the standard library)
        }
        (Sym::Global(_), None) => return Ok(None),
    }
    Ok(Some(out))
}

/// The exact references of what is at `line` (from 0) of `path` at `commit`.
pub async fn references(
    state: &AppState,
    p: &Project,
    commit: &str,
    path: &str,
    line: usize,
    utf16_column: usize,
) -> ApiResult<References> {
    let mut out = References { precision: Precision::Search, references: Vec::new(), partial: false, index: None };
    let _turn = super::lookup::turn().await?;
    let Some(source) = text_at(state, p.id, commit, path).await? else { return Ok(out) };
    let source = String::from_utf8_lossy(&source).into_owned();
    let Some(c) = clicked(state, p, commit, path, &source, line, utf16_column).await? else { return Ok(out) };
    out.precision = Precision::Exact;
    out.index = Some(c.covering.source());
    out.partial = c.covering.index.partial;
    // the occurrences of the symbol, by file; the clicked file's are known
    let mut by_file: BTreeMap<String, (i16, Vec<Occ>)> = BTreeMap::new();
    if let Some(s) = &c.symbol {
        let mut others: Vec<String> = s.files.iter().filter(|f| *f != path).cloned().collect();
        if others.len() + 1 > MAX_REFERENCE_FILES {
            others.truncate(MAX_REFERENCE_FILES - 1);
            out.partial = true;
        }
        for doc in forgust_db::code_nav::documents(&state.db, c.covering.index.id, &others).await? {
            let occs: Vec<Occ> = scip::decode(&doc.occurrences).unwrap_or_default().into_iter().filter(|o| o.sym == c.occ.sym).collect();
            if !occs.is_empty() {
                by_file.insert(doc.path, (doc.encoding, occs));
            }
        }
    }
    let mut files: Vec<(String, (i16, Vec<Occ>))> = vec![(path.to_string(), (c.encoding, c.same))];
    files.extend(by_file);
    let mut total = 0;
    files.retain_mut(|(_, (_, occs))| {
        let room = MAX_REFERENCES.saturating_sub(total);
        if occs.len() > room {
            occs.truncate(room);
            out.partial = true;
        }
        total += occs.len();
        !occs.is_empty()
    });
    let deadline = Instant::now() + REFERENCES_TIME;
    let covering = &c.covering;
    // each file where it is opened, read 8 at a time (owned: a handler's future must not borrow here)
    let reads: Vec<_> = files
        .iter()
        .map(|(f, _)| {
            let (state, project_id, f) = (state.clone(), p.id, f.clone());
            let at = covering.commit_of(&f).unwrap_or_else(|| commit.to_string());
            let known = (f == path).then(|| source.clone());
            async move {
                if known.is_some() {
                    return Ok(known);
                }
                if Instant::now() >= deadline {
                    return Ok(None);
                }
                text_of(&state, project_id, &at, &f).await.map(Some)
            }
        })
        .collect();
    let texts: Vec<Option<String>> = futures::stream::iter(reads).buffered(8).try_collect().await?;
    // where the name is in each line shown (bytes of `text`)
    let mut names = Vec::new();
    for ((f, (encoding, occs)), text) in files.into_iter().zip(texts) {
        let Some(text) = text else {
            out.partial = true;
            continue;
        };
        let (at, lines) = (covering.commit_of(&f), text.lines().collect::<Vec<_>>());
        for o in occs {
            names.push(name_in(lines.get(o.line as usize).copied().unwrap_or(""), &o, encoding));
            out.references.push(Reference {
                path: f.clone(),
                line: o.line as usize + 1,
                text: line_of(&lines, o.line as usize),
                html: String::new(),
                definition: o.definition,
                commit: at.clone(),
            });
        }
    }
    // their lines highlighted, up to 500: on a blocking thread
    let (hl, lines) = (state.highlighter.clone(), out.references.iter().map(|r| (r.path.clone(), r.text.clone())).collect::<Vec<_>>());
    let html =
        tokio::task::spawn_blocking(move || super::lookup::highlighted(&hl, &lines)).await.map_err(|e| ApiError::Internal(e.into()))?;
    for ((r, html), name) in out.references.iter_mut().zip(html).zip(names) {
        r.html = name.and_then(|n| crate::code_search::search::mark_html(&html, &r.text, &[n])).unwrap_or(html);
    }
    Ok(out)
}

/// Where an occurrence is in its line as shown (trimmed and cut, as `line_of`): bytes;
/// none when it is not all there.
fn name_in(line: &str, o: &Occ, encoding: i16) -> Option<(usize, usize)> {
    let lead = line.len() - line.trim_start().len();
    let shown = cut(line.trim()).len();
    let (start, end) = (byte_at(line, o.start, encoding).checked_sub(lead)?, byte_at(line, o.end, encoding).checked_sub(lead)?);
    (start < end && end <= shown).then_some((start, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_in_each_encoding() {
        // "é" is 2 UTF-8 bytes and 1 UTF-16 unit; "𝄞" 4 bytes and 2 units
        let line = "é𝄞 name";
        assert_eq!(to_units(line, 4, 1), 7);
        assert_eq!(to_units(line, 4, 2), 4);
        assert_eq!(to_units(line, 4, 3), 3);
        assert_eq!(&line[byte_at(line, 7, 1)..byte_at(line, 11, 1)], "name");
        assert_eq!(&line[byte_at(line, 4, 2)..byte_at(line, 8, 2)], "name");
        assert_eq!(&line[byte_at(line, 3, 3)..byte_at(line, 7, 3)], "name");
        // past the end
        assert_eq!(byte_at(line, u32::MAX, 2), line.len());
        assert_eq!(to_units(line, 99, 2), 8);
    }

    #[test]
    fn a_name_in_its_line_as_shown() {
        let occ = |start, end| Occ { line: 0, start, end, sym: Sym::Local(0), definition: false };
        let line = "    let é = helper(1);";
        // UTF-16 columns 12..18, after 4 spaces and an "é" of 2 bytes
        let (s, e) = name_in(line, &occ(12, 18), 2).unwrap();
        assert_eq!(&line.trim()[s..e], "helper");
        assert_eq!(name_in(line, &occ(2, 3), 2), None, "in the indentation");
    }
}
