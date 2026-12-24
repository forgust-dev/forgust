//! GitHub actions Forgust runs itself: `actions/checkout`, `actions/cache`
//! (and its `restore` and `save`), `actions/upload-artifact` and
//! `actions/download-artifact` become the runner's own checkout, cache and
//! artifact steps, whatever the instance's actions source. Each input is
//! either mapped, known to change nothing, or refused by name: none is
//! ignored silently.

use forgust_runner_protocol::job::{self as proto, StepKind, When};

use crate::error::{Error, Pos};
use crate::expr::{self, Expr, Part, Val};
use crate::model::{OnOutcome, StepSpec};
use crate::plan::Planner;
use crate::refs::ActionRef;

/// A GitHub action the runner does itself: its place in [`TABLE`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Shim {
    Checkout,
    /// Restore here, save when the job succeeded (GitHub's post step).
    Cache,
    CacheRestore,
    CacheSave,
    UploadArtifact,
    DownloadArtifact,
}

/// What the planner knows of a shim.
struct Def {
    shim: Shim,
    /// As [`crate::refs::SHIMS`] names it.
    name: &'static str,
    /// The inputs it maps.
    inputs: &'static [&'static str],
    /// The inputs that change nothing here.
    neutral: &'static [&'static str],
    /// The name its step gets in the log.
    title: &'static str,
}

/// Every shim, in the order of [`Shim`].
const TABLE: [Def; 6] = [
    Def {
        shim: Shim::Checkout,
        name: "actions/checkout",
        inputs: &["fetch-depth", "lfs", "submodules"],
        neutral: &["persist-credentials", "clean", "show-progress", "set-safe-directory"],
        title: "Checkout",
    },
    Def { shim: Shim::Cache, name: "actions/cache", inputs: &["key", "path", "restore-keys"], neutral: &[], title: "Restore cache" },
    Def {
        shim: Shim::CacheRestore,
        name: "actions/cache/restore",
        inputs: &["key", "path", "restore-keys"],
        neutral: &[],
        title: "Restore cache",
    },
    Def { shim: Shim::CacheSave, name: "actions/cache/save", inputs: &["key", "path"], neutral: &[], title: "Save cache" },
    Def {
        shim: Shim::UploadArtifact,
        name: "actions/upload-artifact",
        inputs: &["name", "path", "retention-days"],
        neutral: &["compression-level"],
        title: "Upload artifacts",
    },
    Def {
        shim: Shim::DownloadArtifact,
        name: "actions/download-artifact",
        inputs: &["name", "path"],
        neutral: &[],
        title: "Download artifacts",
    },
];

/// The shim a reference names: bare `actions/…@version` only.
pub(crate) fn find(a: &ActionRef) -> Option<Shim> {
    let name = a.shim()?;
    TABLE.iter().find(|d| d.name == name).map(|d| d.shim)
}

impl Shim {
    fn def(self) -> &'static Def {
        &TABLE[self as usize]
    }
}

/// What a job's shims add beyond their own steps, gathered while its steps
/// are planned.
#[derive(Debug, Default)]
pub(crate) struct JobShims {
    /// Caches saved when the job succeeded, after its steps.
    pub saves: Vec<proto::Step>,
    /// (step id, files) whose hash the server adds to the cache key.
    pub cache_files: Vec<(String, Vec<String>)>,
    pub uploads: Vec<Upload>,
    pub downloads: Vec<Download>,
}

/// `actions/upload-artifact`: its paths join the job's archive, uploaded
/// when the job ends.
#[derive(Debug)]
pub(crate) struct Upload {
    pub name: String,
    pub paths: proto::Paths,
    pub expire_in: Option<String>,
    pub when: OnOutcome,
    pub pos: Pos,
    pub path: String,
}

/// `actions/download-artifact`: a `DownloadArtifacts` step whose jobs are
/// known once the jobs it needs are planned.
#[derive(Debug)]
pub(crate) struct Download {
    pub step_id: String,
    /// None: every needed job's.
    pub name: Option<String>,
    pub pos: Pos,
    pub path: String,
}

/// What a shim step plans to.
pub(crate) enum Planned {
    /// A step at the shim's place.
    Step(StepKind, String),
    /// Nothing here (an upload, done when the job ends).
    Elsewhere,
}

/// What GitHub names its default artifact.
pub(crate) const DEFAULT_ARTIFACT: &str = "artifact";

impl Planner<'_> {
    /// Plan the shim step `s` (its id `id`, run `when`, under the runtime
    /// `if:` `condition`); `after`: one of the job's `after:` steps.
    #[expect(clippy::too_many_arguments)]
    pub(crate) fn shim(
        &mut self,
        shim: Shim,
        s: &StepSpec,
        with: &[(String, crate::model::Text)],
        combo: Option<&[(String, String)]>,
        id: &str,
        taken: &mut Vec<String>,
        when: When,
        condition: Option<&str>,
        out: &mut JobShims,
    ) -> Option<Planned> {
        let at = format!("{}.uses", s.path);
        let def = shim.def();
        let action = def.name;
        let mut fine = true;
        for (name, t) in with {
            if !def.inputs.contains(&name.as_str()) && !def.neutral.contains(&name.as_str()) {
                let msg = format!("input `{name}` of `{action}` isn't supported yet");
                self.errs.push(Error::unsupported(t.pos, &format!("{}.with.{name}", s.path), msg));
                fine = false;
            }
        }
        // it runs here as the runner's own step: these would change nothing
        if !s.env.is_empty() {
            self.errs.push(Error::invalid(s.pos, &format!("{}.env", s.path), format!("`env:` changes nothing for `{action}`")));
            fine = false;
        }
        if s.working_directory.is_some() {
            self.errs.push(Error::invalid(
                s.pos,
                &format!("{}.working-directory", s.path),
                format!("`working-directory:` changes nothing for `{action}`"),
            ));
            fine = false;
        }
        if !fine {
            return None;
        }
        let input = |name: &str| with.iter().find(|(n, _)| n == name).map(|(_, t)| t);
        let title = def.title.to_owned();
        match shim {
            Shim::Checkout => {
                let depth = match input("fetch-depth") {
                    None => Some(1),
                    Some(t) => {
                        let v = self.render(t, combo)?;
                        match v.trim().parse::<u32>() {
                            Ok(0) => None,
                            Ok(n) => Some(n),
                            Err(_) => {
                                self.errs.push(Error::invalid(
                                    t.pos,
                                    &t.path,
                                    format!("`fetch-depth: {v}`: a number, 0 for the whole history"),
                                ));
                                return None;
                            }
                        }
                    }
                };
                let lfs = match input("lfs") {
                    None => false,
                    Some(t) => self.render(t, combo)?.trim() == "true",
                };
                let submodules = match input("submodules") {
                    None => None,
                    Some(t) => match proto::Submodules::parse(&self.render(t, combo)?) {
                        Ok(s) => s,
                        Err(e) => {
                            self.errs.push(Error::invalid(t.pos, &t.path, e));
                            return None;
                        }
                    },
                };
                Some(Planned::Step(StepKind::Checkout(self.checkout(depth, lfs, submodules)), title))
            }
            Shim::Cache | Shim::CacheRestore | Shim::CacheSave => {
                let (Some(key), Some(paths)) = (input("key"), input("path")) else {
                    self.errs.push(Error::invalid(s.pos, &at, format!("`{action}` needs `key` and `path` in `with:`")));
                    return None;
                };
                let (prefix, files) = self.shim_cache_key(key, combo)?;
                let files_paths = self.shim_paths(paths, combo, action)?;
                let fallback_keys = match input("restore-keys") {
                    Some(t) => self.shim_fallback_keys(t, combo)?,
                    None => vec![],
                };
                let cache = proto::Cache { key: prefix, files: files_paths, fallback_keys };
                let key = if cache.key.is_empty() { "(from files)" } else { cache.key.as_str() };
                let label = format!("{title} {key}");
                let save_label = format!("{} {key}", Shim::CacheSave.def().title);
                if let Some(f) = &files {
                    out.cache_files.push((id.to_owned(), f.clone()));
                }
                match shim {
                    Shim::CacheSave => Some(Planned::Step(StepKind::SaveCache(cache), label)),
                    // saving takes no fallbacks
                    Shim::CacheRestore => Some(Planned::Step(StepKind::RestoreCache(cache), label)),
                    _ => {
                        let save_id = crate::plan::fresh_id(&format!("{id}-save"), taken);
                        if let Some(f) = files {
                            out.cache_files.push((save_id.clone(), f));
                        }
                        // GitHub's post step: when the job succeeded, if this step ran,
                        // and not after a hit on its own key (a fallback's doesn't count)
                        let save = StepKind::SaveCache(proto::Cache { fallback_keys: vec![], ..cache.clone() });
                        let missed = format!("steps.{id}.outputs.cache-hit != 'true'");
                        let condition = match condition.map(str::trim) {
                            Some(c) => {
                                let inner = c.strip_prefix("${{").and_then(|r| r.strip_suffix("}}")).map_or(c, str::trim);
                                format!("({inner}) && {missed}")
                            }
                            None => missed,
                        };
                        out.saves.push(proto::Step {
                            condition: Some(condition),
                            ..crate::plan::transfer_step(save_id, save_label, save, When::Success)
                        });
                        Some(Planned::Step(StepKind::RestoreCache(cache), label))
                    }
                }
            }
            Shim::UploadArtifact => {
                if condition.is_some() {
                    self.errs.push(Error::unsupported(
                        s.pos,
                        &format!("{}.if", s.path),
                        format!("`{action}` uploads when the job ends: its `if:` may be `success()`, `failure()` or `always()` only"),
                    ));
                    return None;
                }
                let Some(paths) = input("path") else {
                    self.errs.push(Error::invalid(s.pos, &at, format!("`{action}` needs `path` in `with:`")));
                    return None;
                };
                let name = match input("name") {
                    Some(t) => self.render(t, combo)?.trim().to_owned(),
                    None => DEFAULT_ARTIFACT.to_owned(),
                };
                let expire_in = match input("retention-days") {
                    None => None,
                    Some(t) => {
                        let v = self.render(t, combo)?;
                        match v.trim().parse::<u32>() {
                            Ok(n @ 1..=90) => Some(format!("{n} days")),
                            _ => {
                                self.errs.push(Error::invalid(t.pos, &t.path, format!("`retention-days: {v}`: from 1 to 90")));
                                return None;
                            }
                        }
                    }
                };
                let paths = self.shim_paths(paths, combo, action)?;
                let when = match when {
                    When::Success => OnOutcome::Success,
                    When::Failure => OnOutcome::Failure,
                    When::Always => OnOutcome::Always,
                };
                out.uploads.push(Upload { name, paths, expire_in, when, pos: s.pos, path: s.path.clone() });
                Some(Planned::Elsewhere)
            }
            Shim::DownloadArtifact => {
                if let Some(t) = input("path") {
                    let v = self.render(t, combo)?;
                    if !matches!(v.trim(), "." | "./" | "${{ github.workspace }}") {
                        self.errs.push(Error::unsupported(
                            t.pos,
                            &t.path,
                            format!("`path` of `{action}`: artifacts are unpacked where they were, in the workspace"),
                        ));
                        return None;
                    }
                }
                let name = match input("name") {
                    Some(t) => Some(self.render(t, combo)?.trim().to_owned()),
                    None => None,
                };
                out.downloads.push(Download { step_id: id.to_owned(), name, pos: s.pos, path: at });
                Some(Planned::Step(StepKind::DownloadArtifacts { from: vec![] }, title))
            }
        }
    }

    /// `path:` of a cache or an artifact: one path or glob a line, `!` to
    /// leave out; workspace-relative.
    fn shim_paths(&mut self, t: &crate::model::Text, combo: Option<&[(String, String)]>, action: &str) -> Option<proto::Paths> {
        let v = self.render(t, combo)?;
        let mut paths = proto::Paths::default();
        for line in v.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let (exclude, p) = match line.strip_prefix('!') {
                Some(p) => (true, p.trim()),
                None => (false, line),
            };
            let outside = p.starts_with('/') || p.starts_with('~') || p.starts_with('$') || p.split('/').any(|seg| seg == "..");
            if outside {
                self.errs.push(Error::unsupported(
                    t.pos,
                    &t.path,
                    format!("`{p}` in `path` of `{action}`: only files of the workspace are kept, by a relative path"),
                ));
                return None;
            }
            if exclude {
                paths.exclude.push(p.to_owned());
            } else {
                paths.paths.push(p.to_owned());
            }
        }
        if paths.paths.is_empty() {
            self.errs.push(Error::invalid(t.pos, &t.path, format!("`path` of `{action}` names no file")));
            return None;
        }
        Some(paths)
    }

    /// `restore-keys` of `actions/cache`: one prefix a line, each written as
    /// a key is but without `hashFiles`.
    fn shim_fallback_keys(&mut self, t: &crate::model::Text, combo: Option<&[(String, String)]>) -> Option<Vec<String>> {
        let mut out = Vec::new();
        for line in t.value.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let one = crate::model::Text { value: line.to_owned(), pos: t.pos, path: t.path.clone() };
            let (key, files) = self.shim_cache_key(&one, combo)?;
            if files.is_some() {
                self.errs.push(Error::unsupported(t.pos, &t.path, "`hashFiles` in `restore-keys`: they are the start of older keys"));
                return None;
            }
            if let Err(e) = crate::plan::check_fallback_key(&key) {
                self.errs.push(Error::invalid(t.pos, &t.path, e));
                return None;
            }
            out.push(key);
        }
        if out.len() > crate::plan::MAX_FALLBACK_KEYS {
            self.errs.push(Error::invalid(t.pos, &t.path, format!("at most {} restore keys", crate::plan::MAX_FALLBACK_KEYS)));
            return None;
        }
        Some(out)
    }

    /// `key` of `actions/cache`: text, values known now, `runner.os`, and at
    /// its end one `hashFiles(…)` of paths or patterns (`**/Cargo.lock`,
    /// `!` to leave some out), which the server hashes at the commit (the
    /// key's prefix, then `-`, then the hash).
    fn shim_cache_key(&mut self, t: &crate::model::Text, combo: Option<&[(String, String)]>) -> Option<(String, Option<Vec<String>>)> {
        let fail = |p: &mut Self, m: String| {
            p.errs.push(Error::unsupported(t.pos, &t.path, m));
        };
        let parts = match expr::template(&t.value) {
            Ok(p) => p,
            Err(e) => {
                self.errs.push(Error::invalid(t.pos, &t.path, e));
                return None;
            }
        };
        let last = parts.len().saturating_sub(1);
        let mut prefix = String::new();
        let mut files = None;
        for (i, part) in parts.into_iter().enumerate() {
            match part {
                Part::Text(s) => prefix.push_str(&s),
                Part::Expr { expr: Expr::Ctx(path), .. } if path == ["runner", "os"] => prefix.push_str("Linux"),
                Part::Expr { expr: Expr::Call(f, args), src } if f == "hashFiles" => {
                    let named: Option<Vec<String>> = args
                        .iter()
                        .map(|a| match a {
                            Expr::Lit(Val::Str(s)) if crate::plan::check_hash_pattern(s).is_ok() => Some(s.clone()),
                            _ => None,
                        })
                        .collect();
                    match named {
                        Some(n) if i == last && !n.is_empty() && n.len() <= crate::plan::MAX_HASH_PATTERNS => files = Some(n),
                        _ => {
                            fail(
                                self,
                                format!(
                                    "`{src}` in a cache key: one `hashFiles` at the end, of at most {} workspace paths or \
                                     patterns written out, e.g. `hashFiles('**/Cargo.lock')`",
                                    crate::plan::MAX_HASH_PATTERNS
                                ),
                            );
                            return None;
                        }
                    }
                }
                Part::Expr { src, .. } => {
                    let text = crate::model::Text { value: format!("${{{{ {src} }}}}"), pos: t.pos, path: t.path.clone() };
                    prefix.push_str(&self.render(&text, combo)?);
                }
            }
        }
        let mut key = prefix.trim().to_owned();
        if files.is_some() {
            // GitHub's keys end with `-` before the hash; ours adds one
            while key.ends_with('-') {
                key.pop();
            }
        }
        if let Err(e) = crate::plan::check_cache_key(&key, files.is_some()) {
            self.errs.push(Error::invalid(t.pos, &t.path, e));
            return None;
        }
        Some((key, files))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_table_follows_the_enum_and_names_every_shim() {
        for (i, d) in TABLE.iter().enumerate() {
            assert_eq!(d.shim as usize, i, "{}", d.name);
        }
        let names: Vec<&str> = TABLE.iter().map(|d| d.name).collect();
        assert_eq!(names, crate::refs::SHIMS);
    }
}
