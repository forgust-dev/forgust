//! SCIP indexes (https://github.com/sourcegraph/scip), as a job's `scip`
//! report uploads them: read as a stream, one document at a time, into what
//! `code_nav_documents` and `code_nav_symbols` hold.
//!
//! Only the fields we use are decoded (the rest is skipped); the index's
//! top-level message is walked by hand so that a large index never sits in
//! memory whole. A file's occurrences are stored as one compressed value:
//! sorted by position, each a few varints (`encode`, `decode`).

use std::collections::{HashMap, HashSet};

use forgust_db::code_nav::{CodeNavDocument, CodeNavSymbol};
use prost::Message;
use prost::encoding::{decode_varint, encode_varint};
use std::io::Read as _;

/// Bytes read from one index, inflated.
const MAX_BYTES: u64 = 1 << 30;
/// One document's message: a larger one is skipped.
const MAX_DOCUMENT_BYTES: u64 = 64 << 20;
const MAX_DOCUMENTS: usize = 50_000;
const MAX_OCCURRENCES: usize = 20_000_000;
const MAX_SYMBOLS: usize = 1_000_000;
/// Characters kept of a symbol's documentation and of its signature.
const MAX_DOC_CHARS: usize = 8_000;
const MAX_SIGNATURE_CHARS: usize = 2_000;
/// Directories of the indexer's project root tried in front of its paths.
const MAX_ROOT_DEPTH: usize = 6;

/// `SymbolRole.Definition`.
const DEFINITION: i32 = 1;

// ------------------------------------------------------------ the messages we read

#[derive(Clone, PartialEq, prost::Message)]
struct Metadata {
    #[prost(message, optional, tag = "2")]
    tool_info: Option<ToolInfo>,
    /// `file:///builds/acme/shop/web`: where the indexer ran.
    #[prost(string, tag = "3")]
    project_root: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct ToolInfo {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(string, tag = "2")]
    version: String,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Document {
    #[prost(string, tag = "1")]
    relative_path: String,
    #[prost(message, repeated, tag = "2")]
    occurrences: Vec<Occurrence>,
    #[prost(message, repeated, tag = "3")]
    symbols: Vec<SymbolInformation>,
    #[prost(int32, tag = "6")]
    position_encoding: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
struct Occurrence {
    /// `[line, start, end]` or `[start line, start, end line, end]`.
    #[prost(int32, repeated, tag = "1")]
    range: Vec<i32>,
    #[prost(string, tag = "2")]
    symbol: String,
    #[prost(int32, tag = "3")]
    symbol_roles: i32,
    #[prost(message, optional, tag = "8")]
    single_line_range: Option<SingleLineRange>,
    #[prost(message, optional, tag = "9")]
    multi_line_range: Option<MultiLineRange>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct SingleLineRange {
    #[prost(int32, tag = "1")]
    line: i32,
    #[prost(int32, tag = "2")]
    start_character: i32,
    #[prost(int32, tag = "3")]
    end_character: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
struct MultiLineRange {
    #[prost(int32, tag = "1")]
    start_line: i32,
    #[prost(int32, tag = "2")]
    start_character: i32,
}

#[derive(Clone, PartialEq, prost::Message)]
struct SymbolInformation {
    #[prost(string, tag = "1")]
    symbol: String,
    #[prost(string, repeated, tag = "3")]
    documentation: Vec<String>,
    #[prost(int32, tag = "5")]
    kind: i32,
    #[prost(message, optional, tag = "7")]
    signature_documentation: Option<Signature>,
}

/// SCIP's signature is a `Document`: its text.
#[derive(Clone, PartialEq, prost::Message)]
struct Signature {
    #[prost(string, tag = "5")]
    text: String,
}

// ------------------------------------------------------------ occurrences, stored

/// What an occurrence names: a symbol of the index, or one local to its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Sym {
    Global(u32),
    Local(u32),
}

/// An occurrence as stored: its place (columns in the document's encoding)
/// and whether it defines its symbol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Occ {
    /// From 0.
    pub line: u32,
    pub start: u32,
    /// `u32::MAX`: to the end of the line (it goes on to another).
    pub end: u32,
    pub sym: Sym,
    pub definition: bool,
}

/// Occurrences, sorted, as one compressed value.
pub fn encode(occs: &mut [Occ]) -> Vec<u8> {
    occs.sort_by_key(|o| (o.line, o.start));
    let mut raw = Vec::with_capacity(occs.len() * 6);
    let mut line = 0;
    for o in occs.iter() {
        encode_varint(u64::from(o.line - line), &mut raw);
        line = o.line;
        encode_varint(u64::from(o.start), &mut raw);
        encode_varint(u64::from(o.end).saturating_sub(u64::from(o.start)), &mut raw);
        let (id, local) = match o.sym {
            Sym::Global(id) => (id, 0),
            Sym::Local(id) => (id, 1),
        };
        encode_varint((u64::from(id) << 2) | (local << 1) | u64::from(o.definition), &mut raw);
    }
    zstd::bulk::compress(&raw, 3).unwrap_or_default()
}

/// What `encode` made; `None` when it is damaged.
pub fn decode(data: &[u8]) -> Option<Vec<Occ>> {
    // ours, made from an index read within its limits: no ratio to cap (a file of
    // like lines compresses far past any)
    let raw = zstd::stream::decode_all(data).ok()?;
    let mut buf = raw.as_slice();
    let (mut line, mut out) = (0u32, Vec::new());
    while !buf.is_empty() {
        let mut next = || decode_varint(&mut buf).ok();
        line = line.checked_add(u32::try_from(next()?).ok()?)?;
        let start = u32::try_from(next()?).ok()?;
        let end = u64::from(start).saturating_add(next()?).min(u64::from(u32::MAX)) as u32;
        let code = next()?;
        let id = u32::try_from(code >> 2).ok()?;
        let sym = if code & 2 != 0 { Sym::Local(id) } else { Sym::Global(id) };
        out.push(Occ { line, start, end, sym, definition: code & 1 != 0 });
    }
    Some(out)
}

// ------------------------------------------------------------ reading an index

/// What was read from an index.
#[derive(Debug, Default)]
pub struct Read {
    /// `rust-analyzer 1.85.0`.
    pub tool: String,
    pub documents: Vec<CodeNavDocument>,
    pub symbols: Vec<CodeNavSymbol>,
    /// A limit was reached, or the end was damaged: what came before is kept.
    pub partial: bool,
    /// The paths of `documents`.
    paths: HashSet<String>,
}

/// A varint of the stream; `None` at its end.
fn read_varint(r: &mut impl std::io::Read) -> std::io::Result<Option<u64>> {
    let mut v = 0u64;
    for (i, shift) in (0..64).step_by(7).enumerate() {
        let mut b = [0u8];
        if r.read(&mut b)? == 0 {
            return if i == 0 { Ok(None) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) };
        }
        v |= u64::from(b[0] & 0x7f) << shift;
        if b[0] < 0x80 {
            return Ok(Some(v));
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "a varint longer than 10 bytes"))
}

fn read_exact_vec(r: &mut impl std::io::Read, len: u64) -> std::io::Result<Vec<u8>> {
    let mut buf = Vec::with_capacity(len as usize);
    if r.take(len).read_to_end(&mut buf)? as u64 != len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(buf)
}

fn skip(r: &mut impl std::io::Read, len: u64) -> std::io::Result<()> {
    if std::io::copy(&mut r.take(len), &mut std::io::sink())? != len {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}

/// Documents held at most while where their paths start is not known yet.
const PATH_EVIDENCE: usize = 32;

/// Where the documents' paths start in the repository: the indexer's project
/// root may be a directory of it (`file:///builds/acme/shop/web` → `web/`).
/// While two of the prefixes fit the documents read (a `shop/` directory in
/// the repository `shop`), they are held, then the prefix most of them fit is
/// kept (the deepest of those that fit as many).
struct Paths<'a> {
    repo: &'a HashSet<String>,
    /// Prefixes to try, the deepest first (where the indexer ran, before any
    /// directory above it).
    prefixes: Vec<String>,
    /// Documents held, each fitting how many prefixes.
    hits: Vec<usize>,
    pending: Vec<Document>,
    found: Option<String>,
}

impl<'a> Paths<'a> {
    fn new(repo: &'a HashSet<String>) -> Self {
        let mut paths = Paths { repo, prefixes: Vec::new(), hits: Vec::new(), pending: Vec::new(), found: None };
        paths.root("");
        paths
    }

    /// The indexer's project root (from the index's metadata, before its documents).
    fn root(&mut self, project_root: &str) {
        let root = project_root.strip_prefix("file://").unwrap_or(project_root);
        let dirs: Vec<&str> = root.split('/').filter(|s| !s.is_empty()).collect();
        self.prefixes =
            (1..=MAX_ROOT_DEPTH.min(dirs.len())).rev().map(|depth| format!("{}/", dirs[dirs.len() - depth..].join("/"))).collect();
        self.prefixes.push(String::new());
        self.hits = vec![0; self.prefixes.len()];
        for d in &self.pending {
            for (i, prefix) in self.prefixes.iter().enumerate() {
                self.hits[i] += usize::from(self.repo.contains(&format!("{prefix}{}", relative(d))));
            }
        }
    }

    /// A document read: the documents whose paths are known by now, each with its path.
    fn push(&mut self, d: Document) -> Vec<(String, Document)> {
        if self.found.is_none() {
            for (i, prefix) in self.prefixes.iter().enumerate() {
                self.hits[i] += usize::from(self.repo.contains(&format!("{prefix}{}", relative(&d))));
            }
        }
        self.pending.push(d);
        if self.found.is_none() && self.hits.iter().filter(|h| **h > 0).count() != 1 && self.pending.len() < PATH_EVIDENCE {
            return Vec::new();
        }
        self.settle()
    }

    /// Where paths start, from the documents held (at the end, however few),
    /// once one fits: those documents, each with its path.
    fn settle(&mut self) -> Vec<(String, Document)> {
        if self.found.is_none() {
            let most = self.hits.iter().copied().max().unwrap_or(0);
            if most == 0 {
                // none fits any: nothing to keep of them, nothing learnt
                self.pending.clear();
                return Vec::new();
            }
            let best = self.hits.iter().position(|h| *h == most).unwrap_or(0);
            self.found = Some(self.prefixes[best].clone());
        }
        let prefix = self.found.clone().unwrap_or_default();
        std::mem::take(&mut self.pending)
            .into_iter()
            .filter_map(|d| {
                let path = format!("{prefix}{}", relative(&d));
                self.repo.contains(&path).then_some((path, d))
            })
            .collect()
    }
}

fn relative(d: &Document) -> &str {
    d.relative_path.trim_start_matches("./")
}

/// Symbols as they are met, by their SCIP name.
#[derive(Default)]
struct Symbols {
    ids: HashMap<String, u32>,
    rows: Vec<CodeNavSymbol>,
    /// Files (by their index in `Read::documents`) that mention each symbol.
    files: Vec<Vec<u32>>,
}

impl Symbols {
    fn id(&mut self, symbol: &str) -> Option<u32> {
        if let Some(id) = self.ids.get(symbol) {
            return Some(*id);
        }
        if self.rows.len() >= MAX_SYMBOLS {
            return None;
        }
        let id = self.rows.len() as u32;
        self.ids.insert(symbol.to_string(), id);
        self.rows.push(CodeNavSymbol { id: id as i32, symbol: symbol.to_string(), ..CodeNavSymbol::default() });
        self.files.push(Vec::new());
        Some(id)
    }
}

fn capped(s: &str, max: usize) -> String {
    crate::services::ai_review::clip(s, max)
}

/// A symbol local to its file (`local 12`), which SCIP gives no information of its own.
fn is_local(symbol: &str) -> bool {
    symbol.starts_with("local ")
}

/// The start of an occurrence: (line, start column, end column on that line).
fn place(o: &Occurrence) -> Option<(u32, u32, u32)> {
    let (line, start, end) = if let Some(r) = &o.single_line_range {
        (r.line, r.start_character, r.end_character)
    } else if let Some(r) = &o.multi_line_range {
        (r.start_line, r.start_character, i32::MAX)
    } else {
        match o.range.as_slice() {
            [line, start, end] => (*line, *start, *end),
            [line, start, _, _] => (*line, *start, i32::MAX),
            _ => return None,
        }
    };
    let (line, start, end) = (u32::try_from(line).ok()?, u32::try_from(start).ok()?, u32::try_from(end).ok()?);
    (end >= start).then_some((line, start, end))
}

/// Read an index (CPU-bound: on a blocking thread); `repo` holds the paths of
/// the files at the pipeline's commit. An error only when nothing could be read.
pub fn read(input: impl std::io::Read, repo: &HashSet<String>) -> Result<Read, String> {
    let mut r = std::io::BufReader::new(input).take(MAX_BYTES);
    let mut out = Read::default();
    let mut paths = Paths::new(repo);
    let mut symbols = Symbols::default();
    let mut occurrences = 0usize;
    let mut damaged: Option<String> = None;
    loop {
        let key = match read_varint(&mut r) {
            Ok(Some(key)) => key,
            Ok(None) => break,
            Err(e) => {
                damaged = Some(e.to_string());
                break;
            }
        };
        let (field, wire) = (key >> 3, key & 7);
        let mut step = || -> std::io::Result<()> {
            match wire {
                0 => {
                    read_varint(&mut r)?;
                }
                1 => skip(&mut r, 8)?,
                5 => skip(&mut r, 4)?,
                2 => {
                    let len = read_varint(&mut r)?.ok_or(std::io::ErrorKind::UnexpectedEof)?;
                    match field {
                        1 if len <= MAX_DOCUMENT_BYTES => {
                            let m = Metadata::decode(read_exact_vec(&mut r, len)?.as_slice())?;
                            if let Some(t) = m.tool_info {
                                out.tool = capped(format!("{} {}", t.name, t.version).trim(), 200);
                            }
                            paths.root(&m.project_root);
                        }
                        2 if len <= MAX_DOCUMENT_BYTES
                            && out.documents.len() + paths.pending.len() < MAX_DOCUMENTS
                            && occurrences < MAX_OCCURRENCES =>
                        {
                            let d = Document::decode(read_exact_vec(&mut r, len)?.as_slice())?;
                            occurrences += d.occurrences.len();
                            // a path not in the repository (generated, or the indexer's own) is left out
                            for (path, d) in paths.push(d) {
                                add_document(&mut out, &mut symbols, path, d);
                            }
                        }
                        // too large, past a limit, or not read (external symbols)
                        _ => {
                            out.partial |= field == 2;
                            skip(&mut r, len)?;
                        }
                    }
                }
                _ => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, format!("wire type {wire}"))),
            }
            Ok(())
        };
        if let Err(e) = step() {
            damaged = Some(e.to_string());
            break;
        }
    }
    for (path, d) in paths.settle() {
        add_document(&mut out, &mut symbols, path, d);
    }
    if let Some(e) = damaged {
        if out.documents.is_empty() {
            return Err(format!("not a SCIP index, or a damaged one: {e}"));
        }
        out.partial = true;
    }
    // what was read past the limit was not read
    out.partial |= r.limit() == 0;
    for (row, files) in symbols.rows.iter_mut().zip(symbols.files) {
        row.files = files.into_iter().filter_map(|f| out.documents.get(f as usize).map(|d| d.path.clone())).collect();
    }
    out.symbols = symbols.rows;
    Ok(out)
}

fn add_document(out: &mut Read, symbols: &mut Symbols, path: String, d: Document) {
    // a file in two of the indexer's projects (two tsconfig.json): its first is kept
    if !out.paths.insert(path.clone()) {
        return;
    }
    let doc = out.documents.len() as u32;
    let mut locals: HashMap<&str, u32> = HashMap::new();
    let mut occs = Vec::with_capacity(d.occurrences.len());
    for o in &d.occurrences {
        if o.symbol.is_empty() {
            continue;
        }
        let Some((line, start, end)) = place(o) else { continue };
        let definition = o.symbol_roles & DEFINITION != 0;
        let sym = if is_local(&o.symbol) {
            let next = locals.len() as u32;
            Sym::Local(*locals.entry(o.symbol.as_str()).or_insert(next))
        } else {
            let Some(id) = symbols.id(&o.symbol) else {
                out.partial = true;
                continue;
            };
            let files = &mut symbols.files[id as usize];
            if files.last() != Some(&doc) {
                files.push(doc);
            }
            let row = &mut symbols.rows[id as usize];
            if definition && row.def_path.is_none() {
                row.def_path = Some(path.clone());
                row.def_line = Some(line as i32);
            }
            Sym::Global(id)
        };
        occs.push(Occ { line, start, end, sym, definition });
    }
    // what the document says of its symbols: their kind, signature and documentation
    for s in d.symbols {
        if is_local(&s.symbol) {
            continue;
        }
        let Some(&id) = symbols.ids.get(&s.symbol) else { continue };
        // another file naming it without saying more takes nothing from what one said
        let row = &mut symbols.rows[id as usize];
        if s.kind != 0 {
            row.kind = s.kind;
        }
        if s.documentation.iter().any(|d| !d.trim().is_empty()) {
            row.documentation = capped(&s.documentation.join("\n\n"), MAX_DOC_CHARS);
        }
        if let Some(sig) = s.signature_documentation.filter(|sig| !sig.text.trim().is_empty()) {
            row.signature = capped(&sig.text, MAX_SIGNATURE_CHARS);
        }
    }
    // unspecified: UTF-16, as the first indexers counted (TypeScript, Java)
    let encoding = match d.position_encoding {
        1 => 1,
        3 => 3,
        _ => 2,
    };
    out.documents.push(CodeNavDocument { path, encoding, occurrences: encode(&mut occs) });
}

/// The report type a job uploads an index as (`artifacts:reports:scip`).
pub const REPORT: &str = "scip";
/// Paths of the pipeline's commit kept to match the index's documents against.
const MAX_REPO_PATHS: usize = 500_000;

/// Read and store a finished job's SCIP index (a background job, once): the
/// index of its pipeline's commit from now on.
pub async fn store(state: &crate::state::AppState, build_id: i64) -> anyhow::Result<()> {
    let Some(b) = forgust_db::ci::build(&state.db, build_id).await? else { return Ok(()) };
    let Some(a) = forgust_db::ci::artifact(&state.db, build_id, REPORT).await? else { return Ok(()) };
    let Some(pl) = forgust_db::ci::pipeline(&state.db, b.pipeline_id).await? else { return Ok(()) };
    let (paths, partial_tree) = state.storage.list_paths(b.project_id, &pl.sha, MAX_REPO_PATHS).await?;
    let repo: HashSet<String> = paths.into_iter().collect();
    let read = match state.blobs.get(&a.blob_key).await? {
        None => Err("the report is gone".to_string()),
        Some((_, stream)) => {
            // read on a blocking thread, the blob streamed to it
            let raw = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(stream));
            let gzip = a.file_format == "gzip";
            tokio::task::spawn_blocking(move || {
                if gzip {
                    self::read(flate2::read::MultiGzDecoder::new(std::io::BufReader::new(raw)), &repo)
                } else {
                    self::read(raw, &repo)
                }
            })
            .await?
        }
    };
    // none of its files at the commit (another repository's index, or paths
    // relative to a directory not found): as useless as one that cannot be read
    let read = read.and_then(|r| {
        if r.documents.is_empty() {
            Err("none of the index's files is a file of the repository at the pipeline's commit".to_string())
        } else {
            Ok(r)
        }
    });
    let mut tx = state.db.begin().await?;
    // an index that cannot be read is recorded, and replaces no good one
    let tool = read.as_ref().map(|r| r.tool.as_str()).unwrap_or("");
    let index = forgust_db::code_nav::begin(&mut tx, b.project_id, &pl.sha, build_id, a.id, tool, read.is_ok()).await?;
    match &read {
        Ok(r) => {
            forgust_db::code_nav::add_documents(&mut tx, index, &r.documents).await?;
            forgust_db::code_nav::add_symbols(&mut tx, index, &r.symbols).await?;
            forgust_db::code_nav::finish(&mut tx, index, r.partial || partial_tree, None).await?;
        }
        Err(e) => forgust_db::code_nav::finish(&mut tx, index, false, Some(e)).await?,
    }
    forgust_db::code_nav::prune(&mut tx, b.project_id).await?;
    tx.commit().await?;
    crate::ci::reports::read_out(state, &b);
    Ok(())
}

/// SCIP's name of a kind of symbol (`SymbolInformation.Kind`), in words; the
/// usual ones only.
pub fn kind_name(kind: i32) -> Option<&'static str> {
    Some(match kind {
        7 => "class",
        8 => "constant",
        9 => "constructor",
        11 => "enum",
        12 => "enum member",
        15 => "field",
        17 => "function",
        21 => "interface",
        25 => "macro",
        26 | 66 | 70 | 80 => "method",
        29 => "module",
        30 => "namespace",
        35 => "package",
        37 => "parameter",
        41 => "property",
        49 => "struct",
        53 => "trait",
        54 => "type",
        55 => "type alias",
        58 => "type parameter",
        59 => "union",
        61 => "variable",
        _ => return None,
    })
}

#[cfg(test)]
pub(crate) mod tests {
    use prost::Message;

    use super::*;

    /// A document: its path, its occurrences (symbol, `[line, start, end]`,
    /// whether it defines it) and what it says of its symbols (symbol, docs, kind).
    pub type TestDoc<'a> = (&'a str, &'a [(&'a str, [i32; 3], bool)], &'a [(&'a str, &'a str, i32)]);

    /// An index, as an indexer writes one.
    pub fn index(project_root: &str, docs: &[TestDoc]) -> Vec<u8> {
        let mut out = Vec::new();
        let field = |out: &mut Vec<u8>, tag: u64, bytes: Vec<u8>| {
            encode_varint((tag << 3) | 2, out);
            encode_varint(bytes.len() as u64, out);
            out.extend(bytes);
        };
        let meta =
            Metadata { tool_info: Some(ToolInfo { name: "scip-test".into(), version: "1.0".into() }), project_root: project_root.into() };
        field(&mut out, 1, meta.encode_to_vec());
        for (path, occs, syms) in docs {
            let d = Document {
                relative_path: path.to_string(),
                occurrences: occs
                    .iter()
                    .map(|(s, range, def)| Occurrence {
                        range: range.to_vec(),
                        symbol: s.to_string(),
                        symbol_roles: if *def { DEFINITION } else { 0 },
                        ..Occurrence::default()
                    })
                    .collect(),
                symbols: syms
                    .iter()
                    .map(|(s, doc, kind)| SymbolInformation {
                        symbol: s.to_string(),
                        documentation: vec![doc.to_string()],
                        kind: *kind,
                        signature_documentation: Some(Signature { text: format!("fn {s}()") }),
                    })
                    .collect(),
                position_encoding: 1,
            };
            field(&mut out, 2, d.encode_to_vec());
        }
        out
    }

    fn repo(paths: &[&str]) -> HashSet<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    const HELPER: &str = "rust-analyzer cargo shop 0.1.0 util/helper().";

    #[test]
    fn occurrences_round_trip() {
        let mut occs = vec![
            Occ { line: 9, start: 4, end: 10, sym: Sym::Global(3), definition: false },
            Occ { line: 1, start: 7, end: u32::MAX, sym: Sym::Local(0), definition: true },
            Occ { line: 1, start: 2, end: 5, sym: Sym::Global(70_000), definition: true },
        ];
        let data = encode(&mut occs);
        assert_eq!(decode(&data).unwrap(), occs);
        assert_eq!(occs[0].start, 2, "sorted by place");
        assert!(decode(b"not zstd").is_none());
        // a long file of like lines compresses far: it still reads back
        let mut many: Vec<Occ> = (0..30_000).map(|line| Occ { line, start: 4, end: 7, sym: Sym::Global(1), definition: false }).collect();
        let data = encode(&mut many);
        assert!(data.len() * 64 < many.len() * 4, "compressed {} bytes", data.len());
        assert_eq!(decode(&data).unwrap().len(), 30_000);
        assert_eq!(decode(&encode(&mut [])).unwrap(), []);
    }

    #[test]
    fn reads_documents_symbols_and_their_files() {
        let data = index(
            "file:///builds/acme/shop",
            &[
                (
                    "src/util.rs",
                    &[(HELPER, [1, 7, 13], true), ("local 0", [2, 8, 9], true), ("local 0", [3, 4, 5], false)],
                    &[(HELPER, "Seven.", 17)],
                ),
                ("src/main.rs", &[(HELPER, [3, 18, 24], false)], &[]),
                ("gone.rs", &[(HELPER, [0, 0, 6], false)], &[]),
            ],
        );
        let read = read(data.as_slice(), &repo(&["src/util.rs", "src/main.rs"])).unwrap();
        assert_eq!(read.tool, "scip-test 1.0");
        // gone.rs is not in the repository: left out
        assert!(!read.partial);
        assert_eq!(read.documents.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["src/util.rs", "src/main.rs"]);
        let util = decode(&read.documents[0].occurrences).unwrap();
        assert_eq!(util[0], Occ { line: 1, start: 7, end: 13, sym: Sym::Global(0), definition: true });
        assert_eq!(util[1].sym, Sym::Local(0));
        assert_eq!(read.symbols.len(), 1);
        let s = &read.symbols[0];
        assert_eq!((s.def_path.as_deref(), s.def_line, s.kind), (Some("src/util.rs"), Some(1), 17));
        assert_eq!(s.documentation, "Seven.");
        assert_eq!(s.files, ["src/util.rs", "src/main.rs"]);
        assert_eq!(kind_name(s.kind), Some("function"));
    }

    #[test]
    fn paths_under_the_project_root() {
        // the indexer ran in `web/`: its paths are relative to it
        let data =
            index("file:///builds/acme/shop/web", &[("src/app.ts", &[("npm app 1.0 src/`app.ts`/greet().", [0, 16, 21], true)], &[])]);
        // a file of that name at the top too: the indexer's own directory comes first
        let read = read(data.as_slice(), &repo(&["web/src/app.ts", "src/app.ts"])).unwrap();
        assert_eq!(read.documents[0].path, "web/src/app.ts");
    }

    #[test]
    fn the_prefix_most_files_fit() {
        // the indexer ran at the top of `shop`, which has a `shop/` directory too, where
        // the first file is also found: the top fits both files, `shop/` one
        let data = index(
            "file:///builds/acme/shop",
            &[("src/main.rs", &[(HELPER, [3, 18, 24], false)], &[]), ("src/util.rs", &[(HELPER, [1, 7, 13], true)], &[])],
        );
        let got = read(data.as_slice(), &repo(&["src/main.rs", "src/util.rs", "shop/src/main.rs"])).unwrap();
        assert_eq!(got.documents.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["src/main.rs", "src/util.rs"]);
        assert_eq!(got.symbols[0].files, ["src/main.rs", "src/util.rs"]);
        // one only the deeper prefix fits is decided at once, files not found before it left out
        let data = index(
            "file:///builds/acme/shop/web",
            &[
                ("gen/out.ts", &[(HELPER, [0, 0, 6], false)], &[]),
                ("src/a.ts", &[(HELPER, [0, 0, 6], false)], &[]),
                ("src/b.ts", &[(HELPER, [0, 0, 6], false)], &[]),
            ],
        );
        let got = read(data.as_slice(), &repo(&["web/src/a.ts", "web/src/b.ts", "src/b.ts"])).unwrap();
        assert_eq!(got.documents.iter().map(|d| d.path.as_str()).collect::<Vec<_>>(), ["web/src/a.ts", "web/src/b.ts"]);
    }

    #[test]
    fn what_a_file_says_of_a_symbol_is_not_lost() {
        // the defining file says what it is; another names it, saying nothing
        let data = index(
            "",
            &[
                ("a.rs", &[(HELPER, [0, 3, 9], true)], &[(HELPER, "Seven.", 17)]),
                ("b.rs", &[(HELPER, [1, 0, 6], false)], &[(HELPER, "", 0)]),
            ],
        );
        let read = read(data.as_slice(), &repo(&["a.rs", "b.rs"])).unwrap();
        assert_eq!((read.symbols[0].kind, read.symbols[0].documentation.as_str()), (17, "Seven."));
    }

    #[test]
    fn a_path_twice_is_kept_once() {
        let data = index("", &[("a.rs", &[(HELPER, [0, 3, 9], true)], &[]), ("a.rs", &[(HELPER, [5, 0, 6], false)], &[])]);
        let read = read(data.as_slice(), &repo(&["a.rs"])).unwrap();
        assert_eq!(read.documents.len(), 1);
        assert_eq!(decode(&read.documents[0].occurrences).unwrap()[0].line, 0);
        assert_eq!(read.symbols[0].files, ["a.rs"]);
    }

    #[test]
    fn damaged_and_limited_input() {
        assert!(read(&b"\xff\xff\xff"[..], &repo(&[])).is_err());
        assert!(read(&b"not an index at all"[..], &repo(&[])).is_err());
        // nothing at all is an empty index
        assert!(read(&b""[..], &repo(&[])).unwrap().documents.is_empty());
        // a good start, then cut: what came first is kept
        let mut data = index("", &[("a.rs", &[(HELPER, [0, 3, 9], true)], &[]), ("b.rs", &[(HELPER, [0, 0, 6], false)], &[])]);
        data.truncate(data.len() - 3);
        let read = read(data.as_slice(), &repo(&["a.rs", "b.rs"])).unwrap();
        assert_eq!(read.documents.len(), 1);
        assert!(read.partial);
    }
}
