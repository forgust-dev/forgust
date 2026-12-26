//! What a wheel or a source distribution says it is: by its file name, and by the metadata in it
//! (`METADATA`, `PKG-INFO`: the core metadata specification). Whoever publishes wrote both, so all
//! of it is bounded, and nothing is believed of a file but what the file itself says.

use std::io::Read;
use std::str::FromStr;

use pep440_rs::Version;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::state::AppState;

/// The largest metadata read (a README goes with it).
const MAX_METADATA: u64 = 4 << 20;
/// How much of a source distribution is unpacked to find its metadata, which may come last.
const MAX_UNPACKED: u64 = 2 << 30;
/// The largest record of a tar that says something of its next file (a long name).
const MAX_RECORD: u64 = 64 << 10;
/// The longest file name, package name and version taken.
const MAX_FILE_NAME: usize = 255;
const MAX_WORD: usize = 200;
/// How much is kept of what a page shows: the items of a list, the characters of a text.
const MAX_ITEMS: usize = 300;
const MAX_TEXT: usize = 2000;

/// A name as Python's tools compare them (PEP 503): lower case, each run of `-`, `_`, `.` one `-`.
pub fn normalized(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if matches!(c, '-' | '_' | '.') {
            if !out.ends_with('-') {
                out.push('-');
            }
        } else {
            out.push(c.to_ascii_lowercase());
        }
    }
    out
}

/// Whether a package may have that name (PEP 508).
fn valid_name(name: &str) -> bool {
    let end = |c: Option<char>| c.is_some_and(|c| c.is_ascii_alphanumeric());
    name.len() <= MAX_WORD
        && end(name.chars().next())
        && end(name.chars().next_back())
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// A version, as PEP 440 reads it.
pub fn version(v: &str) -> Option<Version> {
    (v.len() <= MAX_WORD).then(|| Version::from_str(v).ok()).flatten()
}

/// What two spellings of one version share: `1.0` and `1.0.0` are the same.
pub fn version_key(v: &Version) -> String {
    let release = v.release();
    let kept = release.iter().rposition(|n| *n != 0).map_or(1, |i| i + 1);
    v.clone().with_release(&release[..kept]).to_string()
}

/// Of a package's versions, the one an install picks: the newest that is not yanked, a
/// pre-release only where there is nothing else.
pub fn latest<'a, T>(versions: impl IntoIterator<Item = &'a T>, of: impl Fn(&T) -> (&str, bool)) -> Option<&'a T> {
    versions.into_iter().max_by_key(|v| {
        let (text, yanked) = of(v);
        let parsed = version(text);
        (!yanked, parsed.as_ref().is_some_and(|p| !p.any_prerelease()), parsed)
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Wheel,
    Source,
}

/// What a file's name says.
#[derive(Debug, PartialEq)]
pub struct FileName {
    pub kind: Kind,
    /// Normalized.
    pub package: String,
    pub version: Version,
}

/// Read a file name; what is wrong with it otherwise.
pub fn file_name(name: &str) -> Result<FileName, String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "-_.+!".contains(c);
    if name.len() > MAX_FILE_NAME || name.starts_with('.') || !name.chars().all(plain) {
        return Err("the file name has characters no wheel or source distribution has, or too many".into());
    }
    let (kind, package, v) = if let Some(stem) = name.strip_suffix(".whl") {
        let parts: Vec<&str> = stem.split('-').collect();
        // name-version[-build]-python-abi-platform
        if !matches!(parts.len(), 5 | 6) || parts.iter().any(|p| p.is_empty()) {
            return Err(format!("`{name}` is not a wheel's file name (name-version-python-abi-platform.whl)"));
        }
        (Kind::Wheel, parts[0], parts[1])
    } else if let Some(stem) = name.strip_suffix(".tar.gz") {
        let (package, v) =
            stem.rsplit_once('-').ok_or_else(|| format!("`{name}` is not a source distribution's file name (name-version.tar.gz)"))?;
        (Kind::Source, package, v)
    } else {
        return Err("only wheels (.whl) and source distributions (.tar.gz) are accepted".into());
    };
    if !valid_name(package) {
        return Err(format!("`{package}` is not a package name"));
    }
    let version = version(v).ok_or_else(|| format!("`{v}` is not a version (PEP 440)"))?;
    Ok(FileName { kind, package: normalized(package), version })
}

/// A link a package gives (`Homepage`, `Source`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, ToSchema)]
pub struct PackageUrl {
    pub label: String,
    pub url: String,
}

/// What a Python package says of itself.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, ToSchema)]
#[serde(default)]
pub struct PythonMetadata {
    pub summary: Option<String>,
    /// The Python versions it runs on (`>=3.10`).
    pub requires_python: Option<String>,
    pub license: Option<String>,
    pub author: Option<String>,
    pub keywords: Vec<String>,
    /// The packages it depends on (`httpx>=0.27; extra == "http"`).
    pub requires: Vec<String>,
    /// Its optional sets of dependencies (`http`).
    pub extras: Vec<String>,
    pub urls: Vec<PackageUrl>,
}

/// The core metadata of a file.
#[derive(Debug, PartialEq)]
pub struct Core {
    /// As it writes it.
    pub name: String,
    pub version: Version,
    pub about: PythonMetadata,
    pub readme: Option<String>,
    pub readme_type: Option<String>,
}

fn cut(s: &str) -> String {
    s.chars().take(MAX_TEXT).collect()
}

/// Read a `METADATA` or a `PKG-INFO`: headers as an email's, then the README.
pub fn core(raw: &[u8]) -> Result<Core, String> {
    // the database takes no NUL
    let text = String::from_utf8_lossy(raw).replace('\0', "").replace("\r\n", "\n");
    let (head, body) = text.split_once("\n\n").unwrap_or((&text, ""));
    let mut fields: Vec<(String, String)> = Vec::new();
    for line in head.lines() {
        if line.starts_with([' ', '\t']) {
            // a long value goes on; the README of an old one is written so, each line behind a bar
            if let Some((_, value)) = fields.last_mut() {
                value.push('\n');
                value.push_str(line.strip_prefix("       |").or_else(|| line.strip_prefix("        ")).unwrap_or(line.trim_start()));
            }
        } else if let Some((name, value)) = line.split_once(':') {
            fields.push((name.trim().to_ascii_lowercase(), value.trim().to_string()));
        }
    }
    let all = |name: &str| {
        fields.iter().filter(|(n, v)| n == name && !v.is_empty() && v != "UNKNOWN").map(|(_, v)| v.as_str()).collect::<Vec<_>>()
    };
    let one = |name: &str| all(name).first().copied();
    let list = |name: &str| all(name).into_iter().take(MAX_ITEMS).map(cut).collect::<Vec<_>>();

    let name = one("name").ok_or("its metadata has no name")?;
    if !valid_name(name) {
        return Err(format!("`{}` is not a package name", cut(name)));
    }
    let v = one("version").ok_or("its metadata has no version")?;
    let version = version(v).ok_or_else(|| format!("`{}` is not a version (PEP 440)", cut(v)))?;

    let web = |url: &str| url.starts_with("https://") || url.starts_with("http://");
    let mut urls: Vec<PackageUrl> = Vec::new();
    if let Some(url) = one("home-page").filter(|u| web(u)) {
        urls.push(PackageUrl { label: "Homepage".into(), url: cut(url) });
    }
    for entry in all("project-url").into_iter().take(MAX_ITEMS) {
        if let Some((label, url)) = entry.split_once(',') {
            let (label, url) = (cut(label.trim()), cut(url.trim()));
            if web(&url) && !urls.iter().any(|u| u.url == url) {
                urls.push(PackageUrl { label, url });
            }
        }
    }
    let author = one("author").map(str::to_string).or_else(|| {
        // "Ada <ada@example.org>": the name, never the address
        let named = one("author-email")?.split_once('<')?.0.trim().trim_matches('"').to_string();
        (!named.is_empty()).then_some(named)
    });
    let keywords = one("keywords").unwrap_or_default();
    let keywords = keywords.split(if keywords.contains(',') { ',' } else { ' ' }).map(str::trim).filter(|k| !k.is_empty());
    let about = PythonMetadata {
        summary: one("summary").map(|s| cut(&s.replace('\n', " "))),
        requires_python: one("requires-python").map(cut),
        // some write the whole text there: its first line names it
        license: one("license-expression").or_else(|| one("license")).and_then(|l| l.lines().next()).map(cut),
        author: author.map(|a| cut(&a)),
        keywords: keywords.take(MAX_ITEMS).map(cut).collect(),
        requires: list("requires-dist"),
        extras: list("provides-extra"),
        urls,
    };
    let readme = Some(body).filter(|b| !b.trim().is_empty()).or_else(|| one("description")).map(str::to_string);
    Ok(Core { name: name.into(), version, about, readme, readme_type: one("description-content-type").map(cut) })
}

/// The metadata file of the wheel or the source distribution at `key`; what is wrong otherwise.
pub async fn read(state: &AppState, key: &str, size: u64, kind: Kind, package: &str) -> anyhow::Result<Result<Vec<u8>, String>> {
    match kind {
        Kind::Wheel => wheel(state, key, size, package).await,
        Kind::Source => source(state, key).await,
    }
}

/// Whether the store failed, not the file read from it: ours to repair, and to log.
fn of_the_store(e: &(dyn std::error::Error + 'static)) -> bool {
    e.is::<object_store::Error>()
        // what an io::Error was made of is not its source
        || e.downcast_ref::<std::io::Error>().and_then(|e| e.get_ref()).is_some_and(|e| of_the_store(e))
        || e.source().is_some_and(of_the_store)
}

/// What is wrong with the file, in words; an error when it is the store that failed.
fn unreadable(what: &str, e: anyhow::Error) -> anyhow::Result<Result<Vec<u8>, String>> {
    if of_the_store(e.as_ref()) { Err(e) } else { Ok(Err(format!("the {what} cannot be read: {e}"))) }
}

async fn wheel(state: &AppState, key: &str, size: u64, package: &str) -> anyhow::Result<Result<Vec<u8>, String>> {
    use futures::TryStreamExt;
    let (entries, more) = match crate::ci::archive::entries(state, key).await {
        Ok(found) => found,
        Err(e) => return unreadable("wheel", e),
    };
    if more {
        return Ok(Err(format!("the wheel holds more than {} files", crate::ci::archive::MAX_ENTRIES)));
    }
    let mut found = entries.iter().filter(|e| {
        e.name
            .strip_suffix(".dist-info/METADATA")
            .and_then(|dir| dir.split('-').next())
            .is_some_and(|name| !name.contains('/') && normalized(name) == package)
    });
    // one alone: with two, an installer may read the other
    let (Some(entry), None) = (found.next(), found.next()) else {
        return Ok(Err("the wheel needs one METADATA, in the .dist-info folder of its package".into()));
    };
    if entry.size > MAX_METADATA {
        return Ok(Err(format!("the wheel's METADATA is over {} MB", MAX_METADATA >> 20)));
    }
    // past the end of the file, the store would be the one to refuse
    if entry.offset.checked_add(entry.compressed).is_none_or(|end| end > size) {
        return Ok(Err("the wheel is damaged".into()));
    }
    let read =
        async { crate::ci::archive::open(state, key, entry).await?.map_ok(|b| b.to_vec()).try_concat().await.map_err(anyhow::Error::from) };
    match read.await {
        Ok(raw) if raw.len() as u64 == entry.size => Ok(Ok(raw)),
        Ok(_) => Ok(Err("the wheel is damaged".into())),
        Err(e) => unreadable("wheel", e),
    }
}

async fn source(state: &AppState, key: &str) -> anyhow::Result<Result<Vec<u8>, String>> {
    let Some((_, stream)) = state.blobs.get(key).await? else { anyhow::bail!("the file just stored is gone") };
    let bridge = tokio_util::io::SyncIoBridge::new(tokio_util::io::StreamReader::new(stream));
    match tokio::task::spawn_blocking(move || pkg_info(bridge)).await? {
        Ok(found) => Ok(found),
        Err(e) => unreadable("source distribution", e.into()),
    }
}

/// The `PKG-INFO` of a source distribution: in its one folder, not one of a folder below.
fn pkg_info(gz: impl Read) -> std::io::Result<Result<Vec<u8>, String>> {
    let unpacked = flate2::read::MultiGzDecoder::new(std::io::BufReader::new(gz)).take(MAX_UNPACKED);
    let mut tar = tar::Archive::new(unpacked);
    // the name a record gives the next file, when it is too long for its header
    let mut long: Option<Vec<u8>> = None;
    // raw: the records too, which tar would otherwise read whole, however large they say they are
    for entry in tar.entries()?.raw(true) {
        let mut entry = entry?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_longname() || kind.is_gnu_longlink() || kind.is_pax_local_extensions() {
            if entry.size() > MAX_RECORD {
                return Ok(Err("a name in the source distribution is too long".into()));
            }
            let mut record = Vec::new();
            entry.read_to_end(&mut record)?;
            if kind.is_gnu_longname() {
                record.truncate(record.iter().position(|b| *b == 0).unwrap_or(record.len()));
                long = Some(record);
            } else if kind.is_pax_local_extensions() {
                let path = tar::PaxExtensions::new(&record).flatten().find(|e| e.key_bytes() == b"path").map(|e| e.value_bytes().to_vec());
                long = path.or(long);
            }
            continue;
        }
        let path = long.take().unwrap_or_else(|| entry.path_bytes().into_owned());
        let path = path.strip_prefix(b"./").unwrap_or(&path);
        let wanted = path.strip_suffix(b"/PKG-INFO").is_some_and(|dir| !dir.is_empty() && !dir.contains(&b'/'));
        if !wanted || !kind.is_file() {
            continue;
        }
        if entry.size() > MAX_METADATA {
            return Ok(Err(format!("the source distribution's PKG-INFO is over {} MB", MAX_METADATA >> 20)));
        }
        let mut raw = Vec::new();
        entry.read_to_end(&mut raw)?;
        return Ok(Ok(raw));
    }
    Ok(Err("the source distribution has no PKG-INFO in its folder".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A source distribution of these entries: their type, name and content.
    fn sdist(entries: &[(tar::EntryType, &str, &[u8])]) -> Vec<u8> {
        let mut tar = tar::Builder::new(flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()));
        for (kind, name, data) in entries {
            let mut h = tar::Header::new_gnu();
            h.set_entry_type(*kind);
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            // writes a long name's own record
            tar.append_data(&mut h, name, *data).unwrap();
        }
        tar.into_inner().unwrap().finish().unwrap()
    }

    #[test]
    fn metadata_of_a_source_distribution() {
        use tar::EntryType as T;
        let read = |entries: &[(T, &str, &[u8])]| pkg_info(&sdist(entries)[..]).unwrap();
        let below = (T::Regular, "tool-1.0/tool.egg-info/PKG-INFO", &b"below"[..]);
        assert_eq!(read(&[below, (T::Regular, "tool-1.0/PKG-INFO", b"it")]).unwrap(), b"it");
        assert!(read(&[below]).is_err() && read(&[(T::Regular, "PKG-INFO", b"it")]).is_err());
        // a name too long for its header, in a record of its own or in a pax one
        let folder = format!("{}-1.0/PKG-INFO", "long".repeat(40));
        assert_eq!(read(&[(T::Regular, &folder, b"it")]).unwrap(), b"it");
        let line = format!(" path={folder}\n");
        let pax = format!("{}{line}", line.len() + 3);
        assert_eq!(read(&[(T::XHeader, "pax", pax.as_bytes()), (T::Regular, "cut", b"it")]).unwrap(), b"it");
        // a record as large as it likes is not read
        for kind in [T::GNULongName, T::GNULongLink, T::XHeader] {
            let why = read(&[(kind, "x", &vec![0; MAX_RECORD as usize + 1])]).unwrap_err();
            assert!(why.contains("too long"), "{why}");
        }
        assert!(pkg_info(&b"not a gzip"[..]).is_err());
    }

    #[test]
    fn a_failure_of_the_store() {
        let failed = || object_store::Error::Generic { store: "S3", source: "503".into() };
        let through = std::io::Error::other(std::io::Error::other(failed()));
        assert!(unreadable("wheel", failed().into()).is_err());
        assert!(unreadable("wheel", through.into()).is_err());
        assert!(unreadable("wheel", std::io::Error::other("corrupt deflate stream").into()).unwrap().is_err());
    }

    #[test]
    fn names() {
        assert_eq!(normalized("typing_extensions"), "typing-extensions");
        assert_eq!(normalized("Zope.Interface"), "zope-interface");
        assert_eq!(normalized("a-_.b"), "a-b");
        assert!(valid_name("a") && valid_name("zope.interface"));
        assert!(!valid_name("") && !valid_name("-a") && !valid_name("a_") && !valid_name("a b") && !valid_name("é"));
    }

    #[test]
    fn versions() {
        let key = |v: &str| version_key(&version(v).unwrap());
        assert_eq!(key("1.0"), key("1.0.0"));
        assert_eq!(key("v1.0-RC1"), "1rc1");
        assert_eq!(key("0.0"), "0");
        assert_ne!(key("1.10"), key("1.1"));
        assert_ne!(key("1.0"), key("1.0+local"));
        assert!(version("latest").is_none());

        let pick = |all: &[(&str, bool)]| latest(all, |v| (v.0, v.1)).map(|v| v.0.to_string());
        assert_eq!(pick(&[("1.9", false), ("1.10", false), ("2.0rc1", false)]).as_deref(), Some("1.10"));
        assert_eq!(pick(&[("1.9", false), ("1.10", true)]).as_deref(), Some("1.9"), "yanked");
        assert_eq!(pick(&[("1.0a1", false), ("1.0.dev3", false)]).as_deref(), Some("1.0a1"), "nothing but pre-releases");
        assert_eq!(pick(&[]), None);
    }

    #[test]
    fn file_names() {
        let read = |n: &str| file_name(n).map(|f| (f.kind, f.package, f.version.to_string()));
        assert_eq!(read("My_Tool-1.0-py3-none-any.whl").unwrap(), (Kind::Wheel, "my-tool".into(), "1.0".into()));
        assert_eq!(read("tool-1.0-2-cp312-cp312-manylinux_2_17_x86_64.whl").unwrap().2, "1.0", "a build number");
        assert_eq!(read("tool-2!1.0+cu118-py3-none-any.whl").unwrap().2, "2!1.0+cu118");
        assert_eq!(read("my-old-tool-1.0.tar.gz").unwrap(), (Kind::Source, "my-old-tool".into(), "1.0".into()));
        for bad in [
            "tool-1.0.zip",
            "tool-1.0.exe",
            "tool.whl",
            "tool.tar.gz",
            "../tool-1.0.tar.gz",
            "tool-x-py3-none-any.whl",
            "a b-1.0.tar.gz",
            ".whl",
        ] {
            assert!(read(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn metadata() {
        let c = core(
            b"Metadata-Version: 2.4\r\nName: My_Tool\r\nVersion: 1.0\r\nSummary: Does things\r\nAuthor-email: Ada <ada@example.org>\r\n\
              License: MIT License\r\n        \r\n        Copyright\r\nKeywords: a,b c\r\nRequires-Python: >=3.10\r\n\
              Requires-Dist: httpx>=0.27; extra == \"http\"\r\nProvides-Extra: http\r\nProject-URL: Source, https://example.org/src\r\n\
              Project-URL: Bad, javascript:alert(1)\r\nDescription-Content-Type: text/markdown\r\n\r\n# Hello\r\n\r\nName: other\r\n",
        )
        .unwrap();
        assert_eq!((c.name.as_str(), c.version.to_string().as_str()), ("My_Tool", "1.0"));
        assert_eq!(c.about.author.as_deref(), Some("Ada"));
        assert_eq!(c.about.license.as_deref(), Some("MIT License"));
        assert_eq!(c.about.keywords, ["a", "b c"]);
        assert_eq!(c.about.requires, ["httpx>=0.27; extra == \"http\""]);
        assert_eq!(c.about.urls, [PackageUrl { label: "Source".into(), url: "https://example.org/src".into() }]);
        assert_eq!(c.readme.as_deref(), Some("# Hello\n\nName: other\n"));
        assert_eq!(c.readme_type.as_deref(), Some("text/markdown"));

        // the README of an old one, in a header
        let old = core(b"Name: t\nVersion: 1\nDescription: One\n        Two\nLicense: UNKNOWN\n").unwrap();
        assert_eq!((old.readme.as_deref(), old.about.license), (Some("One\nTwo"), None));
        assert!(core(b"Name: t\n").is_err());
        assert!(core(b"Name: a/b\nVersion: 1\n").is_err());
    }
}
