//! `uses:` references, checked from the start; running them
//! comes later (`func.yml` actions, then GitHub's).

/// Where an action comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionRef {
    /// `./path`: from the checkout (`action.yml` or `func.yml`).
    Local { path: String },
    /// `docker://image`: a container action.
    Docker { image: String },
    /// `owner/repo@ref` or `owner/repo/path@ref`, from the instance's actions source.
    GitHub { owner: String, repo: String, path: Option<String>, git_ref: String },
    /// `https://host/owner/repo@ref`: a repository on any forge.
    Git { url: String, git_ref: String },
    /// `registry.example.com/path:tag` (or `@sha256:…`): an OCI function,
    /// its `func.yml` or, after a space, another definition in the image
    /// (`… lint/func.yml`).
    Oci { reference: String, file: Option<String> },
}

/// Longest definition path after an image.
const MAX_FILE: usize = 256;

const FORMS: &str = "`owner/repo@ref`, `./path`, `docker://image`, `https://host/owner/repo@ref`, or `registry.host/path:tag`";

impl ActionRef {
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
            if path.is_empty() || path.split('/').any(|seg| seg.is_empty() || seg == "..") {
                return Err(format!("`{s}`: a local action is a folder of the repository, without `..` or empty parts"));
            }
            return Ok(Self::Local { path: path.to_owned() });
        }
        if let Some(image) = s.strip_prefix("docker://") {
            return if image.is_empty() { Err(bad()) } else { Ok(Self::Docker { image: image.to_owned() }) };
        }
        if s.starts_with("https://") || s.starts_with("http://") {
            let (url, git_ref) = s.rsplit_once('@').ok_or_else(|| format!("`{s}`: add the version, e.g. `@v1`"))?;
            if git_ref.is_empty() || url.matches('/').count() < 4 {
                return Err(bad());
            }
            return Ok(Self::Git { url: url.to_owned(), git_ref: git_ref.to_owned() });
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
            if owner.is_empty() || repo.is_empty() || git_ref.is_empty() || path.iter().any(|p| p.is_empty() || *p == "..") {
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
            ActionRef::Git { url: "https://code.example.com/o/r".into(), git_ref: "v1".into() }
        );
        assert!(matches!(ActionRef::parse("registry.gitlab.com/ci/script:1").unwrap(), ActionRef::Oci { .. }));
        assert!(matches!(ActionRef::parse("ghcr.io/o/f@sha256:abc").unwrap(), ActionRef::Oci { .. }));
        assert_eq!(
            ActionRef::parse("registry.example.com/f/tools:1 lint/func.yml").unwrap(),
            ActionRef::Oci { reference: "registry.example.com/f/tools:1".into(), file: Some("lint/func.yml".into()) }
        );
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
        assert!(ActionRef::parse("o/r@v1 func.yml").is_err());
    }
}
