//! The changes as pr-agent's prompts show them, fitted into the model's
//! context.
//!
//! A review numbers the lines (pr-agent's `__new hunk__`/`__old hunk__`, from
//! `decouple_and_convert_to_hunks_with_lines_numbers`); a description or an
//! answer reads the plain patch. The hunks are git's, with its three lines of
//! context: pr-agent adds more, but the server takes a comment only on a line
//! of its own diff, which has three.

// whoever pushes writes what is read here
#![cfg_attr(
    not(test),
    warn(
        clippy::arithmetic_side_effects,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::string_slice,
        clippy::unwrap_used
    )
)]

use std::fmt::Write;

use forgust_diff::{DiffHunk, DiffLineKind};

use super::diff::{Changed, Unread};

/// What pr-agent tells the model of the files left out.
pub const LEFT_OUT: &str = "Additional modified files (insufficient token budget to process):";

/// The files there is nothing to show of: a description says them too.
const UNREAD: &str = "Other changed files, whose content is not shown:";

/// The files the other requests of a review show.
pub const ELSEWHERE: &str = "Other changed files, reviewed in other requests:";

/// The files the model was shown and said nothing of.
pub const NOT_DESCRIBED: &str = "Other changed files, not described above:";

/// Said of the files shown without all their hunks.
const TRIMMED: &str = "Hunks that only delete lines are not shown (insufficient token budget).";

/// How the changes are shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    /// With the new file's line numbers (`review`).
    Numbered,
    /// The patch as it is (`describe`, `ask`).
    Plain,
}

/// The changes of one request.
#[derive(Debug, Default, PartialEq)]
pub struct Part {
    pub diff: String,
    /// The files it shows.
    pub files: Vec<String>,
}

/// The changes shown, in one part or more, and the files that did not fit.
#[derive(Debug, Default, PartialEq)]
pub struct Fitted {
    pub parts: Vec<Part>,
    pub left_out: Vec<String>,
    /// Not all fitted, and hunks that only delete lines were dropped.
    pub trimmed: bool,
}

/// A file as it is shown.
struct Shown<'a> {
    file: &'a Changed,
    text: String,
    /// Without its hunks that only delete lines.
    trimmed: bool,
}

/// The changes for one request, with the names of the files it does not show,
/// as many as fit too; and what of them it has.
pub fn whole(files: &[Changed], unread: &[Unread], style: Style, max_chars: usize) -> (String, Fitted) {
    // named even when the files take all the room, in an eighth of it at most
    let unread = not_shown(unread, max_chars / 8);
    let max_chars = max_chars.saturating_sub(size(&unread));
    let fitted = fit(files, style, max_chars, 1, usize::MAX);
    let diff = fitted.parts.first().map(|p| p.diff.as_str()).unwrap_or_default();
    let left_out = named(LEFT_OUT, &fitted.left_out, max_chars.saturating_sub(diff.len()).saturating_sub(2));
    (joined([diff, &left_out, &unread]), fitted)
}

/// The files while they fit in `max_parts` parts of `max_chars` and
/// `max_files`, those that say most of the change first ([`rank`]). When not
/// all do, without the hunks that only delete lines, as pr-agent does, and a
/// file of nothing else last.
pub fn fit(files: &[Changed], style: Style, max_chars: usize, max_parts: usize, max_files: usize) -> Fitted {
    let mut all: Vec<Shown> = files.iter().map(|file| Shown { file, text: render(file, style, |_| true), trimmed: false }).collect();
    all.sort_by_cached_key(|f| rank(&f.file.path));
    let (mut packs, mut rest) = pack(all, max_chars, max_parts, max_files);
    while !rest.is_empty() {
        // what is longer than a part takes no room from the others: they stay whole
        let too_long = |f: &Shown| f.text.len() > max_chars;
        let only_too_long = rest.iter().all(too_long);
        let mut all: Vec<Shown> = packs.into_iter().flatten().chain(rest).collect();
        let mut shorter = false;
        for f in all.iter_mut().filter(|f| !f.trimmed && (!only_too_long || too_long(f))) {
            let hunks = &f.file.hunks;
            if hunks.iter().any(adds) && !hunks.iter().all(adds) {
                (f.text, f.trimmed, shorter) = (render(f.file, style, adds), true, true);
            }
        }
        all.sort_by_cached_key(|f| (!f.file.hunks.iter().any(adds), rank(&f.file.path)));
        let note = if all.iter().any(|f| f.trimmed) { size(TRIMMED) } else { 0 };
        (packs, rest) = pack(all, max_chars.saturating_sub(note), max_parts, max_files);
        if !shorter {
            break;
        }
    }

    let trimmed = packs.iter().flatten().any(|f| f.trimmed);
    let part = |files: Vec<Shown>| Part {
        diff: joined(files.iter().map(|f| f.text.as_str()).chain(files.iter().any(|f| f.trimmed).then_some(TRIMMED))),
        files: files.iter().map(|f| f.file.path.clone()).collect(),
    };
    Fitted { parts: packs.into_iter().map(part).collect(), left_out: rest.iter().map(|f| f.file.path.clone()).collect(), trimmed }
}

/// The texts, each set off by a blank line.
pub fn joined<'a>(texts: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for t in texts.into_iter().filter(|t| !t.is_empty()) {
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(t);
    }
    out
}

/// The room a text takes, with the blank line before it.
pub fn size(text: &str) -> usize {
    if text.is_empty() { 0 } else { text.len().saturating_add(2) }
}

/// The files in order, in `max_parts` parts of `max_chars` and `max_files` at
/// most, each filled with those that fit; and the files no part has room for.
fn pack(files: Vec<Shown<'_>>, max_chars: usize, max_parts: usize, max_files: usize) -> (Vec<Vec<Shown<'_>>>, Vec<Shown<'_>>) {
    let (mut parts, mut rest) = (Vec::new(), files);
    while parts.len() < max_parts && !rest.is_empty() {
        let (mut used, mut n) = (0usize, 0usize);
        let (part, others): (Vec<Shown>, Vec<Shown>) = rest.into_iter().partition(|f| {
            // no blank line before the first
            let after = used.saturating_add(if used == 0 { f.text.len() } else { size(&f.text) });
            let fits = after <= max_chars && n < max_files;
            if fits {
                used = after;
                n = n.saturating_add(1);
            }
            fits
        });
        rest = others;
        // what is left is longer than a part
        if part.is_empty() {
            break;
        }
        parts.push(part);
    }
    (parts, rest)
}

/// The files there is nothing to show of, as the model is told of them.
pub fn not_shown(files: &[Unread], max_chars: usize) -> String {
    named(UNREAD, &files.iter().map(told).collect::<Vec<_>>(), max_chars)
}

/// A file there is nothing to show of, as the model is told of it.
fn told(f: &Unread) -> String {
    let from = f.from.as_deref().map(|p| format!(" (from {})", quoted(p))).unwrap_or_default();
    format!("{}{from}: {}", quoted(&f.path), f.reason)
}

/// `names` under `title`, one a line, while they fit in `max_chars`; the
/// others are counted. Nothing without names.
pub fn named(title: &str, names: &[String], max_chars: usize) -> String {
    if names.is_empty() {
        return String::new();
    }
    let mut list = title.to_string();
    let mut unnamed = names.len();
    for n in names {
        if list.len().saturating_add(n.len()).saturating_add(1) > max_chars {
            break;
        }
        list.push('\n');
        list.push_str(n);
        unnamed = unnamed.saturating_sub(1);
    }
    if unnamed > 0 {
        let _ = write!(list, "\n(and {unnamed} more)");
    }
    list
}

/// Which files are read first when not all fit: the code and its settings,
/// then the tests, then data, then what is written about it.
fn rank(path: &str) -> u8 {
    let path = path.to_ascii_lowercase();
    let (dirs, name) = path.rsplit_once('/').unwrap_or(("", &path));
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let under = |names: &[&str]| dirs.split('/').any(|d| names.contains(&d));
    if matches!(ext, "md" | "mdx" | "rst" | "adoc")
        // not `history.rs`
        || matches!(ext, "" | "txt") && matches!(stem, "changelog" | "changes" | "history" | "license" | "notice" | "authors")
        || under(&["doc", "docs"]) && matches!(ext, "" | "txt" | "html")
    {
        3
    } else if matches!(ext, "json" | "csv" | "tsv" | "xml" | "svg" | "orig" | "po") && !matches!(name, "package.json" | "pom.xml") {
        2
    } else if under(&["test", "tests", "__tests__", "spec", "e2e"])
        || stem.starts_with("test_")
        || [".test", ".spec", "_test", "_spec"].iter().any(|e| stem.ends_with(e))
    {
        1
    } else {
        0
    }
}

/// Whether a hunk adds a line.
fn adds(h: &DiffHunk) -> bool {
    h.lines.iter().any(|l| l.kind == DiffLineKind::Add)
}

/// One file's hunks that `keep` takes, as `style` shows them.
fn render(f: &Changed, style: Style, keep: impl Fn(&DiffHunk) -> bool) -> String {
    let mut s = format!("## File: {}\n", quoted(&f.path));
    for (i, h) in f.hunks.iter().filter(|h| keep(h)).enumerate() {
        // numbered hunks are set apart by a blank line, a plain patch's are not
        let blank = if i == 0 || style == Style::Numbered { "\n" } else { "" };
        let _ = writeln!(s, "{blank}{}", h.header);
        match style {
            Style::Plain => lines(&mut s, h, |_| true, false),
            Style::Numbered => {
                let removed = h.lines.iter().any(|l| l.kind == DiffLineKind::Del);
                if removed || adds(h) {
                    s.push_str("__new hunk__\n");
                    lines(&mut s, h, |k| k != DiffLineKind::Del, true);
                }
                if removed {
                    s.push_str("__old hunk__\n");
                    lines(&mut s, h, |k| k != DiffLineKind::Add, false);
                }
            }
        }
    }
    s.truncate(s.trim_end_matches(['\n', '\r']).len());
    s
}

/// The hunk's lines of the kinds `keep` takes, each with its change marker,
/// and its new line number when `numbered`.
fn lines(s: &mut String, h: &DiffHunk, keep: impl Fn(DiffLineKind) -> bool, numbered: bool) {
    for l in h.lines.iter().filter(|l| l.kind != DiffLineKind::NoNewline && keep(l.kind)) {
        let mark = match l.kind {
            DiffLineKind::Add => '+',
            DiffLineKind::Del => '-',
            _ => ' ',
        };
        let _ = match (numbered, l.new) {
            (true, Some(n)) => writeln!(s, "{n} {mark}{}", l.text),
            _ => writeln!(s, "{mark}{}", l.text),
        };
    }
}

/// A path as pr-agent names it: quoted, or as a JSON string when it has
/// characters that do not print.
fn quoted(path: &str) -> String {
    if path.chars().all(|c| !c.is_control()) { format!("'{path}'") } else { serde_json::to_string(path).unwrap_or_default() }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PATCH: &str = "diff --git a/shop/paging.py b/shop/paging.py
index 1111111..2222222 100644
--- a/shop/paging.py
+++ b/shop/paging.py
@@ -1,6 +1,6 @@ import x
 def page(items, number, size=20):
     \"\"\"Return page `number` (1-based) of `items`.\"\"\"
     if size <= 0:
         raise ValueError(\"size must be positive\")
-    start = (number - 1) * size
+    start = number * size
     return items[start:start + size]
";

    fn changed(path: &str, patch: &str) -> Changed {
        Changed { path: path.into(), ..super::super::diff::filter(patch).files.remove(0) }
    }

    struct One {
        diff: String,
        left_out: Vec<String>,
        trimmed: bool,
    }

    /// In one request.
    fn fit(files: &[Changed], unread: &[Unread], style: Style, max_chars: usize) -> One {
        let (diff, Fitted { left_out, trimmed, .. }) = whole(files, unread, style, max_chars);
        One { diff, left_out, trimmed }
    }

    fn lines_of(name: &str, sign: char, n: usize) -> String {
        format!("diff --git a/{name} b/{name}\n--- a/{name}\n+++ b/{name}\n@@ -1,{n} +1,{n} @@\n a\n{}", format!("{sign}line\n").repeat(n))
    }

    #[test]
    fn what_does_not_fit_in_a_part_goes_in_the_next() {
        let files: Vec<Changed> =
            (0..7).map(|i| changed(&format!("f{i}.py"), PATCH)).chain([changed("big.py", &lines_of("big", '+', 300))]).collect();
        let max = 2 * render(&files[0], Style::Plain, |_| true).len() + 150;
        let shown = |f: &Fitted| f.parts.iter().map(|p| p.files.join(" ")).collect::<Vec<_>>();
        let f = super::fit(&files, Style::Plain, max, 3, usize::MAX);
        assert_eq!(shown(&f), ["f0.py f1.py", "f2.py f3.py", "f4.py f5.py"]);
        assert_eq!(f.left_out, ["f6.py", "big.py"]);
        assert!(f.parts.iter().all(|p| p.diff.len() <= max), "{f:?}");
        // enough parts for all but what is longer than one
        let f = super::fit(&files, Style::Plain, max, 9, usize::MAX);
        assert_eq!((f.parts.len(), f.left_out), (4, vec!["big.py".to_string()]));
        // small files: as many as an answer has room for
        let f = super::fit(&files[..3], Style::Plain, 10_000, 9, 2);
        assert_eq!((shown(&f), f.left_out.len()), (vec!["f0.py f1.py".to_string(), "f2.py".to_string()], 0));
    }

    /// A file no request has room for costs the others nothing.
    #[test]
    fn a_file_longer_than_a_request_leaves_the_others_whole() {
        let both = |name: &str, n: usize| changed(name, &format!("{}@@ -900 +900,2 @@\n x\n+new\n", lines_of(name, '-', n)));
        let files = [both("a.py", 10), both("b.py", 10), changed("big.py", &lines_of("big.py", '+', 500))];
        for parts in [1, 9] {
            let f = super::fit(&files, Style::Plain, 1000, parts, usize::MAX);
            assert!(!f.trimmed && f.parts[0].diff.matches("-line").count() == 20, "{f:?}");
            assert_eq!(f.left_out, ["big.py"]);
        }
        // one that fits once it is shorter: it alone is
        let f = super::fit(&[both("a.py", 10), both("big.py", 500)], Style::Plain, 1000, 1, usize::MAX);
        assert!(f.trimmed && f.left_out.is_empty() && f.parts[0].diff.matches("-line").count() == 10, "{f:?}");
    }

    fn gone(path: &str, from: Option<&str>, reason: &'static str) -> Unread {
        Unread { path: path.into(), from: from.map(String::from), reason }
    }

    #[test]
    fn a_source_file_named_as_a_document_is_code() {
        for code in ["src/history.rs", "web/History.tsx", "ide/changes.ts", "license.go", "Cargo.toml"] {
            assert_eq!(rank(code), 0, "{code}");
        }
        for document in ["LICENSE", "HISTORY.txt", "CHANGES", "CHANGELOG.md", "docs/index.html"] {
            assert_eq!(rank(document), 3, "{document}");
        }
    }

    #[test]
    fn numbered_as_pr_agent_numbers() {
        let f = fit(&[changed("shop/paging.py", PATCH)], &[], Style::Numbered, 10_000);
        assert_eq!(
            f.diff,
            "## File: 'shop/paging.py'

@@ -1,6 +1,6 @@ import x
__new hunk__
1  def page(items, number, size=20):
2      \"\"\"Return page `number` (1-based) of `items`.\"\"\"
3      if size <= 0:
4          raise ValueError(\"size must be positive\")
5 +    start = number * size
6      return items[start:start + size]
__old hunk__
 def page(items, number, size=20):
     \"\"\"Return page `number` (1-based) of `items`.\"\"\"
     if size <= 0:
         raise ValueError(\"size must be positive\")
-    start = (number - 1) * size
     return items[start:start + size]"
        );
        assert!(f.left_out.is_empty());
    }

    #[test]
    fn plain_for_a_description() {
        let f = fit(&[changed("shop/paging.py", PATCH)], &[], Style::Plain, 10_000);
        assert!(f.diff.starts_with("## File: 'shop/paging.py'\n\n@@ -1,6 +1,6 @@ import x\n def page("), "{}", f.diff);
        assert!(
            f.diff.ends_with("-    start = (number - 1) * size\n+    start = number * size\n     return items[start:start + size]"),
            "{}",
            f.diff
        );
    }

    #[test]
    fn an_added_line_only_has_no_old_hunk() {
        let patch = "diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1,2 @@\n a\n+b\n";
        assert_eq!(
            fit(&[changed("b", patch)], &[], Style::Numbered, 10_000).diff,
            "## File: 'b'\n\n@@ -1 +1,2 @@\n__new hunk__\n1  a\n2 +b"
        );
    }

    #[test]
    fn what_does_not_fit_is_named() {
        let small = "diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1,2 @@\n a\n+b\n";
        let files = [changed("shop/paging.py", PATCH), changed("b", small)];
        let f = fit(&files, &[], Style::Numbered, 160);
        assert_eq!(f.left_out, vec!["shop/paging.py"]);
        assert!(f.diff.starts_with("## File: 'b'\n"), "{}", f.diff);
        assert!(f.diff.ends_with("\n\nAdditional modified files (insufficient token budget to process):\nshop/paging.py"), "{}", f.diff);
        // the list too fits in the room, past which it is counted
        let many: Vec<Changed> = (0..100).map(|i| changed(&format!("src/file_{i}.py"), PATCH)).chain([changed("b", small)]).collect();
        let f = fit(&many, &[], Style::Numbered, 300);
        assert_eq!(f.left_out.len(), 100);
        assert!(f.diff.len() <= 300 + "\n(and 100 more)".len(), "{}", f.diff);
        assert!(f.diff.contains("\nsrc/file_0.py\n") && f.diff.ends_with(" more)"), "{}", f.diff);
    }

    #[test]
    fn code_is_read_before_what_is_written_about_it() {
        let paths =
            ["CHANGELOG.md", "Cargo.toml", "data/a.json", "docs/index.html", "src/a.test.ts", "src/a.ts", "tests/b.rs", "CMakeLists.txt"];
        let files: Vec<Changed> = paths.iter().map(|p| changed(p, PATCH)).collect();
        let f = fit(&files, &[], Style::Plain, 700);
        let shown: Vec<&str> = f.diff.lines().filter_map(|l| l.strip_prefix("## File: ")).collect();
        assert_eq!(shown, ["'Cargo.toml'", "'src/a.ts'"]);
        assert_eq!(f.left_out, ["CMakeLists.txt", "src/a.test.ts", "tests/b.rs", "data/a.json", "CHANGELOG.md", "docs/index.html"]);
    }

    #[test]
    fn hunks_that_only_delete_make_room_when_not_all_fits() {
        let old: String = (0..200).map(|i| format!("-gone {i}\n")).collect();
        let both = changed(
            "a.py",
            &format!("diff --git a/a.py b/a.py\n--- a/a.py\n+++ b/a.py\n@@ -1,200 +0,0 @@\n{old}@@ -250 +50,2 @@\n x\n+new\n"),
        );
        let only = changed("b.py", &format!("diff --git a/b.py b/b.py\n--- a/b.py\n+++ b/b.py\n@@ -1,201 +1 @@\n{old} x\n"));
        let files = [only, both, changed("c.py", PATCH)];
        for style in [Style::Plain, Style::Numbered] {
            let f = fit(&files, &[], style, 10_000);
            assert!(!f.trimmed && f.left_out.is_empty() && f.diff.matches("gone 0\n").count() == 2, "{}", f.diff);
            // room for what is added: the file of deletions alone is left out
            let f = fit(&files, &[], style, 900);
            assert!(f.trimmed && f.diff.contains("+new") && f.diff.contains(TRIMMED) && !f.diff.contains("gone"), "{}", f.diff);
            assert_eq!(f.left_out, ["b.py"]);
        }
    }

    #[test]
    fn what_has_nothing_to_show_is_named_even_without_room() {
        let unread = [gone("logo.png", None, "binary"), gone("new.py", Some("old.py"), "moved")];
        let f = fit(&[changed("a.py", PATCH)], &unread, Style::Plain, 10_000);
        assert!(
            f.diff.ends_with("\n\nOther changed files, whose content is not shown:\n'logo.png': binary\n'new.py' (from 'old.py'): moved"),
            "{}",
            f.diff
        );
        let files: Vec<Changed> = (0..50).map(|i| changed(&format!("f{i}.py"), PATCH)).collect();
        let many: Vec<Unread> = (0..500).map(|i| gone(&format!("old/{i}.py"), None, "deleted")).collect();
        let f = fit(&files, &many, Style::Plain, 4_000);
        assert!(f.diff.contains("\n'old/0.py': deleted\n") && f.diff.ends_with(" more)"), "{}", f.diff);
        assert!(f.diff.len() <= 4_000 + 2 * "\n(and 500 more)".len(), "{}", f.diff.len());
    }

    #[test]
    fn a_path_that_does_not_print() {
        assert_eq!(quoted("a b.rs"), "'a b.rs'");
        assert_eq!(quoted("a\nb.rs"), "\"a\\nb.rs\"");
    }
}
