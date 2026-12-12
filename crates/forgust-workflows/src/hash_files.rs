//! `hashFiles(…)` patterns of a cache key, as GitHub reads them: `*`, `?`,
//! `[…]` and `**`; `!` leaves out what earlier ones took. The planner
//! compiles them to refuse a wrong one; the server, to match the commit's
//! files.

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};

/// Whether a file to hash is a pattern rather than a path.
pub fn is_pattern(p: &str) -> bool {
    p.starts_with('!') || p.contains(['*', '?', '['])
}

/// Patterns compiled together.
pub struct HashFiles {
    /// Two globs per pattern, in order: the pattern, and what's under it
    /// when it names a folder.
    set: GlobSet,
    /// Per pattern: whether it takes (or, with `!`, leaves out) what it matches.
    keep: Vec<bool>,
}

impl HashFiles {
    pub fn new<S: AsRef<str>>(patterns: &[S]) -> Result<Self, String> {
        let mut set = GlobSetBuilder::new();
        let mut keep = Vec::with_capacity(patterns.len());
        for p in patterns {
            let p = p.as_ref();
            let (k, pat) = match p.strip_prefix('!') {
                Some(rest) => (false, rest),
                None => (true, p),
            };
            let pat = pat.trim_start_matches("./").trim_end_matches('/');
            for g in [pat.to_owned(), format!("{pat}/**")] {
                let glob = GlobBuilder::new(&g).literal_separator(true).build().map_err(|e| format!("`{p}`: {}", e.kind()))?;
                set.add(glob);
            }
            keep.push(k);
        }
        Ok(Self { set: set.build().map_err(|e| e.to_string())?, keep })
    }

    /// Whether `path` is hashed: the last pattern that matches it decides.
    pub fn is_match(&self, path: &str) -> bool {
        self.set.matches(path).into_iter().max().is_some_and(|i| self.keep[i / 2])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_last_pattern_that_matches_decides() {
        let h = HashFiles::new(&["**/Cargo.lock", "!vendor", "vendor/keep/Cargo.lock"]).unwrap();
        assert!(h.is_match("Cargo.lock"));
        assert!(h.is_match("crates/a/Cargo.lock"));
        assert!(!h.is_match("vendor/x/Cargo.lock"));
        assert!(h.is_match("vendor/keep/Cargo.lock"));
        assert!(!h.is_match("Cargo.toml"));
        assert!(HashFiles::new(&["src"]).unwrap().is_match("src/main.rs"));
        assert!(HashFiles::new(&["a[b"]).is_err());
        assert!(is_pattern("!x") && is_pattern("*.lock") && !is_pattern("Cargo.lock"));
    }
}
