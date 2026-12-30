//! `.forgust/workflows`, Forgust's own CI format, for Forgust
//! runners. Read a file with [`parse`], ask [`Workflow::triggered_by`]
//! whether an event starts it, then [`plan`] the pipeline's jobs.

#![forbid(unsafe_code)]

pub mod error;
pub use forgust_expr as expr;
pub mod hash_files;
pub mod model;
mod parse;
pub mod plan;
pub mod refs;
mod shims;
pub mod trigger;
mod yaml;

pub use error::{Error, ErrorKind, Errors, Pos};
pub use model::Workflow;
pub use plan::{Context, GitHub, PlannedJob, plan};
pub use trigger::{Event, GitRef};

/// Where workflows live in a repository.
pub const DIR: &str = ".forgust/workflows";

/// The format as a JSON schema (draft 7), for editors: what [`parse`] takes
/// but for what no schema says, such as the jobs `needs:` names. A key or a
/// value the parser learns goes there too: tests compare the two.
pub const SCHEMA: &str = include_str!("../workflow.schema.json");

/// Whether `path` (from the repository's root) is a workflow file: directly
/// in [`DIR`], ending in `.yml` or `.yaml`. Anything else there is ignored.
pub fn is_workflow_path(path: &str) -> bool {
    path.strip_prefix(DIR)
        .and_then(|r| r.strip_prefix('/'))
        .is_some_and(|name| !name.contains('/') && !name.starts_with('.') && (name.ends_with(".yml") || name.ends_with(".yaml")))
}

/// Read one workflow file; `file` is its path, for messages.
pub fn parse(source: &str, file: &str) -> Result<Workflow, Errors> {
    parse::workflow(source, file, false)
}

/// The name of a workflow, even of one [`parse`] refuses: its `name:` when the
/// file is YAML, else the file's without its extension.
pub fn name_of(source: &str, file: &str) -> String {
    parse::name_of(source, file)
}

/// Read a workflow Forgust writes itself (built-in Renovate, scanners, AI
/// review, SBOMs): it has no `on:`, since the server starts it, and
/// may upload the reports of [`forgust_runner_protocol::job::BUILTIN_REPORTS`],
/// which a repository's workflow can't.
pub fn parse_builtin(source: &str, name: &str) -> Result<Workflow, Errors> {
    parse::workflow(source, name, true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn workflow_paths() {
        assert!(is_workflow_path(".forgust/workflows/ci.yml"));
        assert!(is_workflow_path(".forgust/workflows/release.yaml"));
        assert!(!is_workflow_path(".forgust/workflows/README.md"));
        assert!(!is_workflow_path(".forgust/workflows/old/ci.yml"));
        assert!(!is_workflow_path(".forgust/workflows/.yml"));
        assert!(!is_workflow_path(".forgust/workflowsx/ci.yml"));
    }

    /// The README's example reads and plans as it says.
    #[test]
    fn the_readme_example_plans() {
        let readme = include_str!("../README.md");
        let yaml = readme.split("```yaml\n").find(|r| r.starts_with("name: ci\n")).and_then(|r| r.split("```").next()).unwrap();
        let wf = parse(yaml, ".forgust/workflows/ci.yml").unwrap_or_else(|e| panic!("{e}"));
        let main = GitRef::Branch("main".into());
        assert!(wf.triggered_by(&Event::Push { git_ref: main.clone(), changed: None }));
        let ctx = Context {
            event: Event::Push { git_ref: main.clone(), changed: None },
            git_ref: main,
            sha: "abc".into(),
            repository: "o/r".into(),
            server_url: "https://f.example".into(),
            clone_url: "https://f.example/o/r.git".into(),
            actor: "a".into(),
            vars: Default::default(),
            unread_vars: Default::default(),
            inputs: Default::default(),
            base_ref: None,
            head_ref: None,
            runs_on_images: Default::default(),
            files: Err("not listed".into()),
        };
        let jobs = plan(&wf, &ctx).unwrap_or_else(|e| panic!("{e}"));
        let mut names: Vec<&str> = jobs.iter().map(|j| j.name.as_str()).collect();
        names.sort();
        assert_eq!(names.len(), 4, "{names:?}");
        assert!(jobs.iter().any(|j| j.image.as_ref().is_some_and(|i| i.name == "rust:beta")), "{jobs:?}");
    }
}
