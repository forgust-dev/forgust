//! Running one-shot git commands against a bare repo.

use std::path::Path;
use std::process::Stdio;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use crate::StorageError;

pub fn base(git: &Path, repo: &Path) -> Command {
    let mut cmd = outside(git);
    cmd.arg("--git-dir").arg(repo);
    cmd
}

/// git with no repository: the same isolated environment as `base`.
pub fn outside(git: &Path) -> Command {
    let mut cmd = Command::new(git);
    cmd.args(["-c", "core.quotePath=false", "-c", "color.ui=false"])
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .env_remove("GIT_QUARANTINE_PATH")
        .env("GIT_TERMINAL_PROMPT", "0")
        // refs/replace/* must not change what Forgust reads (a pushed one could swap the CI config of a protected branch)
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", "/nonexistent")
        // git's messages in English whatever the server's language: Forgust
        // reads some of them (refused credentials, another object format)
        .env("LC_ALL", "C.UTF-8")
        .kill_on_drop(true);
    cmd
}

static LIMIT: OnceLock<Arc<Semaphore>> = OnceLock::new();

/// Git processes this server runs at once (one-shot commands, clones and
/// fetches, archives): more wait, so a burst of expensive reads cannot exhaust
/// the machine. Set once, by the first storage built in the process.
pub fn set_limit(n: usize) {
    let _ = LIMIT.set(Arc::new(Semaphore::new(n.max(1))));
}

fn limit() -> Arc<Semaphore> {
    LIMIT.get_or_init(|| Arc::new(Semaphore::new(default_limit()))).clone()
}

pub fn default_limit() -> usize {
    (std::thread::available_parallelism().map_or(4, |n| n.get()) * 4).max(16)
}

/// A slot for one git process, waiting at most `wait` for it.
pub async fn permit(wait: Duration) -> Result<OwnedSemaphorePermit, StorageError> {
    match tokio::time::timeout(wait, limit().acquire_owned()).await {
        Ok(Ok(p)) => Ok(p),
        _ => Err(StorageError::Busy),
    }
}

#[allow(dead_code)]
pub struct Output {
    pub status: std::process::ExitStatus,
    pub stdout: Vec<u8>,
    pub truncated: bool,
}

/// Run a command, capturing at most `cap` bytes of stdout (the process is killed
/// beyond that), with a timeout.
pub async fn run(mut cmd: Command, cap: usize, timeout: Duration) -> Result<Output, StorageError> {
    let _slot = permit(timeout).await?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let fut = async {
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut truncated = false;
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len() + n > cap {
                let take = cap - buf.len();
                buf.extend_from_slice(&chunk[..take]);
                truncated = true;
                let _ = child.start_kill();
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let mut err = Vec::new();
        let _ = stderr.read_to_end(&mut err).await;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, buf, truncated, err))
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok((status, stdout, truncated, err))) => {
            if !status.success() && !truncated {
                let msg = String::from_utf8_lossy(&err).trim().to_string();
                return Err(StorageError::Git(if msg.is_empty() { format!("exit {status}") } else { msg }));
            }
            Ok(Output { status, stdout, truncated })
        }
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(StorageError::Git("timeout".into())),
    }
}

/// Run a command fed `input` on stdin (written while stdout is read, so a
/// large exchange cannot deadlock), capturing at most `cap` bytes of stdout.
pub async fn run_input(mut cmd: Command, input: Vec<u8>, cap: usize, timeout: Duration) -> Result<Output, StorageError> {
    use tokio::io::AsyncWriteExt;
    let _slot = permit(timeout).await?;
    cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut stdin = child.stdin.take().expect("piped");
    let writer = tokio::spawn(async move {
        let _ = stdin.write_all(&input).await;
        let _ = stdin.shutdown().await;
    });
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let fut = async {
        let mut buf = Vec::new();
        let mut chunk = vec![0u8; 64 * 1024];
        let mut truncated = false;
        loop {
            let n = stdout.read(&mut chunk).await?;
            if n == 0 {
                break;
            }
            if buf.len() + n > cap {
                truncated = true;
                let _ = child.start_kill();
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
        }
        let mut err = Vec::new();
        let _ = stderr.read_to_end(&mut err).await;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, buf, truncated, err))
    };
    let result = tokio::time::timeout(timeout, fut).await;
    writer.abort();
    match result {
        Ok(Ok((status, stdout, truncated, err))) => {
            if truncated {
                return Err(StorageError::Invalid("too much output".into()));
            }
            if !status.success() {
                let msg = String::from_utf8_lossy(&err).trim().to_string();
                return Err(StorageError::Git(if msg.is_empty() { format!("exit {status}") } else { msg }));
            }
            Ok(Output { status, stdout, truncated })
        }
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(StorageError::Git("timeout".into())),
    }
}

/// Run a command for at most `budget`, and return what it wrote until then
/// (at most `cap` bytes) with whether it finished: for output of which a part
/// is worth having.
pub async fn run_for(mut cmd: Command, cap: usize, budget: Duration) -> Result<(Vec<u8>, bool), StorageError> {
    let deadline = tokio::time::Instant::now() + budget;
    let Ok(_slot) = permit(budget).await else { return Ok((Vec::new(), false)) };
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take().expect("piped");
    let mut stderr = child.stderr.take().expect("piped");
    let errors = tokio::spawn(async move {
        let mut err = Vec::new();
        let _ = stderr.read_to_end(&mut err).await;
        err
    });
    let mut buf = Vec::new();
    let mut chunk = vec![0u8; 64 * 1024];
    loop {
        match tokio::time::timeout_at(deadline, stdout.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) if buf.len() + n <= cap => buf.extend_from_slice(&chunk[..n]),
            Ok(Err(e)) => return Err(e.into()),
            // out of time, or too much
            Ok(Ok(_)) | Err(_) => {
                let _ = child.kill().await;
                return Ok((buf, false));
            }
        }
    }
    let status = child.wait().await?;
    if !status.success() {
        let msg = String::from_utf8_lossy(&errors.await.unwrap_or_default()).trim().to_string();
        return Err(StorageError::Git(if msg.is_empty() { format!("exit {status}") } else { msg }));
    }
    Ok((buf, true))
}

/// Run a command and only report whether it exited 0 (stderr ignored).
pub async fn status(mut cmd: Command, timeout: Duration) -> Result<bool, StorageError> {
    let _slot = permit(timeout).await?;
    cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    match tokio::time::timeout(timeout, cmd.status()).await {
        Ok(s) => Ok(s?.success()),
        Err(_) => Err(StorageError::Git("timeout".into())),
    }
}

/// Run a command and return its output and exit code without treating a non-zero
/// exit as an error (for commands like `merge-tree` whose exit code is data).
pub async fn run_raw(mut cmd: Command, cap: usize, timeout: Duration) -> Result<(i32, Vec<u8>, String), StorageError> {
    let _slot = permit(timeout).await?;
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let fut = async {
        let child = cmd.spawn()?;
        child.wait_with_output().await
    };
    match tokio::time::timeout(timeout, fut).await {
        Ok(Ok(out)) => {
            let mut stdout = out.stdout;
            stdout.truncate(cap);
            Ok((out.status.code().unwrap_or(-1), stdout, String::from_utf8_lossy(&out.stderr).trim().to_string()))
        }
        Ok(Err(e)) => Err(e.into()),
        Err(_) => Err(StorageError::Git("timeout".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_command_out_of_time_gives_what_it_wrote() {
        let sh = |script: &str| {
            let mut c = Command::new("sh");
            c.args(["-c", script]);
            c
        };
        let started = std::time::Instant::now();
        let out = run_for(sh("printf one; exec sleep 30"), 1024, Duration::from_secs(2)).await.unwrap();
        assert_eq!(out, (b"one".to_vec(), false));
        assert!(started.elapsed() < Duration::from_secs(20));
        assert_eq!(run_for(sh("printf two"), 1024, Duration::from_secs(20)).await.unwrap(), (b"two".to_vec(), true));
        assert!(matches!(run_for(sh("echo no >&2; exit 3"), 1024, Duration::from_secs(20)).await, Err(StorageError::Git(m)) if m == "no"));
    }

    #[tokio::test]
    async fn git_speaks_english_whatever_the_language() {
        let mut c = outside(Path::new("git"));
        c.env("LANGUAGE", "fr").env("LANG", "fr_FR.UTF-8").args(["ls-remote", "--", "file:///nonexistent"]);
        let out = c.output().await.unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("Could not read from remote repository"), "{err}");
    }
}
