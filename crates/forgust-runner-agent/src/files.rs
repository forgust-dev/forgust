//! Step files: how a step passes values on. It appends `NAME=value` lines,
//! or `NAME<<DELIMITER` … `DELIMITER` for several lines, to
//! `$FORGUST_OUTPUT` (its outputs, `steps.<id>.outputs.NAME`) and
//! `$FORGUST_ENV` (variables of the next steps), and directories, one per
//! line, to `$FORGUST_PATH` (put in front of the next steps' `PATH`).
//! `GITHUB_OUTPUT`, `GITHUB_ENV` and `GITHUB_PATH` name the same files, so
//! scripts written for GitHub work as they are. A JavaScript action's
//! phases pass values on through `$GITHUB_STATE` (`STATE_<NAME>` in its
//! later phases).
//!
//! The files belong to the steps' user, and the agent may be root: they're
//! opened without following links, and only a plain file of that user is
//! read.

use std::io::Read;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Most read of each file; the rest is ignored, with a warning.
const MAX_BYTES: u64 = 1 << 20;

/// Most of the step summary shown in the log.
const MAX_SUMMARY: usize = 64 * 1024;

/// (file, the end of the variables that name it): outputs, variables and
/// directories for the next steps, the step's summary
/// (`$GITHUB_STEP_SUMMARY`, shown in the log), and a JavaScript action's state.
const FILES: [(&str, &str); 5] = [("output", "OUTPUT"), ("env", "ENV"), ("path", "PATH"), ("summary", "STEP_SUMMARY"), ("state", "STATE")];

/// Where steps' files go.
pub fn base_dir() -> PathBuf {
    std::env::temp_dir().join("forgust-step-files")
}

/// What a step wrote.
#[derive(Debug, Default, PartialEq)]
pub struct Written {
    pub outputs: Vec<(String, String)>,
    pub env: Vec<(String, String)>,
    pub path: Vec<String>,
    /// What a JavaScript action's phase keeps for its later ones.
    pub state: Vec<(String, String)>,
    /// Its summary, when not empty (bounded), and whether it was cut.
    pub summary: Option<(String, bool)>,
    /// What couldn't be read, to show as warnings.
    pub problems: Vec<String>,
}

pub struct StepFiles {
    dir: PathBuf,
    owner: Option<(u32, u32)>,
    /// The folder's device and inode: it's read only while it's still that one.
    made: (u64, u64),
}

impl StepFiles {
    /// Empty files for step `n`, in `base` (made if missing, the agent's own).
    pub fn create(base: &Path, n: usize, owner: Option<(u32, u32)>) -> std::io::Result<Self> {
        Self::make(base, n, owner, (0o700, 0o600))
    }

    /// [`StepFiles::create`], for a container whose user may be any: the
    /// folder is open to all, and so are the files, to write.
    pub fn create_open(base: &Path, n: usize, owner: Option<(u32, u32)>) -> std::io::Result<Self> {
        Self::make(base, n, owner, (0o711, 0o666))
    }

    fn make(base: &Path, n: usize, owner: Option<(u32, u32)>, (dir_mode, file_mode): (u32, u32)) -> std::io::Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        // a link there (a container shares the folder) isn't followed
        if std::fs::symlink_metadata(base).is_ok_and(|m| !m.is_dir()) {
            std::fs::remove_file(base)?;
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o711).create(base)?;
        let dir = base.join(format!("step-{n}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::DirBuilder::new().mode(dir_mode).create(&dir)?;
        let chown = |p: &Path| owner.map_or(Ok(()), |(uid, gid)| std::os::unix::fs::chown(p, Some(uid), Some(gid)));
        // open to others whatever the umask (which can only take bits away)
        let mode = |p: &Path, m: u32| {
            if m & 0o077 == 0 { Ok(()) } else { std::fs::set_permissions(p, std::fs::Permissions::from_mode(m)) }
        };
        chown(&dir)?;
        mode(&dir, dir_mode)?;
        for (file, _) in FILES {
            let path = dir.join(file);
            std::fs::OpenOptions::new().write(true).create_new(true).mode(file_mode).open(&path)?;
            chown(&path)?;
            mode(&path, file_mode)?;
        }
        let m = std::fs::symlink_metadata(&dir)?;
        Ok(Self { dir, owner, made: (m.dev(), m.ino()) })
    }

    /// The variables that name the files.
    pub fn env(&self) -> Vec<(String, String)> {
        FILES
            .iter()
            .flat_map(|(file, var)| {
                let path = self.dir.join(file).display().to_string();
                [(format!("FORGUST_{var}"), path.clone()), (format!("GITHUB_{var}"), path)]
            })
            .collect()
    }

    /// What the step wrote; the files are gone after.
    pub fn read(self) -> Written {
        let mut w = Written { summary: self.read_summary(), ..Written::default() };
        let [output, env, path, state] = [FILES[0], FILES[1], FILES[2], FILES[4]].map(|(file, var)| match self.read_file(file) {
            Ok((t, cut)) => {
                if cut {
                    w.problems.push(format!("$FORGUST_{var} is larger than {} MiB: the rest is ignored", MAX_BYTES >> 20));
                }
                t
            }
            Err(e) => {
                w.problems.push(format!("Can't read $FORGUST_{var}: {e}"));
                String::new()
            }
        });
        let mut read_pairs = |content: &str, var: &str| {
            let (found, problems) = pairs(content);
            w.problems.extend(problems.into_iter().map(|p| format!("${var}: {p}")));
            found
        };
        w.outputs = read_pairs(&output, "FORGUST_OUTPUT");
        w.state = read_pairs(&state, "GITHUB_STATE");
        // what can't be a variable would keep every later step from starting
        for (k, v) in read_pairs(&env, "FORGUST_ENV") {
            if !is_var_name(&k) {
                w.problems.push(format!("$FORGUST_ENV: `{k}` isn't a variable name (letters, digits and `_`)"));
            } else if v.contains('\0') {
                w.problems.push(format!("$FORGUST_ENV: the value of `{k}` has a NUL byte"));
            } else {
                w.env.push((k, v));
            }
        }
        for line in path.lines().map(str::trim).filter(|l| !l.is_empty()) {
            if line.contains(['\0', ':']) {
                w.problems.push(format!("$FORGUST_PATH: `{}` can't be put in `PATH`", line.replace('\0', "\\0")));
            } else {
                w.path.push(line.to_owned());
            }
        }
        w
    }

    /// What the step wrote to its summary file, if anything (bounded, and
    /// whether it was cut).
    fn read_summary(&self) -> Option<(String, bool)> {
        let (text, cut) = self.read_file(FILES[3].0).ok()?;
        if text.trim().is_empty() {
            return None;
        }
        if text.len() > MAX_SUMMARY {
            let mut end = MAX_SUMMARY;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            return Some((text[..end].to_owned(), true));
        }
        Some((text, cut))
    }

    /// One more empty file of the step's user, beside the others (a
    /// function's `output_file` and `export_file`).
    pub fn add(&self, file: &str) -> std::io::Result<PathBuf> {
        let path = self.dir.join(file);
        let _ = std::fs::remove_file(&path);
        std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)?;
        if let Some((uid, gid)) = self.owner {
            std::os::unix::fs::chown(&path, Some(uid), Some(gid))?;
        }
        Ok(path)
    }

    /// What the step wrote to a file of [`Self::add`], and whether it was cut.
    pub fn read_file(&self, file: &str) -> std::io::Result<(String, bool)> {
        // a container that shares the folder may have put a link, or another folder, in its place
        let dir = std::fs::symlink_metadata(&self.dir)?;
        if !dir.is_dir() || (dir.dev(), dir.ino()) != self.made {
            return Err(std::io::Error::other("its folder isn't the step's own any more"));
        }
        let mut f = std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK).open(self.dir.join(file))?;
        let meta = f.metadata()?;
        if !meta.is_file() || self.owner.is_some_and(|(uid, _)| meta.uid() != uid) {
            return Err(std::io::Error::other("it isn't the step's own file any more"));
        }
        let mut bytes = Vec::new();
        (&mut f).take(MAX_BYTES + 1).read_to_end(&mut bytes)?;
        let cut = bytes.len() as u64 > MAX_BYTES;
        bytes.truncate(MAX_BYTES as usize);
        Ok((String::from_utf8_lossy(&bytes).into_owned(), cut))
    }
}

impl Drop for StepFiles {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// `[A-Za-z_][A-Za-z0-9_]*`
pub(crate) fn is_var_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `NAME=value` and `NAME<<DELIMITER` … `DELIMITER` lines; a later value
/// of a name wins. What can't be read is skipped and described.
fn pairs(text: &str) -> (Vec<(String, String)>, Vec<String>) {
    let mut out: Vec<(String, String)> = Vec::new();
    let mut at: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    let mut problems = Vec::new();
    let mut lines = text.lines();
    // the value stays where the name first came
    let mut set = |name: &str, value: String, out: &mut Vec<(String, String)>| match at.get(name) {
        Some(&i) => out[i].1 = value,
        None => {
            at.insert(name.to_owned(), out.len());
            out.push((name.to_owned(), value));
        }
    };
    while let Some(line) = lines.next() {
        if line.trim().is_empty() {
            continue;
        }
        let heredoc = line.split_once("<<").filter(|(n, _)| !n.contains('='));
        if let Some((name, delim)) = heredoc {
            let (name, delim) = (name.trim(), delim.trim());
            if name.is_empty() || delim.is_empty() {
                problems.push(format!("`{line}`: write `NAME<<DELIMITER`"));
                continue;
            }
            let mut value = Vec::new();
            let mut closed = false;
            for l in lines.by_ref() {
                if l == delim {
                    closed = true;
                    break;
                }
                value.push(l);
            }
            if !closed {
                problems.push(format!("`{name}`: no line `{delim}` ends its value"));
                break;
            }
            set(name, value.join("\n"), &mut out);
        } else if let Some((name, value)) = line.split_once('=') {
            let name = name.trim();
            if name.is_empty() {
                problems.push(format!("`{line}`: the name is empty"));
                continue;
            }
            set(name, value.to_owned(), &mut out);
        } else {
            problems.push(format!("`{line}`: write `NAME=value`"));
        }
    }
    (out, problems)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pairs_and_heredocs() {
        let (p, problems) = pairs("a=1\n\nb<<EOF\nline 1\nx=y\nEOF\na=2=3\nbad line\nc<<END\nno end");
        assert_eq!(p, [("a".to_string(), "2=3".to_string()), ("b".into(), "line 1\nx=y".into())]);
        assert_eq!(problems.len(), 2, "{problems:?}");
        assert!(problems[1].contains("no line `END`"));
    }

    #[test]
    fn a_step_writes_its_files_and_they_go_after() {
        let base = tempfile::tempdir().unwrap();
        let files = StepFiles::create(base.path(), 3, None).unwrap();
        let env: std::collections::HashMap<_, _> = files.env().into_iter().collect();
        assert_eq!(env["GITHUB_OUTPUT"], env["FORGUST_OUTPUT"]);
        std::fs::write(&env["FORGUST_OUTPUT"], "version=1.2\n").unwrap();
        std::fs::write(&env["GITHUB_ENV"], "MODE<<X\nfast\nX\n").unwrap();
        std::fs::write(&env["FORGUST_PATH"], "/opt/tool/bin\n\n").unwrap();
        let dir = base.path().join("step-3");
        let w = files.read();
        assert_eq!(w.outputs, [("version".to_string(), "1.2".to_string())]);
        assert_eq!(w.env, [("MODE".to_string(), "fast".to_string())]);
        assert_eq!(w.path, ["/opt/tool/bin"]);
        assert!(w.problems.is_empty(), "{:?}", w.problems);
        assert!(!dir.exists());
    }

    #[test]
    fn what_cant_be_a_variable_is_left_out() {
        let base = tempfile::tempdir().unwrap();
        let files = StepFiles::create(base.path(), 2, None).unwrap();
        std::fs::write(base.path().join("step-2/env"), "OK=1\nBAD NAME=2\n9X=3\nNUL=a\0b\n").unwrap();
        std::fs::write(base.path().join("step-2/path"), "/ok\n/a:/b\n").unwrap();
        let w = files.read();
        assert_eq!(w.env, [("OK".to_string(), "1".to_string())]);
        assert_eq!(w.path, ["/ok"]);
        assert_eq!(w.problems.len(), 4, "{:?}", w.problems);
    }

    #[test]
    fn a_link_in_place_of_a_file_is_not_followed() {
        let base = tempfile::tempdir().unwrap();
        let secret = base.path().join("secret");
        std::fs::write(&secret, "TOKEN=s3cret\n").unwrap();
        let files = StepFiles::create(base.path(), 1, None).unwrap();
        let out = base.path().join("step-1/env");
        std::fs::remove_file(&out).unwrap();
        std::os::unix::fs::symlink(&secret, &out).unwrap();
        let w = files.read();
        assert!(w.env.is_empty());
        assert!(w.problems.iter().any(|p| p.starts_with("Can't read $FORGUST_ENV")), "{:?}", w.problems);
    }
}
