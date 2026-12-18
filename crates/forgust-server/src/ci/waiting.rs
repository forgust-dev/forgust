//! Why a pending job waits, for its page: no runner in its scope has its
//! tags, none of those runs its kind of job (with an image, or without one
//! on a host's shell), or those that do are offline or paused. Nothing to
//! say when one could take it: it waits for a free slot.

use forgust_db::ci::ScopedRunner;

use crate::state::AppState;

/// A runner as [`why`] weighs it.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub tags: Vec<String>,
    pub run_untagged: bool,
    /// Whether it runs jobs with an image, and jobs without one; None for
    /// each until it connected once (it may well).
    pub runs_images: Option<bool>,
    pub runs_host: Option<bool>,
    /// Connected, and not paused.
    pub available: bool,
}

/// Why a job with `tags` (`host`: without an image) waits, among
/// `runners`; None when one of them could take it now.
pub fn why(runners: &[Candidate], tags: &[String], host: bool) -> Option<String> {
    let tagged: Vec<&Candidate> =
        runners.iter().filter(|r| tags.iter().all(|t| r.tags.contains(t)) && (r.run_untagged || !tags.is_empty())).collect();
    if tagged.is_empty() {
        return Some(match tags.is_empty() {
            true => "No runner of this project takes jobs without tags.".to_owned(),
            false => format!("No runner of this project has the tags {}.", quoted(tags)),
        });
    }
    let kind = |r: &&Candidate| if host { r.runs_host } else { r.runs_images }.unwrap_or(true);
    let fit: Vec<&Candidate> = tagged.into_iter().filter(kind).collect();
    if fit.is_empty() {
        return Some(match host {
            true => {
                "It has no image: it runs on a host runner's shell, and no runner with its tags has one (`[shell]` in a runner's config)."
                    .to_owned()
            }
            false => "Its runners with these tags only run jobs without an image (on their host's shell): one needs Docker for its image."
                .to_owned(),
        });
    }
    if !fit.iter().any(|r| r.available) {
        return Some("The runners that can take it are offline or paused.".to_owned());
    }
    None
}

fn quoted(tags: &[String]) -> String {
    tags.iter().map(|t| format!("`{t}`")).collect::<Vec<_>>().join(", ")
}

/// [`why`] for `build` (`host`: it has no image), from the runners in its scope.
pub async fn reason(state: &AppState, build: &forgust_db::ci::Build, host: bool) -> anyhow::Result<Option<String>> {
    let runners = forgust_db::ci::runners_in_scope(&state.db, build.id).await?;
    let candidates: Vec<Candidate> = runners.iter().map(|r| candidate(state, r)).collect();
    Ok(why(&candidates, &build.tags, host))
}

fn candidate(state: &AppState, r: &ScopedRunner) -> Candidate {
    use forgust_runner_protocol::message::ExecutorKind;
    let kinds: Vec<ExecutorKind> = r.executors.iter().filter_map(|e| serde_json::from_value(e.get("kind")?.clone()).ok()).collect();
    let known = !r.executors.is_empty();
    Candidate {
        tags: r.tags.clone(),
        run_untagged: r.run_untagged,
        runs_images: known.then(|| kinds.iter().any(|k| k.runs_images())),
        runs_host: known.then(|| kinds.iter().any(|k| !k.runs_images())),
        available: !r.paused && state.forgust_runners.is_connected(r.id),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runner(tags: &[&str], images: bool, host: bool, available: bool) -> Candidate {
        Candidate {
            tags: tags.iter().map(|t| t.to_string()).collect(),
            run_untagged: true,
            runs_images: Some(images),
            runs_host: Some(host),
            available,
        }
    }

    #[test]
    fn a_pending_job_says_what_it_lacks() {
        let bench = vec!["bench".to_string()];
        let docker = runner(&["docker"], true, false, true);
        assert_eq!(why(std::slice::from_ref(&docker), &bench, true).unwrap(), "No runner of this project has the tags `bench`.");
        // the tags, but not the executor: each kind its own words
        let docker_bench = runner(&["bench"], true, false, true);
        assert!(why(std::slice::from_ref(&docker_bench), &bench, true).unwrap().contains("no runner with its tags has one (`[shell]`"));
        let shell_bench = runner(&["bench"], false, true, true);
        assert!(why(std::slice::from_ref(&shell_bench), &bench, false).unwrap().contains("one needs Docker for its image"));
        // the right one, offline
        assert_eq!(
            why(&[runner(&["bench"], false, true, false)], &bench, true).unwrap(),
            "The runners that can take it are offline or paused."
        );
        // one could take it: it waits for a free slot, nothing to say
        assert_eq!(why(&[docker_bench, shell_bench], &bench, true), None);
        // never connected: its executors are unknown, so it may well
        let unknown = Candidate { runs_images: None, runs_host: None, ..runner(&["bench"], false, false, true) };
        assert_eq!(why(&[unknown], &bench, true), None);
        // untagged jobs need a runner that takes them
        let strict = Candidate { run_untagged: false, ..docker };
        assert_eq!(why(&[strict], &[], false).unwrap(), "No runner of this project takes jobs without tags.");
    }
}
