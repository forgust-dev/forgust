//! What the executors that run Docker actions share: which image an action's
//! container is of, what the runner says in its step, how it is stopped.

use std::path::PathBuf;

use forgust_runner_protocol::agent::{self, ContainerImage, ContainerRun, ToAgent};
use forgust_runner_protocol::job::{Image, Job};

use crate::agent_session::{SharedActions, ToStdin, lock, refused};
use crate::executor::Log;
use crate::functions::{Functions, JobPulls};

/// A job's Docker actions: the container being run, and how many ran.
#[derive(Default)]
pub(crate) struct Containers {
    running: Option<Running>,
    count: usize,
}

/// The Docker action's container being run: the agent's id for it, its
/// task (aborted with the job, however that ends), and what stops it.
struct Running {
    id: u32,
    task: AbortOnDrop,
    stop: tokio::sync::watch::Sender<bool>,
}

impl Containers {
    /// The number in the job of the container `say` is for. None: refused,
    /// another still runs.
    pub(crate) async fn next(&mut self, say: &Say, log: &Log) -> Option<usize> {
        if self.running.as_ref().is_some_and(|r| !r.task.0.is_finished()) {
            log.line("\x1b[31;1mA container still runs: a job runs one at a time\x1b[0m");
            say.ended(Ok(None)).await;
            return None;
        }
        self.count += 1;
        Some(self.count)
    }

    /// The container `id` is run by `task`, which stops it when told to.
    pub(crate) fn started(&mut self, id: u32, task: impl FnOnce(tokio::sync::watch::Receiver<bool>) -> tokio::task::JoinHandle<()>) {
        let (stop, stopped) = tokio::sync::watch::channel(false);
        self.running = Some(Running { id, task: AbortOnDrop(task(stopped)), stop });
    }

    /// Its task stops it, or doesn't start it.
    pub(crate) fn stop(&self, id: u32) {
        if let Some(r) = self.running.as_ref().filter(|r| r.id == id) {
            let _ = r.stop.send(true);
        }
    }
}

/// A task aborted when dropped: it never outlives what started it.
pub(crate) struct AbortOnDrop(pub(crate) tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// A Docker action's image, as decided before its container's task starts.
pub(crate) enum Want {
    /// Pulled (unless the pull policy says it's there): `report`, the
    /// reference whose digest the server hears of, the first time in the job.
    Pull { image: Image, report: Option<String> },
    /// `dockerfile` in `context` (the runner's copy of a repository's
    /// action) built as `tag`, kept for the runner's later jobs.
    Build { commit: String, context: PathBuf, dockerfile: String, tag: String },
    /// `dockerfile` in `folder` of the job's container (in the workspace)
    /// built as `tag`, for the job; `key`, its path there.
    BuildLocal { key: String, folder: String, dockerfile: String, tag: String },
    /// An image built earlier in the job.
    Built(String),
}

/// What a Docker action's container is made of, as the agent asked: a
/// `uses: docker://` image (at the digest the pipeline pinned, or as
/// written and then pinned for the job), counted and from an allowed
/// source; an action's own `docker://` image; or the Dockerfile of an
/// action the job fetched, or of the workspace. Err: why not.
pub(crate) fn want(
    functions: &Functions,
    (runner_id, git_image): (i64, Option<&str>),
    job: &Job,
    image: &ContainerImage,
    pulls: &mut JobPulls,
    state: &SharedActions,
    n: usize,
) -> Result<Want, String> {
    let pull = |image: &str, digest: Option<&str>, reference: String| {
        let at = match digest {
            Some(d) => Some(pinned(image, d)),
            None => lock(state).pins.get(&reference).cloned(),
        };
        let credentials = crate::functions::credentials_for(&job.registry_credentials, image);
        let report = at.is_none().then_some(reference);
        Want::Pull { image: Image { credentials, ..Image::new(at.unwrap_or_else(|| image.to_owned())) }, report }
    };
    match image {
        ContainerImage::Pull { image, digest } => {
            let reference = format!("docker://{image}");
            let source = forgust_oci::ImageRef::parse(image).map_err(|e| format!("{reference}: {e}"))?.canonical();
            if let Some(why) = refused(job, pulls, &reference, Some(&source), "image") {
                return Err(why);
            }
            Ok(pull(image, digest.as_deref(), reference))
        }
        // the action's choice, as its Dockerfile's `FROM` would be
        ContainerImage::Image { image } => {
            let reference = format!("docker://{image}");
            forgust_oci::ImageRef::parse(image).map_err(|e| format!("{reference}: {e}"))?;
            Ok(pull(image, None, reference))
        }
        ContainerImage::Build { commit, dockerfile } => {
            if !lock(state).commits.contains(commit) {
                return Err(format!("the job fetched no action at {commit}"));
            }
            let repo = functions.action_dir(commit).ok_or_else(|| format!("the action at {commit} is no longer on this runner"))?;
            // no link on the way: one of a repository's could lead out of
            // it, and send the runner host's files as the build's context
            let path = std::path::Path::new(dockerfile);
            if !crate::functions::inside(&repo, path) || !repo.join(path).is_file() {
                return Err(format!("`{dockerfile}` isn't a file of the action"));
            }
            let (folder, file) = in_folder(dockerfile)?;
            use sha2::Digest as _;
            let hash = hex::encode(&sha2::Sha256::digest(dockerfile.as_bytes())[..8]);
            let tag = format!("forgust-action-{}:{commit}-{hash}", runner_id);
            Ok(Want::Build { commit: commit.clone(), context: repo.join(folder), dockerfile: file, tag })
        }
        // the runner's choice, not the job's: not counted against its allowed sources
        ContainerImage::Git => {
            let own = || format!("ghcr.io/forgust-dev/forgust-runner:{}", crate::VERSION);
            Ok(Want::Pull { image: Image::new(git_image.map_or_else(own, ToOwned::to_owned)), report: None })
        }
        ContainerImage::BuildLocal { dockerfile } => {
            if let Some(tag) = lock(state).local.get(dockerfile) {
                return Ok(Want::Built(tag.clone()));
            }
            let (folder, file) = in_folder(dockerfile)?;
            let folder = if folder.is_empty() { agent::WORKSPACE.to_owned() } else { format!("{}/{folder}", agent::WORKSPACE) };
            let tag = format!("forgust-action-{}:job-{}-{n}", runner_id, job.id);
            Ok(Want::BuildLocal { key: dockerfile.clone(), folder, dockerfile: file, tag })
        }
    }
}

/// What the runner says in a Docker action's step: through the agent, which
/// masks it, as that container's output.
#[derive(Clone)]
pub(crate) struct Say {
    pub(crate) to_agent: tokio::sync::mpsc::Sender<ToStdin>,
    pub(crate) id: u32,
    /// It is a checkout, in the runner's git image, not an action.
    pub(crate) checkout: bool,
}

impl Say {
    pub(crate) fn of(run: &ContainerRun, to_agent: &tokio::sync::mpsc::Sender<ToStdin>) -> Self {
        Self { to_agent: to_agent.clone(), id: run.id, checkout: run.image == ContainerImage::Git }
    }

    /// Why its image couldn't be pulled, and what to do about the runner's own.
    pub(crate) fn not_pulled(&self, why: String) -> String {
        if self.checkout { format!("set `git_image` to one the runner can pull: {why}") } else { why }
    }

    pub(crate) async fn text(&self, text: String) {
        let _ = self.to_agent.send(ToStdin::Output(self.id, text.into())).await;
    }

    pub(crate) async fn line(&self, line: &str) {
        self.text(format!("{line}\n")).await;
    }

    /// The container ended, with its exit code if it has one, or why it
    /// didn't run (None: it was stopped before).
    pub(crate) async fn ended(&self, ran: Result<Option<i32>, Option<String>>) {
        if let Err(Some(why)) = &ran {
            let what = if self.checkout { "The checkout can't run in the runner's git image" } else { "The Docker action can't run" };
            self.line(&format!("\x1b[31;1m{what}: {why}\x1b[0m")).await;
        }
        let exit_code = ran.unwrap_or(None);
        let _ = self.to_agent.send(ToStdin::Line(ToAgent::ContainerEnded { id: self.id, exit_code })).await;
    }
}

/// A Dockerfile's path in its folder: (the folder, the file's name), or why
/// it isn't one.
fn in_folder(dockerfile: &str) -> Result<(String, String), String> {
    let p = std::path::Path::new(dockerfile);
    let normal = p.components().all(|c| matches!(c, std::path::Component::Normal(_) | std::path::Component::CurDir));
    let file = p.file_name().map(|f| f.to_string_lossy().into_owned());
    match (normal, file) {
        (true, Some(file)) => Ok((p.parent().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default(), file)),
        _ => Err(format!("`{dockerfile}` isn't a path in the action's folder")),
    }
}

/// `work`, unless the container is stopped first: None then.
pub(crate) async fn unless_stopped<T>(stopped: &mut tokio::sync::watch::Receiver<bool>, work: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        done = work => Some(done),
        () = stop_asked(stopped) => None,
    }
}

/// Once the container is to stop (or its job is gone).
pub(crate) async fn stop_asked(stopped: &mut tokio::sync::watch::Receiver<bool>) {
    let _ = stopped.wait_for(|s| *s).await;
}

/// `image` at `digest`, as the engine pulls it.
pub(crate) fn pinned(image: &str, digest: &str) -> String {
    match forgust_oci::ImageRef::parse(image) {
        Ok(i) => format!("{}@{digest}", i.name()),
        Err(_) => format!("{image}@{digest}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dockerfile_is_in_its_actions_folder() {
        assert!(in_folder("../Dockerfile").is_err() && in_folder("/Dockerfile").is_err());
        assert_eq!(in_folder("docker/Dockerfile").unwrap(), ("docker".into(), "Dockerfile".into()));
    }
}
