//! Steps run as the image's user even though the agent starts as root (so
//! it can hand the workspace volume, root's when created, to that user).
//! Names are looked up in the image's own `/etc/passwd` and `/etc/group`,
//! as the container engine does.

use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
    /// Supplementary groups.
    pub groups: Vec<u32>,
    pub name: Option<String>,
    pub home: String,
}

impl User {
    /// Become this user, for good. Only async-signal-safe calls: it may run
    /// between fork and exec.
    pub fn assume(&self) -> std::io::Result<()> {
        // SAFETY: a list that lives for the call, then plain system calls
        let done = unsafe {
            libc::setgroups(self.groups.len(), self.groups.as_ptr()) == 0 && libc::setgid(self.gid) == 0 && libc::setuid(self.uid) == 0
        };
        if done { Ok(()) } else { Err(std::io::Error::last_os_error()) }
    }
}

/// Resolve `spec` (`name`, `uid`, `name:group`, `uid:gid`) in the files under `root`.
pub fn resolve(spec: &str, root: &Path) -> Result<User, String> {
    let passwd = std::fs::read_to_string(root.join("etc/passwd")).unwrap_or_default();
    let group = std::fs::read_to_string(root.join("etc/group")).unwrap_or_default();
    let (user, grp) = match spec.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (spec, None),
    };
    // name:x:uid:gid:gecos:home:shell
    let entry = passwd
        .lines()
        .map(|l| l.split(':').collect::<Vec<_>>())
        .filter(|f| f.len() >= 7)
        .find(|f| f[0] == user || (user.parse::<u32>().is_ok() && f[2] == user));
    let (uid, mut gid, name, home) = match (&entry, user.parse::<u32>()) {
        (Some(f), _) => (
            f[2].parse().map_err(|_| format!("bad uid for {user} in /etc/passwd"))?,
            f[3].parse().map_err(|_| format!("bad gid for {user} in /etc/passwd"))?,
            Some(f[0].to_string()),
            f[5].to_string(),
        ),
        (None, Ok(uid)) => (uid, 0, None, "/".to_string()),
        (None, Err(_)) => return Err(format!("user `{user}` isn't in the image's /etc/passwd")),
    };
    let groups_of = || group.lines().map(|l| l.split(':').collect::<Vec<_>>()).filter(|f| f.len() >= 4);
    if let Some(g) = grp {
        gid = match g.parse::<u32>() {
            Ok(n) => n,
            Err(_) => groups_of()
                .find(|f| f[0] == g)
                .and_then(|f| f[2].parse().ok())
                .ok_or_else(|| format!("group `{g}` isn't in the image's /etc/group"))?,
        };
    }
    let mut groups = vec![gid];
    if let Some(n) = &name {
        for f in groups_of() {
            if f[3].split(',').any(|m| m == n)
                && let Ok(g) = f[2].parse::<u32>()
                && !groups.contains(&g)
            {
                groups.push(g);
            }
        }
    }
    Ok(User { uid, gid, groups, name, home })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("etc")).unwrap();
        std::fs::write(
            d.path().join("etc/passwd"),
            "root:x:0:0:root:/root:/bin/sh\nvalkey:x:999:1000:Linux User,,,:/home/valkey:/sbin/nologin\n",
        )
        .unwrap();
        std::fs::write(d.path().join("etc/group"), "root:x:0:\nvalkey:x:1000:valkey\ndocker:x:998:valkey,bob\nwww:x:33:\n").unwrap();
        d
    }

    #[test]
    fn resolves_like_the_engine() {
        let r = root();
        let u = resolve("valkey", r.path()).unwrap();
        assert_eq!((u.uid, u.gid, u.groups.as_slice(), u.home.as_str()), (999, 1000, [1000, 998].as_slice(), "/home/valkey"));
        assert_eq!(resolve("999", r.path()).unwrap().name.as_deref(), Some("valkey"));
        let n = resolve("4242:33", r.path()).unwrap();
        assert_eq!((n.uid, n.gid, n.name, n.home.as_str()), (4242, 33, None, "/"));
        assert_eq!(resolve("valkey:www", r.path()).unwrap().gid, 33);
        assert!(resolve("nobody", r.path()).unwrap_err().contains("/etc/passwd"));
    }
}
