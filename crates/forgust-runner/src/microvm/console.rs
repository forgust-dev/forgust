//! What a VM says out of its answers: its console, its kernel, the VMM. The
//! guest writes there as much as it likes, so it goes through a pipe, and
//! only its end is kept: in memory, never in a file of this host.

use std::fs::File;
use std::io::{ErrorKind, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::io::Interest;
use tokio::io::unix::AsyncFd;

use crate::actions::AbortOnDrop;

/// How much of the end is told.
const KEPT: usize = 4000;

pub(super) struct Console {
    pipe: Arc<Pipe>,
    _reading: AbortOnDrop,
}

struct Pipe {
    from: AsyncFd<File>,
    end: Mutex<Vec<u8>>,
}

impl Console {
    /// The named pipe `path`, read from now on.
    pub(super) fn new(path: &Path) -> Result<Self> {
        let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
        // SAFETY: a string that lives for the call
        if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } != 0 {
            return Err(std::io::Error::last_os_error()).context("the VM's console");
        }
        // open for writing too: it doesn't end between two writers
        let from = File::options().read(true).write(true).custom_flags(libc::O_NONBLOCK).open(path)?;
        // SAFETY: a file keeps its one descriptor open until it is dropped, and the `AsyncFd` owns it
        let from = unsafe { AsyncFd::register_with_interest(from, Interest::READABLE) }?;
        let pipe = Arc::new(Pipe { from, end: Mutex::default() });
        let reading = pipe.clone();
        let task = tokio::spawn(async move {
            while let Ok(mut ready) = reading.from.readable().await {
                if reading.drain() {
                    ready.clear_ready();
                }
                tokio::task::yield_now().await;
            }
        });
        Ok(Self { pipe, _reading: AbortOnDrop(task) })
    }

    /// The end of what was said until now.
    pub(super) fn end(&self) -> String {
        self.pipe.drain();
        let end = self.pipe.end.lock().unwrap_or_else(|e| e.into_inner());
        String::from_utf8_lossy(&end[end.len().saturating_sub(KEPT)..]).trim().to_owned()
    }
}

impl Pipe {
    /// Read what a pipe holds at most: whether it is empty now.
    fn drain(&self) -> bool {
        let mut end = self.end.lock().unwrap_or_else(|e| e.into_inner());
        let mut buffer = [0; 8 << 10];
        for _ in 0..8 {
            match self.from.get_ref().read(&mut buffer) {
                Ok(n) => end.extend_from_slice(&buffer[..n]),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(_) => return true,
            }
            let more = end.len().saturating_sub(KEPT);
            end.drain(..more);
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_the_end_of_a_console_is_kept() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("console");
        let c = Console::new(&path).unwrap();
        let writing = tokio::task::spawn_blocking(move || {
            let mut to = File::options().write(true).open(path).unwrap();
            std::io::Write::write_all(&mut to, &vec![b'x'; 1 << 20]).unwrap();
            std::io::Write::write_all(&mut to, b"the end\n").unwrap();
        });
        writing.await.unwrap();
        // a pipe's worth may be left to read
        while !c.end().ends_with("the end") {
            tokio::task::yield_now().await;
        }
        assert!(c.end().len() <= KEPT);
    }
}
