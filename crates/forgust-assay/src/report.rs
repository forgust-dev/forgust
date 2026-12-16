//! What a forge keeps of a commit for its Smart View: the map of the commit, and what the forge
//! needs beside it to show it (which of its paths are files, who opted out), with what it asked
//! besides ([`Asked`]). Forgust's server makes it ([`report_asked`]) in a process of its own.

use std::collections::HashSet;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{CONFIG_FILE, Config, ContractChange, Options, RepoMap};

pub const VERSION: u32 = 1;
/// Largest report the forge reads.
pub const MAX_BYTES: usize = 16 << 20;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Report {
    pub version: u32,
    /// The commit mapped: the clone's HEAD.
    pub commit: String,
    /// How many days of history told who knows each block.
    pub days: u32,
    /// Whether the repository has an assay.toml.
    pub config_file: bool,
    /// The map; none when assay.toml could not be read (`error` says why).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<RepoMap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// The blocks' roots and manifests that are files: the others are folders.
    #[serde(default)]
    pub files: Vec<String>,
    /// The addresses (lowercased) of who opted out (assay.toml's `[people] exclude`): those
    /// named, and every other address of the same people in the history read.
    #[serde(default)]
    pub excluded: Vec<String>,
    /// The patterns of the files left out of every block (the defaults, then assay.toml's
    /// `exclude`), for [`crate::Patterns`]: a path they match is in no block, whatever root
    /// holds it.
    #[serde(default)]
    pub exclude: Vec<String>,
    /// What the branch's commits changed to the map, when asked (`--history`): the forge keeps it
    /// apart from the map.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history: Option<crate::History>,
    /// What the commit changes to the contracts and the databases since a merge request's base,
    /// when asked (`--base`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<BaseChanges>,
}

/// What a commit changes to the contracts and the databases since an earlier one: a merge
/// request's head since its base, where its branch left its target. Only what it changes counts: the target's own
/// changes since are not its.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BaseChanges {
    /// The base, in full.
    pub commit: String,
    pub contracts: Vec<ContractChange>,
    /// What it does to the databases, by their migrations.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub migrations: Vec<crate::MigrationsChange>,
}

impl Report {
    /// Adds what the commit changes to the contracts since `base`, a commit of the clone at
    /// `root`; nothing without a map.
    pub fn compare_with(&mut self, root: &Path, opts: &Options, base: &str) -> anyhow::Result<()> {
        let Some(map) = &self.map else { return Ok(()) };
        self.base = Some(crate::changes_since(root, opts, base, map)?);
        Ok(())
    }
}

/// What a forge asks of a commit besides its map: what its branch's commits changed to it (the
/// default branch's, after the last one it read), or what it changes since a merge request's base.
#[derive(Debug, Clone, Default)]
pub struct Asked {
    pub history: Option<crate::HistoryOptions>,
    pub base: Option<String>,
}

/// [`report`], with what `asked` adds to it. A history that cannot be read, or contracts that
/// cannot be compared, leave the map as it is: what went wrong is in the warnings returned.
pub fn report_asked(root: &Path, opts: &Options, asked: &Asked) -> anyhow::Result<(Report, Vec<String>)> {
    let mut out = report(root, opts)?;
    let mut warnings = Vec::new();
    if let Some(h) = &asked.history {
        match crate::history(root, opts, h) {
            Ok(h) => out.history = Some(h),
            Err(e) => warnings.push(format!("the history could not be read: {e:#}")),
        }
    }
    if let Some(base) = asked.base.as_deref().map(str::trim).filter(|b| !b.is_empty())
        && let Err(e) = out.compare_with(root, opts, base)
    {
        warnings.push(format!("the contracts could not be compared with {base}: {e:#}"));
    }
    Ok((out, warnings))
}

/// The report of the repository at `root`, a git clone. Fails only when the folder cannot be
/// read or is at no commit: an assay.toml that does not parse is the report's `error`.
pub fn report(root: &Path, opts: &Options) -> anyhow::Result<Report> {
    let (snapshot, days) = crate::snapshot(root, opts)?;
    let commit = snapshot.commit.clone().ok_or_else(|| anyhow::anyhow!("{}: not at a commit of a git repository", root.display()))?;
    let mut out =
        Report { version: VERSION, commit, days, config_file: snapshot.files.iter().any(|f| f == CONFIG_FILE), ..Default::default() };
    match crate::map_snapshot(&snapshot) {
        Ok(map) => {
            let listed: HashSet<&str> = snapshot.files.iter().map(String::as_str).collect();
            let mut files: Vec<String> = map
                .blocks
                .iter()
                .flat_map(|b| b.roots.iter().chain(&b.manifests))
                .filter(|p| listed.contains(p.as_str()))
                .cloned()
                .collect();
            files.sort();
            files.dedup();
            out.files = files;
            // it parsed: the map was made with it
            let config = snapshot.texts.get(CONFIG_FILE).and_then(|t| Config::parse(t).ok()).unwrap_or_default();
            out.excluded = crate::people::excluded_emails(snapshot.history.as_deref().unwrap_or_default(), &config.people.exclude);
            out.exclude = crate::files::DEFAULT_EXCLUDES.iter().map(|p| p.to_string()).chain(config.exclude).collect();
            out.map = Some(map);
        }
        Err(e) => out.error = Some(e.to_string()),
    }
    Ok(out)
}
