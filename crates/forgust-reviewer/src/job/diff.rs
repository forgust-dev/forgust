//! The changes to review: `git diff` in the job's clone, with the files no
//! model should read taken out before pr-agent gets it.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, bail};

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
        .args(["diff", "--no-color", "--no-ext-diff", "-M", "--unified=3", "--src-prefix=a/", "--dst-prefix=b/"])
        .arg(format!("{base}..{head}"))
        .output()
        .context("running git")?;
    if !out.status.success() {
        bail!("git diff failed: {}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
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
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    if s.len() > max {
        let mut cut = max;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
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

/// The diff the model reads, and what was taken out of it.
#[derive(Debug, Default, PartialEq)]
pub struct Filtered {
    /// The kept files' sections of the diff, as git wrote them.
    pub diff: String,
    /// The kept files, by their new path.
    pub paths: Vec<String>,
    pub skipped: Vec<Skipped>,
}

/// Keep the files worth reviewing: not binary, deleted, generated, a lock
/// file, too long, or without a changed line.
pub fn filter(diff_text: &str) -> Filtered {
    let mut out = Filtered::default();
    for section in sections(diff_text) {
        let Some(f) = forgust_diff::parse_unified_diff(section, MAX_LINES_PER_FILE).into_iter().next() else {
            continue;
        };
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
            Some("no line changed")
        } else {
            None
        };
        match why {
            Some(reason) => out.skipped.push(Skipped { path, reason: reason.into() }),
            None => {
                out.diff.push_str(section);
                out.paths.push(path);
            }
        }
    }
    out
}

/// Each file's part of a `git diff`, from its `diff --git` line.
fn sections(diff_text: &str) -> impl Iterator<Item = &str> {
    let mut starts: Vec<usize> = Vec::new();
    let mut at = 0;
    for line in diff_text.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            starts.push(at);
        }
        at += line.len();
    }
    let ends: Vec<usize> = starts.iter().skip(1).copied().chain(std::iter::once(diff_text.len())).collect();
    starts.into_iter().zip(ends).map(move |(s, e)| &diff_text[s..e])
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
    fn lock_files_and_deleted_files_are_taken_out_the_rest_kept_as_written() {
        let f = filter(DIFF);
        assert_eq!(f.paths, vec!["src/a.rs", "src/c.rs"]);
        assert!(f.diff.starts_with("diff --git a/src/a.rs b/src/a.rs\n"), "{}", f.diff);
        assert!(f.diff.contains("+    let x = 2;\n }\ndiff --git a/src/c.rs b/src/c.rs\n"), "{}", f.diff);
        assert!(f.diff.ends_with("+fn c() -> u8 { 0 }\n"), "{}", f.diff);
        assert!(!f.diff.contains("Cargo.lock") && !f.diff.contains("src/b.rs"), "{}", f.diff);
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
        assert_eq!(filter(""), Filtered::default());
    }

    #[test]
    fn refuses_what_is_not_a_commit() {
        assert!(git_diff(Path::new("."), "HEAD~1", "abc").is_err());
    }
}
