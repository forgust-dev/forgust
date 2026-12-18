//! A file's language, by its name: what a block's languages count, and which languages are
//! written together, as one project's.

pub fn of(path: &str) -> Option<&'static str> {
    let name = path.rsplit('/').next().unwrap_or(path);
    if crate::detect::is_dockerfile(name) {
        return Some("Dockerfile");
    }
    if name == "Makefile" || name == "makefile" || name == "GNUmakefile" {
        return Some("Makefile");
    }
    let ext = name.rsplit_once('.')?.1.to_ascii_lowercase();
    Some(match ext.as_str() {
        "rs" => "Rust",
        "ts" | "tsx" | "mts" | "cts" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "coffee" => "CoffeeScript",
        "py" | "pyi" => "Python",
        "pyx" | "pxd" => "Cython",
        "ipynb" => "Jupyter Notebook",
        "go" => "Go",
        "java" => "Java",
        "kt" | "kts" => "Kotlin",
        "scala" => "Scala",
        "groovy" => "Groovy",
        "clj" | "cljs" | "cljc" => "Clojure",
        "rb" => "Ruby",
        "php" => "PHP",
        "cs" => "C#",
        "fs" | "fsx" => "F#",
        "vb" => "Visual Basic .NET",
        "c" | "h" => "C",
        "cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx" | "ino" => "C++",
        "cu" => "Cuda",
        "qml" => "QML",
        "swift" => "Swift",
        "m" => "Objective-C",
        "mm" => "Objective-C++",
        "dart" => "Dart",
        "ex" | "exs" => "Elixir",
        "erl" | "hrl" => "Erlang",
        "gleam" => "Gleam",
        "hs" => "Haskell",
        "ml" | "mli" => "OCaml",
        "elm" => "Elm",
        "lua" => "Lua",
        "luau" => "Luau",
        "pl" | "pm" => "Perl",
        "r" => "R",
        "jl" => "Julia",
        "zig" => "Zig",
        "nim" => "Nim",
        "cr" => "Crystal",
        "d" => "D",
        "vala" => "Vala",
        "pas" => "Pascal",
        "f" | "f90" | "f95" => "Fortran",
        "sol" => "Solidity",
        "gd" => "GDScript",
        "sv" | "svh" => "SystemVerilog",
        "vhd" | "vhdl" => "VHDL",
        "nix" => "Nix",
        "asm" | "s" => "Assembly",
        "el" => "Emacs Lisp",
        "sql" => "SQL",
        "sh" | "bash" | "zsh" => "Shell",
        "ps1" | "psm1" => "PowerShell",
        "bat" | "cmd" => "Batch",
        "vbs" => "VBScript",
        "html" | "htm" => "HTML",
        "css" => "CSS",
        "scss" | "sass" => "SCSS",
        "less" => "Less",
        "vue" => "Vue",
        "svelte" => "Svelte",
        "astro" => "Astro",
        "tex" => "TeX",
        "md" | "mdx" => "Markdown",
        "proto" => "Protocol Buffers",
        "tf" | "hcl" => "HCL",
        "toml" => "TOML",
        "yml" | "yaml" => "YAML",
        "json" => "JSON",
        _ => return None,
    })
}

/// The languages one project is written in together, by the name of the first: TypeScript and Vue,
/// Java and Kotlin, C and C++. None for what comes with any code (a page, a shell script, a
/// Dockerfile, a query) and for what is none (prose, data).
pub fn family(language: &str) -> Option<&str> {
    Some(match language {
        "JavaScript" | "TypeScript" | "CoffeeScript" | "Vue" | "Svelte" | "Astro" => "JavaScript",
        "Python" | "Cython" | "Jupyter Notebook" => "Python",
        "Java" | "Kotlin" | "Scala" | "Groovy" => "Java",
        "C#" | "F#" | "Visual Basic .NET" => "C#",
        "C" | "C++" | "Cuda" | "QML" | "Assembly" => "C++",
        "Swift" | "Objective-C" | "Objective-C++" => "Swift",
        "Elixir" | "Erlang" | "Gleam" => "Elixir",
        "Shell" | "Batch" | "VBScript" | "HTML" | "CSS" | "SCSS" | "Less" | "TeX" | "SQL" | "HCL" | "Dockerfile" | "Makefile"
        | "Protocol Buffers" => {
            return None;
        }
        other if is_prose(other) => return None,
        other => other,
    })
}

/// Prose and data, which come with anything and tell nothing of what it is made of.
pub fn is_prose(language: &str) -> bool {
    matches!(language, "Markdown" | "JSON" | "YAML" | "TOML")
}

/// What a repository with no code of the [`family`] kinds is made of: scripts, pages, a document.
pub fn plain(language: &'static str) -> Option<&'static str> {
    match language {
        "Shell" | "Batch" | "VBScript" | "TeX" => Some(language),
        "HTML" | "CSS" | "SCSS" | "Less" => Some("HTML"),
        _ => None,
    }
}
