//! Docker actions' build contexts, as `docker build` sends them: without what
//! the context's `.dockerignore` leaves out. The engine's build API doesn't
//! read it (`docker build` does, and GitHub's runner builds with it), so a
//! context would otherwise hold a checkout's `.git` and `node_modules`, and
//! a `COPY . .` copy them.

use std::io::{self, Read, Write};

use bytes::Bytes;
use forgust_runner_protocol::paths::Pattern;
use futures::{Stream, StreamExt};

use crate::transfer::ChunkWriter;

/// Most of a `.dockerignore` read.
const MAX_IGNORE: u64 = 1 << 20;

/// A context's `.dockerignore`: patterns relative to it, the last one that
/// matches a path (or a folder it's in) deciding, `!` keeping it.
#[derive(Default)]
pub(crate) struct Ignore(Vec<(Pattern, bool)>);

impl Ignore {
    pub(crate) fn parse(text: &str) -> Self {
        let rules = text.lines().filter_map(|line| {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                return None;
            }
            let (keep, pattern) = match line.strip_prefix('!') {
                Some(p) => (true, p.trim()),
                None => (false, line),
            };
            Some((Pattern::new(pattern.trim_start_matches('/')), keep))
        });
        Self(rules.collect())
    }

    /// Read from `r`, bounded.
    pub(crate) fn read(r: impl Read) -> io::Result<Self> {
        let mut text = String::new();
        r.take(MAX_IGNORE).read_to_string(&mut text)?;
        Ok(Self::parse(&text))
    }

    /// Whether `path` (relative, `/` between names) goes in the context.
    /// The Dockerfile and `.dockerignore` always do: the engine needs them,
    /// and leaves them out of `COPY` itself when they're listed.
    pub(crate) fn keeps(&self, path: &str, dockerfile: &str) -> bool {
        let segs: Vec<&str> = path.split('/').filter(|s| !s.is_empty() && *s != ".").collect();
        if segs.is_empty() || path == dockerfile || segs == [".dockerignore"] {
            return true;
        }
        self.0.iter().rev().find(|(p, _)| p.takes(&segs)).is_none_or(|(_, keep)| *keep)
    }
}

/// `tar` with only what `ignore` keeps (`dockerfile`, the Dockerfile's path
/// in it), as it comes; and the task that filters it.
pub(crate) fn filtered(
    tar: impl Stream<Item = io::Result<Bytes>> + Send + Unpin + 'static,
    ignore: Ignore,
    dockerfile: String,
) -> (impl Stream<Item = io::Result<Bytes>> + Send + 'static, tokio::task::JoinHandle<io::Result<()>>) {
    let (tx, rx) = tokio::sync::mpsc::channel::<Bytes>(4);
    let input = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(tar));
    let task = tokio::task::spawn_blocking(move || filter(input, ChunkWriter::new(tx), |p| ignore.keeps(p, &dockerfile)));
    let out = futures::stream::unfold(rx, |mut rx| async move { rx.recv().await.map(|b| (b, rx)) }).map(Ok);
    (out, task)
}

/// Copy the tar `input` to `output`, without the entries `keep` refuses.
fn filter(input: impl Read, output: impl Write, keep: impl Fn(&str) -> bool) -> io::Result<()> {
    let mut archive = tar::Archive::new(input);
    let mut out = tar::Builder::new(output);
    for entry in archive.entries()? {
        let mut entry = entry?;
        let path = entry.path()?.to_string_lossy().into_owned();
        let rel = path.trim_start_matches("./");
        if rel.is_empty() || !keep(rel) {
            continue;
        }
        let mut header = entry.header().clone();
        match entry.link_name()? {
            Some(target) if header.entry_type().is_symlink() || header.entry_type().is_hard_link() => {
                let target = target.into_owned();
                out.append_link(&mut header, rel, target)?;
            }
            _ => out.append_data(&mut header, rel, &mut entry)?,
        }
    }
    out.into_inner()?.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dockerignore_reads_as_docker_reads_it() {
        let i = Ignore::parse("# comment\n\n.git\n/node_modules\n*.log\n!keep.log\nsub/**/tmp\nDockerfile\n");
        let keeps = |p: &str| i.keeps(p, "Dockerfile");
        assert!(!keeps(".git/config") && !keeps("node_modules/x/y.js"));
        assert!(!keeps("a.log") && keeps("keep.log") && keeps("sub/a.log"));
        assert!(!keeps("sub/x/tmp/f") && !keeps("sub/tmp"));
        assert!(keeps("src/main.rs") && keeps("Dockerfile") && keeps(".dockerignore"));
        assert!(Ignore::default().keeps("anything", "Dockerfile"));
    }

    #[test]
    fn a_tar_keeps_what_dockerignore_keeps() {
        let mut b = tar::Builder::new(Vec::new());
        for (path, body) in [("./Dockerfile", "FROM x"), ("./secret", "s"), ("./sub/a.log", "a"), ("./sub/keep.log", "k")] {
            let mut h = tar::Header::new_gnu();
            h.set_size(body.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            b.append_data(&mut h, path, body.as_bytes()).unwrap();
        }
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        b.append_link(&mut h, "./link", "sub/keep.log").unwrap();
        let tar = b.into_inner().unwrap();
        let ignore = Ignore::parse("secret\nsub/*.log\n!sub/keep.log\n");
        let mut out = Vec::new();
        filter(tar.as_slice(), &mut out, |p| ignore.keeps(p, "Dockerfile")).unwrap();
        let mut names: Vec<String> =
            tar::Archive::new(out.as_slice()).entries().unwrap().map(|e| e.unwrap().path().unwrap().display().to_string()).collect();
        names.sort();
        assert_eq!(names, ["Dockerfile", "link", "sub/keep.log"]);
    }
}
