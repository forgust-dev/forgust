//! Why a pending job waits, for its page: no runner in its scope has its
//! tags, none of those runs its kind of job (with an image, or without one
//! on a host's shell), or those that do are offline or paused. Nothing to
//! say when one could take it: it waits for a free slot.

use forgust_db::ci::ScopedRunner;
use serde::Serialize;
use utoipa::ToSchema;

use crate::state::AppState;

/// Why no runner takes a pending job now; the job's tags say which.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PendingReason {
    /// No runner in its scope has all its tags.
    NoTags,
    /// It has no tags, and no runner in its scope takes untagged jobs.
    UntaggedNotTaken,
    /// It has no image, and no runner with its tags has a host's (shell) executor.
    NoHostExecutor,
    /// It has an image, and its runners with its tags only run jobs without one.
    NoImageExecutor,
    /// The runners that can take it are offline or paused.
    Offline,
}

/// Why a job with `tags` (`host`: without an image) waits, among
/// `runners` (each with whether it's connected and not paused); None when
/// one of them could take it now. One that never connected may well.
pub fn why(runners: &[(ScopedRunner, bool)], tags: &[String], host: bool) -> Option<PendingReason> {
    let tagged: Vec<&(ScopedRunner, bool)> = runners.iter().filter(|(r, _)| r.has_tags(tags)).collect();
    if tagged.is_empty() {
        return Some(if tags.is_empty() { PendingReason::UntaggedNotTaken } else { PendingReason::NoTags });
    }
    let fit: Vec<&&(ScopedRunner, bool)> = tagged.iter().filter(|(r, _)| r.runs(host).unwrap_or(true)).collect();
    if fit.is_empty() {
        return Some(if host { PendingReason::NoHostExecutor } else { PendingReason::NoImageExecutor });
    }
    if !fit.iter().any(|(_, available)| *available) {
        return Some(PendingReason::Offline);
    }
    None
}

/// [`why`] for `build` (`host`: it has no image), from the runners in its scope.
pub async fn reason(state: &AppState, build: &forgust_db::ci::Build, host: bool) -> anyhow::Result<Option<PendingReason>> {
    let (_, runners) = forgust_db::ci::runners_in_scope(&state.db, build.id).await?;
    let runners: Vec<(ScopedRunner, bool)> = runners
        .into_iter()
        .map(|r| {
            let available = !r.paused && state.forgust_runners.is_connected(r.id);
            (r, available)
        })
        .collect();
    Ok(why(&runners, &build.tags, host))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(tags: &[&str], images: Option<bool>, host: Option<bool>, available: bool) -> (ScopedRunner, bool) {
        let r = ScopedRunner {
            id: 1,
            paused: false,
            tags: tags.iter().map(|t| t.to_string()).collect(),
            run_untagged: true,
            runs_images: images,
            runs_host: host,
        };
        (r, available)
    }

    #[test]
    fn a_pending_job_says_what_it_lacks() {
        let bench = vec!["bench".to_string()];
        let docker = runner(&["docker"], Some(true), Some(false), true);
        assert_eq!(why(std::slice::from_ref(&docker), &bench, true), Some(PendingReason::NoTags));
        // the tags, but not the executor: each kind its own reason
        let docker_bench = runner(&["bench"], Some(true), Some(false), true);
        assert_eq!(why(std::slice::from_ref(&docker_bench), &bench, true), Some(PendingReason::NoHostExecutor));
        let shell_bench = runner(&["bench"], Some(false), Some(true), true);
        assert_eq!(why(std::slice::from_ref(&shell_bench), &bench, false), Some(PendingReason::NoImageExecutor));
        // the right one, offline
        assert_eq!(why(&[runner(&["bench"], Some(false), Some(true), false)], &bench, true), Some(PendingReason::Offline));
        // one could take it: it waits for a free slot, nothing to say
        assert_eq!(why(&[docker_bench, shell_bench], &bench, true), None);
        // never connected: its executors are unknown, so it may well
        assert_eq!(why(&[runner(&["bench"], None, None, true)], &bench, true), None);
        // untagged jobs need a runner that takes them
        let (mut strict, up) = docker;
        strict.run_untagged = false;
        assert_eq!(why(&[(strict, up)], &[], false), Some(PendingReason::UntaggedNotTaken));
    }
}
