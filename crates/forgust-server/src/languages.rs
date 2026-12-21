//! Language breakdown of a tree by file extension: a small table of common
//! languages (colours as in GitHub's linguist), not a full classifier.
//! Documentation, vendored and generated paths are left out.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LanguageShare {
    pub name: String,
    /// `#rrggbb`
    pub color: String,
    pub bytes: u64,
}

/// Lines of a language.
#[derive(Debug, Clone, Serialize, Deserialize, ToSchema)]
pub struct LanguageLines {
    pub name: String,
    pub lines: u64,
}

/// (extensions or exact file names, language, colour)
const TABLE: &[(&[&str], &str, &str)] = &[
    (&["c", "h"], "C", "#555555"),
    (&["cc", "cpp", "cxx", "hh", "hpp", "hxx"], "C++", "#f34b7d"),
    (&["rs"], "Rust", "#dea584"),
    (&["go"], "Go", "#00add8"),
    (&["py", "pyi"], "Python", "#3572a5"),
    (&["js", "mjs", "cjs", "jsx"], "JavaScript", "#f1e05a"),
    (&["ts", "tsx", "mts", "cts"], "TypeScript", "#3178c6"),
    (&["java"], "Java", "#b07219"),
    (&["kt", "kts"], "Kotlin", "#a97bff"),
    (&["swift"], "Swift", "#f05138"),
    (&["cs"], "C#", "#178600"),
    (&["rb"], "Ruby", "#701516"),
    (&["php"], "PHP", "#4f5d95"),
    (&["pl", "pm"], "Perl", "#0298c3"),
    (&["sh", "bash", "zsh"], "Shell", "#89e051"),
    (&["s", "asm"], "Assembly", "#6e4c13"),
    (&["lua"], "Lua", "#000080"),
    (&["hs"], "Haskell", "#5e5086"),
    (&["ml", "mli"], "OCaml", "#ef7a08"),
    (&["scala"], "Scala", "#c22d40"),
    (&["dart"], "Dart", "#00b4ab"),
    (&["ex", "exs"], "Elixir", "#6e4a7e"),
    (&["erl", "hrl"], "Erlang", "#b83998"),
    (&["zig"], "Zig", "#ec915c"),
    (&["nix"], "Nix", "#7e7eff"),
    (&["vue"], "Vue", "#41b883"),
    (&["svelte"], "Svelte", "#ff3e00"),
    (&["html", "htm"], "HTML", "#e34c26"),
    (&["css"], "CSS", "#663399"),
    (&["scss", "sass"], "SCSS", "#c6538c"),
    (&["y", "yy"], "Yacc", "#4b6c4b"),
    (&["l", "lex"], "Lex", "#dbca00"),
    (&["dts", "dtsi"], "Device Tree", "#f0c674"),
    (&["cmake"], "CMake", "#da3434"),
    (&["mk", "Makefile", "makefile", "GNUmakefile", "Kbuild"], "Makefile", "#427819"),
    (&["Dockerfile"], "Dockerfile", "#384d54"),
    (&["sql"], "SQL", "#e38c00"),
    (&["tf"], "HCL", "#844fba"),
];

/// Languages the Smart View tells besides, with no share of the language bar: (language, colour).
const MORE: &[(&str, &str)] = &[
    ("Astro", "#ff5a03"),
    ("Clojure", "#db5855"),
    ("CoffeeScript", "#244776"),
    ("Crystal", "#000100"),
    ("Cuda", "#3a4e3a"),
    ("Cython", "#fedf5b"),
    ("D", "#ba595e"),
    ("Elm", "#60b5cc"),
    ("Emacs Lisp", "#c065db"),
    ("F#", "#b845fc"),
    ("Fortran", "#4d41b1"),
    ("GDScript", "#355570"),
    ("Gleam", "#ffaff3"),
    ("Groovy", "#4298b8"),
    ("Julia", "#a270ba"),
    ("Jupyter Notebook", "#da5b0b"),
    ("Less", "#1d365d"),
    ("Luau", "#00a2ff"),
    ("MATLAB", "#e16737"),
    ("Nim", "#ffc200"),
    ("Objective-C", "#438eff"),
    ("Objective-C++", "#6866fb"),
    ("Pascal", "#e3f171"),
    ("PowerShell", "#012456"),
    ("QML", "#44a51c"),
    ("R", "#198ce7"),
    ("Solidity", "#aa6746"),
    ("SystemVerilog", "#dae1c2"),
    ("TeX", "#3d6117"),
    ("VHDL", "#adb2cb"),
    ("Vala", "#a56de2"),
    ("Visual Basic .NET", "#945db7"),
];

/// Kinds of files that are not programming languages (data, markup, prose):
/// they have a name to search by, and no share of the language bar.
/// (extensions or exact file names, name)
const OTHER: &[(&[&str], &str)] = &[
    (&["md", "markdown", "mdx"], "Markdown"),
    (&["yml", "yaml"], "YAML"),
    (&["toml"], "TOML"),
    (&["json", "jsonc", "json5"], "JSON"),
    (&["xml", "xsd", "xsl", "xslt"], "XML"),
    (&["ini", "cfg", "editorconfig", ".editorconfig"], "INI"),
    (&["txt"], "Text"),
    (&["rst"], "reStructuredText"),
    (&["adoc", "asciidoc"], "AsciiDoc"),
    (&["tex", "sty"], "TeX"),
    (&["csv", "tsv"], "CSV"),
    (&["svg"], "SVG"),
    (&["proto"], "Protocol Buffers"),
    (&["graphql", "gql"], "GraphQL"),
    (&["diff", "patch"], "Diff"),
];

/// The last segment of a path, and its extension (what follows its last dot).
pub fn name_and_extension(path: &str) -> (&str, Option<&str>) {
    let name = path.rsplit('/').next().unwrap_or(path);
    (name, name.rsplit_once('.').map(|(_, e)| e))
}

/// What a file is, from its name: a programming language, or a kind of data,
/// markup or prose. Code search filters on it.
pub fn file_type_of(path: &str) -> Option<&'static str> {
    language_of(path).map(|(name, _)| name).or_else(|| {
        let (name, ext) = name_and_extension(path);
        OTHER.iter().find(|(keys, _)| keys.iter().any(|k| *k == name || Some(*k) == ext)).map(|(_, kind)| *kind)
    })
}

/// A language's colour, by its name (`Rust`): as the language bar shows it.
pub fn color_of(name: &str) -> Option<&'static str> {
    TABLE.iter().map(|(_, n, c)| (*n, *c)).chain(MORE.iter().copied()).find(|(n, _)| *n == name).map(|(_, c)| c)
}

/// Every name `file_type_of` gives, in alphabetical order.
pub fn names() -> Vec<&'static str> {
    let mut names: Vec<&str> = TABLE.iter().map(|(_, name, _)| *name).chain(OTHER.iter().map(|(_, name)| *name)).collect();
    names.sort_unstable_by_key(|n| n.to_lowercase());
    names.dedup();
    names
}

/// Binary content: a NUL byte near the start, as git decides it.
pub fn is_binary(data: &[u8]) -> bool {
    data.iter().take(8000).any(|&b| b == 0)
}

/// The programming language of a file, from its name: (name, colour).
fn language_of(path: &str) -> Option<(&'static str, &'static str)> {
    let (name, ext) = name_and_extension(path);
    TABLE.iter().find(|(keys, _, _)| keys.iter().any(|k| *k == name || Some(*k) == ext)).map(|(_, l, c)| (*l, *c))
}

/// Paths a language bar should ignore (documentation, vendored, generated).
fn ignored(path: &str) -> bool {
    const DIRS: &[&str] = &["Documentation/", "docs/", "doc/", "vendor/", "third_party/", "node_modules/", "dist/", "build/"];
    DIRS.iter().any(|d| path.starts_with(d) || path.contains(&format!("/{d}"))) || path.ends_with(".min.js") || path.ends_with(".min.css")
}

/// Bytes per language, largest first.
pub fn breakdown<'a>(files: impl IntoIterator<Item = (&'a str, u64)>) -> Vec<LanguageShare> {
    let mut by: std::collections::HashMap<&'static str, (u64, &'static str)> = Default::default();
    for (path, size) in files {
        if ignored(path) {
            continue;
        }
        if let Some((lang, color)) = language_of(path) {
            by.entry(lang).or_insert((0, color)).0 += size;
        }
    }
    let mut out: Vec<LanguageShare> =
        by.into_iter().map(|(name, (bytes, color))| LanguageShare { name: name.into(), color: color.into(), bytes }).collect();
    out.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.name.cmp(&b.name)));
    out
}

/// Lines per language, most first: the files the bar counts (documentation and vendored paths
/// left out), each with its lines.
pub fn line_breakdown<'a>(files: impl IntoIterator<Item = (&'a str, u64)>) -> Vec<LanguageLines> {
    breakdown(files).into_iter().map(|l| LanguageLines { name: l.name, lines: l.bytes }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_by_language_skipping_docs() {
        let files = [("src/main.rs", 30), ("src/lib.rs", 12), ("app.py", 50), ("docs/conf.py", 400), ("README.md", 90)];
        let b = line_breakdown(files.iter().map(|(p, n)| (*p, *n as u64)));
        let got: Vec<_> = b.iter().map(|l| (l.name.as_str(), l.lines)).collect();
        assert_eq!(got, vec![("Python", 50), ("Rust", 42)]);
    }

    #[test]
    fn by_extension_and_name_skipping_docs() {
        let files =
            [("src/main.rs", 300), ("Makefile", 50), ("kernel/sched.c", 900), ("include/x.h", 100), ("docs/guide.py", 999), ("README", 10)];
        let b = breakdown(files.iter().map(|(p, s)| (*p, *s as u64)));
        let names: Vec<_> = b.iter().map(|l| (l.name.as_str(), l.bytes)).collect();
        assert_eq!(names, vec![("C", 1000), ("Rust", 300), ("Makefile", 50)]);
    }

    #[test]
    fn data_and_prose_have_a_name_but_no_share_of_the_bar() {
        assert_eq!(file_type_of("docs/Guide.md"), Some("Markdown"));
        assert_eq!(file_type_of(".gitlab-ci.yml"), Some("YAML"));
        assert_eq!(file_type_of("src/main.rs"), Some("Rust"));
        assert_eq!(file_type_of("Makefile"), Some("Makefile"));
        assert_eq!(file_type_of("LICENSE"), None);
        assert!(breakdown([("README.md", 10), ("config.yaml", 10)]).is_empty());
        let names = names();
        assert!(names.contains(&"Markdown") && names.contains(&"Rust"));
        assert!(names.windows(2).all(|w| w[0].to_lowercase() < w[1].to_lowercase()), "sorted, no duplicates: {names:?}");
    }
}
