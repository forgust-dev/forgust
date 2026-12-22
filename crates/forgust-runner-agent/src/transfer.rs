//! The file side of transfer steps: packing workspace paths into a tar the
//! runner receives, and unpacking a tar the runner sends.
//!
//! Paths are matched as [`forgust_runner_protocol::paths`] says. Symlinks
//! are packed as links, never followed, so nothing outside the workspace is
//! read; unpacking never writes outside it either.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

pub use forgust_runner_protocol::paths::Selection;

/// What was packed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Packed {
    pub files: u64,
    pub bytes: u64,
}

/// Tar the selected paths of `ws` into `out`, in a stable order.
pub fn pack(ws: &Path, sel: &Selection, out: impl Write) -> io::Result<Packed> {
    let mut tar = tar::Builder::new(out);
    tar.follow_symlinks(false);
    let mut packed = Packed::default();
    walk(ws, &mut Vec::new(), sel, &mut |rel, e, ty| {
        if ty.is_dir() {
            return tar.append_dir(rel, e.path());
        }
        tar.append_path_with_name(e.path(), rel)?;
        packed.files += 1;
        if ty.is_file() {
            packed.bytes += e.metadata()?.len();
        }
        Ok(())
    })?;
    tar.into_inner()?.flush()?;
    Ok(packed)
}

/// What [`pack`] would take of a workspace, as its files are at one time: an
/// equal one later means that nothing in it changed. Any write to a file, or
/// change of its mode or owner, moves its change time, which no step can set.
#[derive(Debug, PartialEq, Eq)]
pub struct Tree(Vec<(String, Option<Stamp>)>);

/// A file or a link, its content aside: size, mode, inode, modification and
/// change times.
#[derive(Debug, PartialEq, Eq)]
struct Stamp {
    size: u64,
    mode: u32,
    ino: u64,
    modified: (i64, i64),
    changed: (i64, i64),
}

impl Stamp {
    /// None for a directory.
    fn of(e: &std::fs::DirEntry, ty: std::fs::FileType) -> io::Result<Option<Self>> {
        use std::os::unix::fs::MetadataExt;
        if ty.is_dir() {
            return Ok(None);
        }
        // the entry's own: a link is not followed
        let m = e.metadata()?;
        Ok(Some(Self {
            size: m.len(),
            mode: m.mode(),
            ino: m.ino(),
            modified: (m.mtime(), m.mtime_nsec()),
            changed: (m.ctime(), m.ctime_nsec()),
        }))
    }
}

impl Tree {
    /// The selected paths of `ws`; a directory counts for its name alone.
    pub fn of(ws: &Path, sel: &Selection) -> io::Result<Self> {
        let mut all = Vec::new();
        walk(ws, &mut Vec::new(), sel, &mut |rel, e, ty| {
            all.push((rel.to_owned(), Stamp::of(e, ty)?));
            Ok(())
        })?;
        Ok(Self(all))
    }

    /// Whether the selected paths of `ws` are still these: looks no further
    /// than the first that isn't.
    pub fn is_still(&self, ws: &Path, sel: &Selection) -> bool {
        let mut was = self.0.iter();
        let same = walk(ws, &mut Vec::new(), sel, &mut |rel, e, ty| match was.next() {
            Some((path, stamp)) if path == rel && *stamp == Stamp::of(e, ty)? => Ok(()),
            _ => Err(io::Error::other("changed")),
        });
        same.is_ok() && was.next().is_none()
    }

    /// Whether it holds the entries `unpacked` made ([`unpack`]), no more
    /// and no less.
    pub fn is_exactly(&self, mut unpacked: Vec<String>) -> bool {
        let mut own: Vec<&str> = self.0.iter().map(|(p, _)| p.as_str()).collect();
        own.sort_unstable();
        unpacked.sort_unstable();
        own == unpacked
    }
}

/// `take` each selected path under `dir`, in a stable order.
fn walk(
    dir: &Path,
    rel: &mut Vec<String>,
    sel: &Selection,
    take: &mut impl FnMut(&str, &std::fs::DirEntry, std::fs::FileType) -> io::Result<()>,
) -> io::Result<()> {
    let mut entries: Vec<_> = match std::fs::read_dir(dir) {
        Ok(rd) => rd.collect::<Result<_, _>>()?,
        // a path that doesn't exist takes nothing
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    entries.sort_by_key(|e| e.file_name());
    for e in entries {
        let Ok(name) = e.file_name().into_string() else { continue };
        rel.push(name);
        let segs: Vec<&str> = rel.iter().map(String::as_str).collect();
        // the entry's own type: a link is not followed
        let ty = e.file_type()?;
        let taken = sel.takes_segs(&segs);
        if ty.is_dir() {
            if taken {
                take(&rel.join("/"), &e, ty)?;
            }
            if taken || sel.worth_entering(&segs) {
                walk(&e.path(), rel, sel, take)?;
            }
        } else if taken && (ty.is_file() || ty.is_symlink()) {
            take(&rel.join("/"), &e, ty)?;
        }
        rel.pop();
    }
    Ok(())
}

/// Unpack a tar into `ws`, as `owner` (uid, gid) when given; entries that
/// would land outside `ws` are skipped. The paths of the entries unpacked,
/// as [`pack`] names them.
pub fn unpack(ws: &Path, input: impl Read, owner: Option<(u32, u32)>) -> io::Result<Vec<String>> {
    let mut a = tar::Archive::new(input);
    a.set_preserve_permissions(true);
    a.set_preserve_mtime(true);
    a.set_overwrite(true);
    a.set_unpack_xattrs(false);
    let mut unpacked = Vec::new();
    // directories known to be there, so each is checked once
    let mut known = std::collections::HashSet::new();
    for entry in a.entries()? {
        let mut entry = entry?;
        let rel: PathBuf = entry.path()?.into_owned();
        // the directories it creates on the way would be root's otherwise
        if let Some(owner) = owner {
            make_parents(ws, &rel, owner, &mut known)?;
        }
        if !entry.unpack_in(ws)? {
            continue;
        }
        if let Some((uid, gid)) = owner {
            std::os::unix::fs::lchown(ws.join(&rel), Some(uid), Some(gid))?;
        }
        unpacked.push(rel.to_string_lossy().trim_end_matches('/').to_owned());
    }
    Ok(unpacked)
}

/// Unpack a function's files into `dir`, the agent's own: modes keep at
/// most `rwxr-xr-x`, so no setuid or setgid file and nothing the steps' user
/// can change. Entries that would land outside `dir` are skipped.
pub fn unpack_function(dir: &Path, input: impl Read) -> io::Result<u64> {
    use std::os::unix::fs::PermissionsExt;
    let mut a = tar::Archive::new(input);
    a.set_preserve_permissions(false);
    a.set_preserve_mtime(true);
    a.set_overwrite(true);
    a.set_unpack_xattrs(false);
    let mut n = 0;
    for entry in a.entries()? {
        let mut entry = entry?;
        let rel: PathBuf = entry.path()?.into_owned();
        let mode = entry.header().mode()?;
        if !entry.unpack_in(dir)? {
            continue;
        }
        n += 1;
        let path = dir.join(&rel);
        // a link has no mode of its own (and isn't followed)
        if std::fs::symlink_metadata(&path)?.file_type().is_symlink() {
            continue;
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode & 0o755))?;
    }
    Ok(n)
}

/// Create the missing directories `rel` is in, owned by `owner`. Stops at
/// anything that isn't a plain directory (a link, a file, `..`): unpacking
/// then decides, and nothing is created through a link.
fn make_parents(ws: &Path, rel: &Path, (uid, gid): (u32, u32), known: &mut std::collections::HashSet<PathBuf>) -> io::Result<()> {
    use std::path::Component;
    let mut at = ws.to_path_buf();
    let comps: Vec<Component> = rel.components().collect();
    for c in &comps[..comps.len().saturating_sub(1)] {
        match c {
            Component::CurDir => continue,
            Component::Normal(name) => at.push(name),
            _ => return Ok(()),
        }
        if known.contains(&at) {
            continue;
        }
        match std::fs::symlink_metadata(&at) {
            Ok(m) if m.is_dir() => {
                known.insert(at.clone());
            }
            Ok(_) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                std::fs::create_dir(&at)?;
                std::os::unix::fs::lchown(&at, Some(uid), Some(gid))?;
                known.insert(at.clone());
            }
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    use forgust_runner_protocol::job::Paths;

    fn sel(paths: &[&str], exclude: &[&str]) -> Selection {
        Selection::new(&Paths {
            paths: paths.iter().map(|s| s.to_string()).collect(),
            exclude: exclude.iter().map(|s| s.to_string()).collect(),
        })
    }

    #[test]
    fn packs_what_is_selected_and_unpacks_it_back() {
        let ws = tempfile::tempdir().unwrap();
        let w = ws.path();
        for (f, body) in [("target/debug/app", "bin"), ("target/tmp/junk", "x"), ("src/main.rs", "fn main"), ("report.xml", "<t/>")] {
            std::fs::create_dir_all(w.join(f).parent().unwrap()).unwrap();
            std::fs::write(w.join(f), body).unwrap();
        }
        std::os::unix::fs::symlink("/etc/passwd", w.join("target/debug/link")).unwrap();
        std::fs::create_dir_all(w.join("target/empty")).unwrap();

        let mut tar = Vec::new();
        let packed = pack(w, &sel(&["target", "*.xml", "missing/"], &["target/tmp"]), &mut tar).unwrap();
        assert_eq!(packed, Packed { files: 3, bytes: 7 });

        let out = tempfile::tempdir().unwrap();
        unpack(out.path(), &tar[..], None).unwrap();
        let o = out.path();
        assert_eq!(std::fs::read_to_string(o.join("target/debug/app")).unwrap(), "bin");
        assert_eq!(std::fs::read_to_string(o.join("report.xml")).unwrap(), "<t/>");
        assert!(o.join("target/empty").is_dir());
        assert!(!o.join("target/tmp").exists() && !o.join("src").exists());
        // the link stays a link: the file it names isn't read
        assert_eq!(std::fs::read_link(o.join("target/debug/link")).unwrap(), Path::new("/etc/passwd"));
    }

    #[test]
    fn a_tree_is_the_same_until_something_in_it_changes() {
        use std::os::unix::fs::PermissionsExt;
        let from = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(from.path().join("deps/sub")).unwrap();
        for f in ["deps/a", "deps/sub/b", "other"] {
            std::fs::write(from.path().join(f), "one").unwrap();
        }
        std::os::unix::fs::symlink("a", from.path().join("deps/link")).unwrap();
        let sel = sel(&["deps"], &["deps/tmp"]);
        let mut tar = Vec::new();
        pack(from.path(), &sel, &mut tar).unwrap();

        let ws = tempfile::tempdir().unwrap();
        let w = ws.path();
        let unpacked = unpack(w, &tar[..], None).unwrap();
        let was = Tree::of(w, &sel).unwrap();
        assert!(was.is_exactly(unpacked.clone()), "{was:?} is {unpacked:?}");
        // what isn't selected, and reading, change nothing
        std::fs::write(w.join("other"), "two").unwrap();
        std::fs::create_dir(w.join("deps/tmp")).unwrap();
        std::fs::read(w.join("deps/a")).unwrap();
        assert_eq!(Tree::of(w, &sel).unwrap(), was);

        // each of these does, alone
        let times = std::fs::metadata(w.join("deps/a")).unwrap().modified().unwrap();
        let changes: [(&str, &dyn Fn()); 6] = [
            ("the same size and modification time", &|| {
                std::thread::sleep(std::time::Duration::from_millis(20));
                std::fs::write(w.join("deps/a"), "two").unwrap();
                std::fs::File::options().write(true).open(w.join("deps/a")).unwrap().set_modified(times).unwrap();
            }),
            ("a mode", &|| std::fs::set_permissions(w.join("deps/a"), PermissionsExt::from_mode(0o755)).unwrap()),
            ("a new file", &|| std::fs::write(w.join("deps/sub/c"), "").unwrap()),
            ("a removed one", &|| std::fs::remove_file(w.join("deps/sub/c")).unwrap()),
            ("a new folder", &|| std::fs::create_dir(w.join("deps/empty")).unwrap()),
            ("a link led elsewhere", &|| {
                std::fs::remove_file(w.join("deps/link")).unwrap();
                std::os::unix::fs::symlink("b", w.join("deps/link")).unwrap();
            }),
        ];
        for (what, change) in changes {
            let before = Tree::of(w, &sel).unwrap();
            change();
            assert_ne!(Tree::of(w, &sel).unwrap(), before, "{what}");
        }
        assert!(!Tree::of(w, &sel).unwrap().is_exactly(unpacked), "a folder more");
    }

    #[test]
    fn missing_parents_are_made_for_the_owner_never_through_a_link() {
        use std::os::unix::fs::MetadataExt;
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_entry_type(tar::EntryType::Symlink);
        h.set_size(0);
        h.set_mode(0o777);
        let outside = tempfile::tempdir().unwrap();
        b.append_link(&mut h, "link", outside.path()).unwrap();
        for name in ["reports/a/junit.xml", "link/sub/x"] {
            let mut h = tar::Header::new_gnu();
            h.set_size(1);
            h.set_mode(0o644);
            b.append_data(&mut h, name, &b"x"[..]).unwrap();
        }
        let tar = b.into_inner().unwrap();
        let ws = tempfile::tempdir().unwrap();
        let m = std::fs::metadata(ws.path()).unwrap();
        // an entry through the link is refused, by the tar crate too
        assert!(unpack(ws.path(), &tar[..], Some((m.uid(), m.gid()))).is_err());
        assert!(ws.path().join("reports/a/junit.xml").is_file());
        assert_eq!(std::fs::metadata(ws.path().join("reports/a")).unwrap().uid(), m.uid());
        assert!(!outside.path().join("sub").exists(), "nothing made through the link");
    }

    #[test]
    fn unpacking_stays_in_the_workspace() {
        let mut b = tar::Builder::new(Vec::new());
        let mut h = tar::Header::new_gnu();
        h.set_size(1);
        h.set_mode(0o644);
        // set_path refuses `..`, as a malicious tar wouldn't
        h.as_mut_bytes()[..9].copy_from_slice(b"../escape");
        h.set_cksum();
        b.append(&h, &b"x"[..]).unwrap();
        let tar = b.into_inner().unwrap();
        let dir = tempfile::tempdir().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir(&ws).unwrap();
        assert!(unpack(&ws, &tar[..], None).unwrap().is_empty());
        assert!(!dir.path().join("escape").exists());
    }
}
