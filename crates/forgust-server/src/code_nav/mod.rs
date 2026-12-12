//! Code navigation, search-based: definitions found by tree-sitter, with the
//! tags query each grammar ships (its `definition.*` and `name` captures);
//! references are found by code search.
//!
//! The names a file defines go into the code index (`code_search::index`),
//! so the files that may define a symbol are found without reading the
//! repository. They are then read at the commit being viewed and parsed
//! again: what is shown is that commit's, the index only narrows the files.
//! It is a heuristic: a name defined in several places gives several
//! answers, ranked by how close they are to the file the name was clicked in.

pub mod exact;
pub mod lookup;
pub mod scip;

use std::cell::RefCell;
use std::ops::ControlFlow;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use streaming_iterator::StreamingIterator;
use tree_sitter::{Language, Node, Parser, Point, Query, QueryCursor, QueryCursorOptions, Tree};

/// Time one file may take to parse and query, for the index; past it, the
/// file has no definitions (or those found by then).
pub const PARSE_TIME: Duration = Duration::from_millis(500);
/// Names kept from one file for the index.
const MAX_DEFS: usize = 5_000;
/// Query matches one file may give (a pathological file gives millions).
const MATCH_LIMIT: u32 = 50_000;

/// A grammar's language and its compiled tags query.
type Compiled = (Language, Query);

/// A language we can parse.
pub struct Grammar {
    /// As `languages::file_type_of` names it.
    pub name: &'static str,
    /// Languages whose files see each other's definitions (C and C++,
    /// JavaScript and TypeScript).
    pub family: &'static str,
    /// Extensions that take this grammar whatever their language (TSX; C
    /// headers, read as C++, which C++ headers often are).
    extensions: &'static [&'static str],
    language: fn() -> Language,
    tags: fn() -> String,
    /// Built when first needed; `None`: the query does not compile.
    compiled: OnceLock<Option<Compiled>>,
}

const fn grammar(
    name: &'static str,
    family: &'static str,
    extensions: &'static [&'static str],
    language: fn() -> Language,
    tags: fn() -> String,
) -> Grammar {
    Grammar { name, family, extensions, language, tags, compiled: OnceLock::new() }
}

/// TypeScript's own query only adds what JavaScript lacks.
fn typescript_tags() -> String {
    format!("{}\n{}", tree_sitter_javascript::TAGS_QUERY, tree_sitter_typescript::TAGS_QUERY)
}

/// By language name, the first of a name wins (TypeScript before TSX).
static GRAMMARS: [Grammar; 12] = [
    grammar("Rust", "rust", &[], || tree_sitter_rust::LANGUAGE.into(), || tree_sitter_rust::TAGS_QUERY.into()),
    grammar("TypeScript", "js", &[], || tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(), typescript_tags),
    grammar("TypeScript", "js", &["tsx"], || tree_sitter_typescript::LANGUAGE_TSX.into(), typescript_tags),
    grammar("JavaScript", "js", &[], || tree_sitter_javascript::LANGUAGE.into(), || tree_sitter_javascript::TAGS_QUERY.into()),
    grammar("Python", "python", &[], || tree_sitter_python::LANGUAGE.into(), || tree_sitter_python::TAGS_QUERY.into()),
    grammar("Go", "go", &[], || tree_sitter_go::LANGUAGE.into(), || tree_sitter_go::TAGS_QUERY.into()),
    grammar("Java", "java", &[], || tree_sitter_java::LANGUAGE.into(), || tree_sitter_java::TAGS_QUERY.into()),
    grammar("C", "c", &[], || tree_sitter_c::LANGUAGE.into(), || tree_sitter_c::TAGS_QUERY.into()),
    grammar("C++", "c", &["h"], || tree_sitter_cpp::LANGUAGE.into(), || tree_sitter_cpp::TAGS_QUERY.into()),
    grammar("C#", "csharp", &[], || tree_sitter_c_sharp::LANGUAGE.into(), || tree_sitter_c_sharp::TAGS_QUERY.into()),
    grammar("Ruby", "ruby", &[], || tree_sitter_ruby::LANGUAGE.into(), || tree_sitter_ruby::TAGS_QUERY.into()),
    grammar("PHP", "php", &[], || tree_sitter_php::LANGUAGE_PHP.into(), || tree_sitter_php::TAGS_QUERY.into()),
];

/// The grammar of a file, by its path.
pub fn grammar_for(path: &str) -> Option<&'static Grammar> {
    let name = crate::languages::file_type_of(path)?;
    let (_, ext) = crate::languages::name_and_extension(path);
    GRAMMARS.iter().find(|g| ext.is_some_and(|e| g.extensions.contains(&e))).or_else(|| GRAMMARS.iter().find(|g| g.name == name))
}

/// The languages (`languages::file_type_of`) of a family.
pub fn family_languages(family: &str) -> Vec<&'static str> {
    let mut names: Vec<&str> = GRAMMARS.iter().filter(|g| g.family == family).map(|g| g.name).collect();
    names.dedup();
    names
}

impl Grammar {
    fn compiled(&self) -> Option<&Compiled> {
        self.compiled
            .get_or_init(|| {
                let language = (self.language)();
                match Query::new(&language, &(self.tags)()) {
                    Ok(query) => Some((language, query)),
                    Err(e) => {
                        tracing::warn!(language = self.name, error = %e, "the tags query does not compile: no code navigation for it");
                        None
                    }
                }
            })
            .as_ref()
    }
}

/// A progress callback that stops tree-sitter at `deadline`.
fn until<T>(deadline: Instant) -> impl FnMut(&T) -> ControlFlow<()> {
    move |_| if Instant::now() > deadline { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
}

thread_local! {
    /// One parser per thread, its language set for each file.
    static PARSER: RefCell<Parser> = RefCell::new(Parser::new());
}

/// A definition in a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Definition {
    pub name: String,
    /// From 0.
    pub line: usize,
    /// `function`, `class`, `method`, `module`…: what the query calls it.
    pub kind: String,
}

/// A file parsed with its grammar.
pub struct Parsed<'a> {
    pub grammar: &'static Grammar,
    source: &'a [u8],
    tree: Tree,
    /// Its definitions are looked for until then too.
    deadline: Instant,
}

/// Parse a file, by `deadline`. `None`: no grammar for it, or too slow.
pub fn parse<'a>(path: &str, source: &'a [u8], deadline: Instant) -> Option<Parsed<'a>> {
    let grammar = grammar_for(path)?;
    let (language, _) = grammar.compiled()?;
    let mut read = |at: usize, _: Point| source.get(at..).unwrap_or_default();
    let mut in_time = until(deadline);
    let tree = PARSER.with_borrow_mut(|parser| {
        parser.set_language(language).ok()?;
        parser.parse_with_options(&mut read, None, Some(tree_sitter::ParseOptions::new().progress_callback(&mut in_time)))
    })?;
    Some(Parsed { grammar, source, tree, deadline })
}

/// Leaf kinds that are names (the grammars differ: `constant` in Ruby, `name` in PHP).
fn is_name(node: &Node) -> bool {
    let kind = node.kind();
    node.is_named() && (kind.ends_with("identifier") || kind == "constant" || kind == "name")
}

impl Parsed<'_> {
    /// The file's definitions, in order (of `name` only, when given). Stops at
    /// the parse's deadline with what it found. References are not collected:
    /// they are found by code search.
    pub fn definitions(&self, name: Option<&str>) -> Vec<Definition> {
        let Some((_, query)) = self.grammar.compiled() else { return Vec::new() };
        let captures = query.capture_names();
        let mut cursor = QueryCursor::new();
        cursor.set_match_limit(MATCH_LIMIT);
        let mut in_time = until(self.deadline);
        let options = QueryCursorOptions::new().progress_callback(&mut in_time);
        let mut matches = cursor.matches_with_options(query, self.tree.root_node(), self.source, options);
        let mut out = Vec::new();
        while let Some(m) = matches.next() {
            let (mut node, mut kind) = (None, None);
            for c in m.captures() {
                let capture = captures[c.index as usize];
                if capture == "name" {
                    node = Some(c.node);
                } else if let Some(k) = capture.strip_prefix("definition.") {
                    kind = Some(k);
                }
            }
            let (Some(node), Some(kind)) = (node, kind) else { continue };
            let Ok(text) = node.utf8_text(self.source) else { continue };
            if text.is_empty() || text.contains('\n') || name.is_some_and(|n| n != text) {
                continue;
            }
            let at = node.start_position();
            out.push((at.column, Definition { name: text.to_string(), line: at.row, kind: kind.to_string() }));
        }
        out.sort_by_key(|(column, d)| (d.line, *column));
        // a name matched by two patterns of the query is one definition
        out.dedup_by_key(|(column, d)| (d.line, *column));
        out.into_iter().map(|(_, d)| d).collect()
    }

    /// The name at a place of the file: `line` from 0, `utf16_column` as a
    /// browser counts characters in the line. `None` when it is not a name
    /// (a keyword, a string, a comment, punctuation).
    pub fn name_at(&self, line: usize, utf16_column: usize) -> Option<String> {
        let text = line_text(self.source, line)?;
        let column = byte_column(text, utf16_column)?;
        let at = Point { row: line, column };
        let node = self.tree.root_node().descendant_for_point_range(at, at)?;
        if !is_name(&node) || node.start_position().row != node.end_position().row {
            return None;
        }
        node.utf8_text(self.source).ok().filter(|t| !t.is_empty()).map(str::to_string)
    }

    /// A line of the file, without its line ending.
    pub fn line(&self, line: usize) -> Option<&str> {
        line_text(self.source, line)
    }
}

/// The names a file defines, for the index.
pub fn defined_names(path: &str, text: &str) -> Vec<String> {
    let Some(parsed) = parse(path, text.as_bytes(), Instant::now() + PARSE_TIME) else { return Vec::new() };
    let mut names: Vec<String> = parsed.definitions(None).into_iter().map(|d| d.name).collect();
    names.sort_unstable();
    names.dedup();
    names.truncate(MAX_DEFS);
    names
}

/// A line of the source, without its line ending.
fn line_text(source: &[u8], line: usize) -> Option<&str> {
    let raw = source.split(|b| *b == b'\n').nth(line)?;
    let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
    std::str::from_utf8(raw).ok()
}

/// The byte offset of the character at a UTF-16 offset of the line (a click past
/// the end of the line is on its last character).
fn byte_column(line: &str, utf16_column: usize) -> Option<usize> {
    let mut units = 0;
    let mut last = None;
    for (at, c) in line.char_indices() {
        if units + c.len_utf16() > utf16_column {
            return Some(at);
        }
        units += c.len_utf16();
        last = Some(at);
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    fn soon() -> Instant {
        Instant::now() + PARSE_TIME
    }

    fn names(path: &str, text: &str) -> Vec<String> {
        parse(path, text.as_bytes(), soon()).unwrap().definitions(None).into_iter().map(|d| d.name).collect()
    }

    #[test]
    fn every_query_compiles() {
        for g in &GRAMMARS {
            assert!(g.compiled().is_some(), "{}", g.name);
        }
    }

    #[test]
    fn grammars_by_path() {
        assert_eq!(grammar_for("src/main.rs").unwrap().name, "Rust");
        assert!(grammar_for("web/App.tsx").unwrap().extensions.contains(&"tsx"));
        assert!(grammar_for("web/app.ts").unwrap().extensions.is_empty());
        assert_eq!(grammar_for("lib/a.h").unwrap().family, grammar_for("lib/a.cpp").unwrap().family);
        assert_eq!(family_languages("c"), ["C", "C++"]);
        assert_eq!(family_languages("js"), ["TypeScript", "JavaScript"]);
        assert!(grammar_for("README.md").is_none());
        assert!(grammar_for("Makefile").is_none());
    }

    #[test]
    fn rust() {
        let src = "struct Foo { a: u8 }\nimpl Foo {\n    fn bar(&self) -> u8 { helper(self.a) }\n}\nfn helper(x: u8) -> u8 { x }\nenum E { A }\ntrait T {}\nmod m {}\nmacro_rules! mac { () => {} }\n";
        assert_eq!(names("a.rs", src), ["Foo", "bar", "helper", "E", "T", "m", "mac"]);
        let helper = parse("a.rs", src.as_bytes(), soon()).unwrap().definitions(Some("helper"));
        assert_eq!(helper, [Definition { name: "helper".into(), line: 4, kind: "function".into() }]);
    }

    #[test]
    fn typescript_and_tsx() {
        let ts =
            "export function load(id: string) {}\nclass Store { get(k: string) {} }\ninterface Item { id: string }\nconst f = () => 1;\n";
        let n = names("a.ts", ts);
        for want in ["load", "Store", "get", "Item", "f"] {
            assert!(n.iter().any(|x| x == want), "{want} in {n:?}");
        }
        let tsx = "export function App() { return <div className=\"a\">{x}</div>; }\n";
        assert_eq!(names("a.tsx", tsx), ["App"]);
    }

    #[test]
    fn other_languages() {
        let cases: &[(&str, &str, &[&str])] = &[
            ("a.js", "function f() {}\nclass C { m() {} }\n", &["f", "C", "m"]),
            ("a.py", "def f():\n    pass\nclass C:\n    def m(self): pass\n", &["f", "C", "m"]),
            ("a.go", "package p\nfunc F() {}\ntype T struct{}\nfunc (t T) M() {}\n", &["F", "T", "M"]),
            ("A.java", "class A { void m() {} }\ninterface I {}\n", &["A", "m", "I"]),
            ("a.c", "int f(void) { return 0; }\nstruct s { int a; };\n", &["f", "s"]),
            ("a.cpp", "class K { void m(); };\nint g() { return 0; }\n", &["K", "g"]),
            // a header is read as C++: its classes too, and C still
            ("a.h", "class Widget { void draw(); };\nint f(void);\nstruct s { int a; };\n", &["Widget", "s"]),
            ("a.cs", "namespace N { class C { void M() {} } }\n", &["C", "M"]),
            ("a.rb", "module M\n  class C\n    def m; end\n  end\nend\n", &["M", "C", "m"]),
            ("a.php", "<?php\nfunction f() {}\nclass C { function m() {} }\n", &["f", "C", "m"]),
        ];
        for (path, src, want) in cases {
            let n = names(path, src);
            for w in *want {
                assert!(n.iter().any(|x| x == w), "{path}: {w} in {n:?}");
            }
        }
    }

    #[test]
    fn the_name_at_a_place() {
        let src = "fn main() {\n    let s = \"helper\"; // helper\n    helper(s);\n}\n";
        let p = parse("a.rs", src.as_bytes(), soon()).unwrap();
        assert_eq!(p.name_at(2, 4).as_deref(), Some("helper"));
        assert_eq!(p.name_at(2, 9).as_deref(), Some("helper"));
        assert_eq!(p.name_at(0, 3).as_deref(), Some("main"));
        // a keyword, a string, a comment, punctuation, out of the file
        assert_eq!(p.name_at(0, 0), None);
        assert_eq!(p.name_at(1, 14), None);
        assert_eq!(p.name_at(1, 27), None);
        assert_eq!(p.name_at(2, 10), None);
        assert_eq!(p.name_at(9, 0), None);
    }

    #[test]
    fn columns_count_utf16_units() {
        // 'é' is one UTF-16 unit and two bytes, '😀' two units and four bytes
        let src = "let s = \"é😀\"; let value = 1;\n";
        let p = parse("a.js", src.as_bytes(), soon()).unwrap();
        let at = "let s = \"é😀\"; let ".encode_utf16().count();
        assert_eq!(p.name_at(0, at).as_deref(), Some("value"));
        assert_eq!(byte_column("é😀a", 3), Some(6));
        assert_eq!(byte_column("ab", 10), Some(1));
        assert_eq!(byte_column("", 0), None);
    }

    #[test]
    fn a_broken_file_still_has_tags() {
        assert_eq!(names("a.rs", "fn ok() {}\nfn broken( {\n"), ["ok"]);
        assert!(defined_names("a.unknown", "fn x() {}").is_empty());
    }
}
