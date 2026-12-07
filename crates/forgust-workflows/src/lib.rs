//! `.forgust/workflows`, Forgust's own CI format (ADR-0029), for Forgust
//! runners. Read a file with [`parse`], ask [`Workflow::triggered_by`]
//! whether an event starts it, then [`plan`] the pipeline's jobs.
//!
//! `.gitlab-ci.yml` is a different format with its own reader
//! (`forgust-ci-config`) and its own runners (gitlab-runner).

pub mod error;
pub mod expr;
pub mod model;
mod parse;
pub mod plan;
pub mod refs;
pub mod trigger;
mod yaml;

pub use error::{Error, ErrorKind, Errors, Pos};
pub use model::Workflow;
pub use plan::{Context, PlannedJob, plan};
pub use trigger::{Event, GitRef};

/// Where workflows live in a repository.
pub const DIR: &str = ".forgust/workflows";

/// Whether `path` (from the repository's root) is a workflow file: directly
/// in [`DIR`], ending in `.yml` or `.yaml`. Anything else there is ignored.
pub fn is_workflow_path(path: &str) -> bool {
    path.strip_prefix(DIR)
        .and_then(|r| r.strip_prefix('/'))
        .is_some_and(|name| !name.contains('/') && !name.starts_with('.') && (name.ends_with(".yml") || name.ends_with(".yaml")))
}

/// Read one workflow file; `file` is its path, for messages.
pub fn parse(source: &str, file: &str) -> Result<Workflow, Errors> {
    parse::workflow(source, file)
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
}
