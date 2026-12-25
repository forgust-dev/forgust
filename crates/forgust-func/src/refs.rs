//! `uses:` references: functions (`func.yml`, from the checkout or a
//! registry), GitHub-style actions (`action.yml`, from git repositories),
//! and container actions (refused until they run). Read by the planner
//! for a workflow's steps and by the step agent for an action's own.

/// Where an action comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionRef {
    /// `./path`: from the checkout (`action.yml` or `func.yml`).
    Local { path: String },
    /// `docker://image`: a container action.
    Docker { image: String },
    /// `owner/repo@ref` or `owner/repo/path@ref`, from the instance's actions source.
    GitHub { owner: String, repo: String, path: Option<String>, git_ref: String },
    /// `https://host/group/repo@ref`: a repository on any forge; a folder of
    /// it after `//` (`https://host/group/repo//path/to/action@ref`), since
    /// forges nest groups and only the writer knows where the repository ends.
    Git { url: String, path: Option<String>, git_ref: String },
    /// `registry.example.com/path:tag` (or `@sha256:…`): an OCI function,
    /// its `func.yml` or, after a space, another definition in the image
    /// (`… lint/func.yml`).
    Oci { reference: String, file: Option<String> },
}

/// The GitHub actions the runner does itself (the planner's shims): no
/// action of theirs is fetched, whatever the version.
pub const SHIMS: &[&str] = &[
    "actions/checkout",
    "actions/cache",
    "actions/cache/restore",
    "actions/cache/save",
    "actions/upload-artifact",
    "actions/download-artifact",
];

/// Longest definition path after an image.
const MAX_FILE: usize = 256;

const FORMS: &str = "`owner/repo@ref`, `./path`, `docker://image`, `https://host/owner/repo@ref`, or `registry.host/path:tag`";

impl ActionRef {
    /// The shim of [`SHIMS`] it names, if any: `actions/…@version` only.
    pub fn shim(&self) -> Option<&'static str> {
        let Self::GitHub { owner, repo, path, .. } = self else { return None };
        if owner != "actions" {
            return None;
        }
        let name = match path {
            Some(p) => format!("{owner}/{repo}/{p}"),
            None => format!("{owner}/{repo}"),
        };
        SHIMS.iter().copied().find(|s| *s == name)
    }

    /// Whether it is `actions/github-script`, from the default source or by its URL.
    pub fn is_github_script(&self) -> bool {
        match self {
            Self::GitHub { owner, repo, path: None, .. } => owner == "actions" && repo == "github-script",
            Self::Git { url, path: None, .. } => url.strip_suffix(".git").unwrap_or(url).ends_with("/actions/github-script"),
            _ => false,
        }
    }

    pub fn parse(s: &str) -> Result<Self, String> {
        let bad = || format!("`{s}` is not an action reference: use {FORMS}");
        if let Some((image, file)) = s.split_once(' ') {
            let Ok(Self::Oci { reference, file: None }) = Self::parse(image) else { return Err(bad()) };
            let fine = file.len() <= MAX_FILE
                && !file.starts_with('/')
                && !file.contains(char::is_whitespace)
                && (file.ends_with(".yml") || file.ends_with(".yaml"))
                && file.split('/').all(|p| !p.is_empty() && p != "." && p != "..");
            if !fine {
                return Err(format!("`{s}`: after the image comes a definition file inside it, e.g. `lint/func.yml`, without `..`"));
            }
            return Ok(Self::Oci { reference, file: Some(file.to_owned()) });
        }
        if s.trim() != s || s.is_empty() || s.contains(char::is_whitespace) {
            return Err(bad());
        }
        if let Some(path) = s.strip_prefix("./") {
            let path = path.strip_suffix('/').unwrap_or(path);
            if path.is_empty() || path.split('/').any(|seg| seg.is_empty() || seg == "." || seg == "..") {
                return Err(format!("`{s}`: a local action is a folder of the repository, without `..` or empty parts"));
            }
            return Ok(Self::Local { path: path.to_owned() });
        }
        if let Some(image) = s.strip_prefix("docker://") {
            return if image.is_empty() { Err(bad()) } else { Ok(Self::Docker { image: image.to_owned() }) };
        }
        if let Some((scheme, rest)) = s.split_once("://")
            && (scheme == "https" || scheme == "http")
        {
            let (location, git_ref) = rest.rsplit_once('@').ok_or_else(|| format!("`{s}`: add the version, e.g. `@v1`"))?;
            let (repo, path) = match location.split_once("//") {
                Some((repo, path)) => (repo, Some(path)),
                None => (location, None),
            };
            let segments = |p: &str| p.split('/').all(|seg| !seg.is_empty() && seg != "." && seg != "..");
            let mut parts = repo.split('/');
            let host = parts.next().unwrap_or_default();
            let fine = !git_ref.is_empty()
                && !host.is_empty()
                // no credentials, query, fragment or escapes (`%2e%2e` would
                // leave the place `ci.action_sources` checked): a reference
                // names a place, as written
                && !location.contains(['@', '?', '#', '\\', '%'])
                && repo.matches('/').count() >= 2
                && segments(repo)
                && path.is_none_or(|p| !p.is_empty() && segments(p));
            if !fine {
                return Err(format!(
                    "`{s}` is not an action reference: a repository's URL, a folder of it after `//` if the action \
                     isn't at its root, then the version, e.g. `https://code.example.com/group/repo//lint@v1`"
                ));
            }
            return Ok(Self::Git { url: format!("{scheme}://{repo}"), path: path.map(str::to_owned), git_ref: git_ref.to_owned() });
        }
        if s.contains("@sha256:") {
            return Ok(Self::Oci { reference: s.to_owned(), file: None });
        }
        let first = s.split('/').next().unwrap_or_default();
        let registry_host = first.contains('.') || first.contains(':') || first == "localhost";
        if let Some((name, git_ref)) = s.rsplit_once('@') {
            if registry_host {
                return Err(bad());
            }
            let mut parts = name.split('/');
            let (Some(owner), Some(repo)) = (parts.next(), parts.next()) else {
                return Err(bad());
            };
            let path: Vec<&str> = parts.collect();
            let segment = |p: &str| !p.is_empty() && p != "." && p != ".." && !p.contains(['%', '\\', '?', '#', ':']);
            if !segment(owner) || !segment(repo) || git_ref.is_empty() || !path.iter().all(|p| segment(p)) {
                return Err(bad());
            }
            return Ok(Self::GitHub {
                owner: owner.to_owned(),
                repo: repo.to_owned(),
                path: (!path.is_empty()).then(|| path.join("/")),
                git_ref: git_ref.to_owned(),
            });
        }
        if registry_host && s.contains('/') && s.rsplit('/').next().is_some_and(|last| last.contains(':')) {
            return Ok(Self::Oci { reference: s.to_owned(), file: None });
        }
        if !s.contains('/') || !registry_host {
            return Err(format!("`{s}`: add the version, e.g. `{s}@v1`, or use {FORMS}"));
        }
        Err(bad())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forms() {
        assert_eq!(ActionRef::parse("./deploy").unwrap(), ActionRef::Local { path: "deploy".into() });
        assert_eq!(ActionRef::parse("docker://alpine:3").unwrap(), ActionRef::Docker { image: "alpine:3".into() });
        assert_eq!(
            ActionRef::parse("astral-sh/setup-uv@v6").unwrap(),
            ActionRef::GitHub { owner: "astral-sh".into(), repo: "setup-uv".into(), path: None, git_ref: "v6".into() }
        );
        assert_eq!(
            ActionRef::parse("actions/aws/ec2@main").unwrap(),
            ActionRef::GitHub { owner: "actions".into(), repo: "aws".into(), path: Some("ec2".into()), git_ref: "main".into() }
        );
        assert_eq!(
            ActionRef::parse("https://code.example.com/o/r@v1").unwrap(),
            ActionRef::Git { url: "https://code.example.com/o/r".into(), path: None, git_ref: "v1".into() }
        );
        assert_eq!(
            ActionRef::parse("https://code.example.com/g/sub/r//lint/rust@v1").unwrap(),
            ActionRef::Git { url: "https://code.example.com/g/sub/r".into(), path: Some("lint/rust".into()), git_ref: "v1".into() }
        );
        assert!(matches!(ActionRef::parse("registry.gitlab.com/ci/script:1").unwrap(), ActionRef::Oci { .. }));
        assert!(matches!(ActionRef::parse("ghcr.io/o/f@sha256:abc").unwrap(), ActionRef::Oci { .. }));
        assert_eq!(
            ActionRef::parse("registry.example.com/f/tools:1 lint/func.yml").unwrap(),
            ActionRef::Oci { reference: "registry.example.com/f/tools:1".into(), file: Some("lint/func.yml".into()) }
        );
    }

    #[test]
    fn github_script() {
        let is = |s: &str| ActionRef::parse(s).unwrap().is_github_script();
        assert!(is("actions/github-script@v9") && is("https://github.com/actions/github-script@v9"));
        assert!(!is("acme/github-script@v9") && !is("actions/github-script/sub@v9") && !is("./github-script"));
    }

    #[test]
    fn mistakes() {
        assert!(ActionRef::parse("astral-sh/setup-uv").unwrap_err().contains("add the version"));
        assert!(ActionRef::parse("ruff").unwrap_err().contains("add the version"));
        assert!(ActionRef::parse("./../x").is_err());
        assert!(ActionRef::parse(".//etc/x").is_err());
        assert!(ActionRef::parse("./a//b").is_err());
        assert!(ActionRef::parse("./").is_err());
        assert!(ActionRef::parse("./a//").is_err());
        assert_eq!(ActionRef::parse("./a/b/").unwrap(), ActionRef::Local { path: "a/b".into() });
        assert!(ActionRef::parse("o/r/../x@v1").is_err());
        assert!(ActionRef::parse("o/r/./x@v1").is_err());
        assert!(ActionRef::parse("o/%2e%2e@v1").is_err());
        assert!(ActionRef::parse("o/r/%2e%2e/x@v1").is_err());
        assert!(ActionRef::parse("./a/./b").is_err());
        assert!(ActionRef::parse("ghcr.io/o/r@v1").is_err());
        assert!(ActionRef::parse("o/r@").is_err());
        assert!(ActionRef::parse("").is_err());
        for bad in [
            "r.example/f:1 ../x/func.yml",
            "r.example/f:1 /etc/func.yml",
            "r.example/f:1 lint/",
            "r.example/f:1 lint/run.sh",
            "r.example/f:1  func.yml",
            "r.example/f:1 a b.yml",
        ] {
            assert!(ActionRef::parse(bad).unwrap_err().contains("definition file inside it"), "{bad}");
        }
        assert!(ActionRef::parse("./x lint/func.yml").is_err(), "only after an image");
        for bad in [
            "https://code.example.com/r@v1",
            "https://code.example.com/o/r",
            "https://code.example.com/o/r@",
            "https://user:pw@code.example.com/o/r@v1",
            "https://code.example.com/o/r?x=1@v1",
            "https://code.example.com/o/../r@v1",
            "https://code.example.com/o/r//@v1",
            "https://code.example.com/o/r//a/../b@v1",
            "https://code.example.com/o//r//a@v1",
            "ftp://code.example.com/o/r@v1",
            "https://code.example.com/o/%2e%2e/x/r@v1",
            "https://code.example.com/o/r//%2e%2e/b@v1",
            "https://code.example.com/o/./r@v1",
        ] {
            assert!(ActionRef::parse(bad).is_err(), "{bad}");
        }
        assert!(ActionRef::parse("o/r@v1 func.yml").is_err());
    }

    #[test]
    fn shims() {
        assert_eq!(ActionRef::parse("actions/cache/restore@v4").unwrap().shim(), Some("actions/cache/restore"));
        assert_eq!(ActionRef::parse("actions/checkout@main").unwrap().shim(), Some("actions/checkout"));
        assert_eq!(ActionRef::parse("actions/setup-node@v4").unwrap().shim(), None);
        assert_eq!(ActionRef::parse("other/checkout@v4").unwrap().shim(), None);
        assert_eq!(ActionRef::parse("https://code.example.com/actions/checkout@v4").unwrap().shim(), None);
    }
}
