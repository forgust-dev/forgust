//! The changes to review: `git diff` in the job's clone, with the files no
//! model should read taken out.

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

use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};

use forgust_diff::DiffHunk;

use super::patch::quoted;
use crate::report::Skipped;

/// Lines kept per file; a longer file is not reviewed.
const MAX_LINES_PER_FILE: usize = 3000;

/// git in `dir`. The runner's clone may belong to another user than the one
/// the image runs as: git would refuse it as of "dubious ownership".
fn git(dir: &Path) -> Command {
    let mut c = Command::new("git");
    c.args(["-c", "safe.directory=*", "-C"]).arg(dir);
    c
}

/// A commit id, and nothing git would read as anything else.
fn is_sha(rev: &str) -> bool {
    !rev.is_empty() && rev.bytes().all(|b| b.is_ascii_hexdigit())
}

/// `git diff base..head` in `dir`.
pub fn git_diff(dir: &Path, base: &str, head: &str) -> anyhow::Result<String> {
    if let Some(rev) = [base, head].into_iter().find(|r| !is_sha(r)) {
        bail!("not a commit id: `{rev}`");
    }
    let out = git(dir)
        // git's three lines of context: the lines the server takes comments on
        .args(["diff", "--no-color", "--no-ext-diff", "-M", "--unified=3", "--src-prefix=a/", "--dst-prefix=b/"])
        .arg(format!("{base}..{head}"))
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy_owned(out.stdout))
}

/// A file at `rev`, when it exists, cut at `max` bytes.
pub fn git_show(dir: &Path, rev: &str, path: &str, max: usize) -> Option<String> {
    // an empty rev would read the index: the merge request's own checkout
    if !is_sha(rev) {
        return None;
    }
    let out = git(dir).arg("show").arg(format!("{rev}:{path}")).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let mut s = String::from_utf8_lossy_owned(out.stdout);
    s.truncate(s.floor_char_boundary(max));
    Some(s)
}

/// Files that are never worth a model's time.
fn generated(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    const LOCKS: &[&str] = &[
        "Cargo.lock",
        "package-lock.json",
        "yarn.lock",
        "pnpm-lock.yaml",
        "bun.lockb",
        "go.sum",
        "poetry.lock",
        "uv.lock",
        "Pipfile.lock",
        "composer.lock",
        "Gemfile.lock",
        "flake.lock",
    ];
    LOCKS.contains(&name) || name.ends_with(".min.js") || name.ends_with(".min.css") || name.ends_with(".map") || name.ends_with(".snap")
}

/// A file the model reads.
#[derive(Debug, Clone)]
pub struct Changed {
    /// Its new path.
    pub path: String,
    pub hunks: Vec<DiffHunk>,
}

/// The files the model reads, and those taken out.
#[derive(Debug, Default)]
pub struct Filtered {
    pub files: Vec<Changed>,
    pub skipped: Vec<Skipped>,
    /// Those skipped, as the model is told of them.
    pub unread: Vec<String>,
}

/// Keep the files worth reviewing: not binary, deleted, generated, a lock
/// file, too long, or without a changed line.
pub fn filter(diff_text: &str) -> Filtered {
    let mut out = Filtered::default();
    for f in forgust_diff::parse_unified_diff(diff_text, MAX_LINES_PER_FILE) {
        let path = if f.new_path.is_empty() || f.status == "deleted" { f.old_path.clone() } else { f.new_path.clone() };
        let why = if f.binary {
            Some("binary")
        } else if f.status == "deleted" {
            Some("deleted")
        } else if generated(&path) {
            Some("generated or a lock file")
        } else if f.collapsed {
            Some("too many changed lines")
        } else if f.hunks.is_empty() {
            Some(if f.status == "renamed" { "moved" } else { "no line changed" })
        } else {
            None
        };
        match why {
            Some(reason) => {
                let from = if f.status == "renamed" { format!(" (from {})", quoted(&f.old_path)) } else { String::new() };
                out.unread.push(format!("{}{from}: {reason}", quoted(&path)));
                out.skipped.push(Skipped { path, reason: reason.into() });
            }
            None => out.files.push(Changed { path, hunks: f.hunks }),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs
index 1111111..2222222 100644
--- a/src/a.rs
+++ b/src/a.rs
@@ -1,3 +1,3 @@ fn main() {
 fn main() {
-    let x = 1;
+    let x = 2;
 }
diff --git a/Cargo.lock b/Cargo.lock
index 1111111..2222222 100644
--- a/Cargo.lock
+++ b/Cargo.lock
@@ -1 +1 @@
-a
+b
diff --git a/src/b.rs b/src/b.rs
deleted file mode 100644
index 3333333..0000000
--- a/src/b.rs
+++ /dev/null
@@ -1 +0,0 @@
-fn b() {}
diff --git a/src/c.rs b/src/c.rs
index 1111111..2222222 100644
--- a/src/c.rs
+++ b/src/c.rs
@@ -1 +1 @@
-fn c() {}
+fn c() -> u8 { 0 }
";

    #[test]
    fn a_moved_file_is_named_with_where_it_was() {
        let f = filter("diff --git a/old/a.rs b/new/a.rs\nsimilarity index 100%\nrename from old/a.rs\nrename to new/a.rs\n");
        assert_eq!(f.unread, ["'new/a.rs' (from 'old/a.rs'): moved"]);
        assert_eq!(f.skipped, vec![Skipped { path: "new/a.rs".into(), reason: "moved".into() }]);
    }

    #[test]
    fn lock_files_and_deleted_files_are_taken_out_the_rest_kept() {
        let f = filter(DIFF);
        assert_eq!(f.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(), ["src/a.rs", "src/c.rs"]);
        let a: Vec<&str> = f.files[0].hunks[0].lines.iter().map(|l| l.text.as_str()).collect();
        assert_eq!(a, ["fn main() {", "    let x = 1;", "    let x = 2;", "}"]);
        assert_eq!(f.files[1].hunks[0].header, "@@ -1 +1 @@");
        assert_eq!(f.unread, ["'Cargo.lock': generated or a lock file", "'src/b.rs': deleted"]);
        assert_eq!(
            f.skipped,
            vec![
                Skipped { path: "Cargo.lock".into(), reason: "generated or a lock file".into() },
                Skipped { path: "src/b.rs".into(), reason: "deleted".into() }
            ]
        );
    }

    #[test]
    fn an_empty_diff_keeps_nothing() {
        let f = filter("");
        assert!(f.files.is_empty() && f.skipped.is_empty());
    }

    #[test]
    fn refuses_what_is_not_a_commit() {
        assert!(git_diff(Path::new("."), "HEAD~1", "abc").is_err());
    }
}
