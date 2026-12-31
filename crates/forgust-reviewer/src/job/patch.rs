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

use super::diff::Changed;

/// What pr-agent tells the model of the files left out.
const LEFT_OUT: &str = "Additional modified files (insufficient token budget to process):";

/// How the changes are shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Style {
    /// With the new file's line numbers (`review`).
    Numbered,
    /// The patch as it is (`describe`, `ask`).
    Plain,
}

/// The changes shown, and the files that did not fit.
#[derive(Debug, Default, PartialEq)]
pub struct Fitted {
    pub diff: String,
    pub left_out: Vec<String>,
}

/// The files, in order, while they fit in `max_chars`; the others named at
/// the end, as many as fit too.
pub fn fit(files: &[Changed], style: Style, max_chars: usize) -> Fitted {
    let mut out = Fitted::default();
    // each part after the first is set off by a blank line
    let room =
        |diff: &String, text: &str| diff.len().saturating_add(text.len()).saturating_add(if diff.is_empty() { 0 } else { 2 }) <= max_chars;
    let push = |diff: &mut String, text: &str| {
        if !diff.is_empty() {
            diff.push_str("\n\n");
        }
        diff.push_str(text);
    };
    for f in files {
        let text = render(f, style);
        if room(&out.diff, &text) {
            push(&mut out.diff, &text);
        } else {
            out.left_out.push(f.path.clone());
        }
    }
    if !out.left_out.is_empty() {
        let mut list = LEFT_OUT.to_string();
        let mut unnamed = out.left_out.len();
        for p in &out.left_out {
            if !room(&out.diff, &format!("{list}\n{p}")) {
                break;
            }
            list.push('\n');
            list.push_str(p);
            unnamed = unnamed.saturating_sub(1);
        }
        if unnamed > 0 {
            let _ = write!(list, "\n(and {unnamed} more)");
        }
        push(&mut out.diff, &list);
    }
    out
}

/// One file, as `style` shows it.
fn render(f: &Changed, style: Style) -> String {
    let mut s = format!("## File: {}\n", quoted(&f.path));
    for (i, h) in f.hunks.iter().enumerate() {
        // numbered hunks are set apart by a blank line, a plain patch's are not
        let blank = if i == 0 || style == Style::Numbered { "\n" } else { "" };
        let _ = writeln!(s, "{blank}{}", h.header);
        match style {
            Style::Plain => lines(&mut s, h, |_| true, false),
            Style::Numbered => {
                let removed = h.lines.iter().any(|l| l.kind == DiffLineKind::Del);
                if removed || h.lines.iter().any(|l| l.kind == DiffLineKind::Add) {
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

    #[test]
    fn numbered_as_pr_agent_numbers() {
        let f = fit(&[changed("shop/paging.py", PATCH)], Style::Numbered, 10_000);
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
        let f = fit(&[changed("shop/paging.py", PATCH)], Style::Plain, 10_000);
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
        assert_eq!(fit(&[changed("b", patch)], Style::Numbered, 10_000).diff, "## File: 'b'\n\n@@ -1 +1,2 @@\n__new hunk__\n1  a\n2 +b");
    }

    #[test]
    fn what_does_not_fit_is_named() {
        let small = "diff --git a/b b/b\n--- a/b\n+++ b/b\n@@ -1 +1,2 @@\n a\n+b\n";
        let files = [changed("shop/paging.py", PATCH), changed("b", small)];
        let f = fit(&files, Style::Numbered, 160);
        assert_eq!(f.left_out, vec!["shop/paging.py"]);
        assert!(f.diff.starts_with("## File: 'b'\n"), "{}", f.diff);
        assert!(f.diff.ends_with("\n\nAdditional modified files (insufficient token budget to process):\nshop/paging.py"), "{}", f.diff);
        // the list too fits in the room, past which it is counted
        let many: Vec<Changed> = (0..100).map(|i| changed(&format!("src/file_{i}.py"), PATCH)).chain([changed("b", small)]).collect();
        let f = fit(&many, Style::Numbered, 300);
        assert_eq!(f.left_out.len(), 100);
        assert!(f.diff.len() <= 300 + "\n(and 100 more)".len(), "{}", f.diff);
        assert!(f.diff.contains("\nsrc/file_0.py\n") && f.diff.ends_with(" more)"), "{}", f.diff);
    }

    #[test]
    fn a_path_that_does_not_print() {
        assert_eq!(quoted("a b.rs"), "'a b.rs'");
        assert_eq!(quoted("a\nb.rs"), "\"a\\nb.rs\"");
    }
}
