use std::path::Path;
use std::process::Command;

use forgust_storage::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .current_dir(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "Ada")
        .env("GIT_AUTHOR_EMAIL", "ada@example.com")
        .env("GIT_COMMITTER_NAME", "Ada")
        .env("GIT_COMMITTER_EMAIL", "ada@example.com")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("HOME", dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// Build a small history in a work tree and push it into the stored repo.
fn seed(storage: &LocalStorage, repo: i64, work: &Path, object: ObjectFormat) -> (String, String) {
    git(work, &["init", "-q", "-b", "main", &format!("--object-format={}", object.as_str())]);
    std::fs::create_dir_all(work.join("src")).unwrap();
    std::fs::write(work.join("README.md"), "# Hello\n").unwrap();
    std::fs::write(work.join("src/lib.rs"), "fn a() {}\nfn b() {}\n").unwrap();
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "first"]);
    let first = git(work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("src/lib.rs"), "fn a() {}\nfn B() {}\nfn c() {}\n").unwrap();
    git(work, &["mv", "README.md", "README"]);
    git(work, &["add", "."]);
    git(work, &["commit", "-q", "-m", "second", "-m", "body text"]);
    let second = git(work, &["rev-parse", "HEAD"]);
    let path = storage.repo_path(repo);
    git(work, &["push", "-q", path.to_str().unwrap(), "main", "main:refs/heads/feature"]);
    git(work, &["tag", "-a", "v1", "-m", "release", &first]);
    git(work, &["push", "-q", path.to_str().unwrap(), "v1"]);
    (first, second)
}

async fn exercise(format: RefFormat, object: ObjectFormat) {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(LocalStorageConfig::new(root.path()));
    let repo = 42;
    storage
        .create_repo(repo, CreateRepoOptions { default_branch: "main".into(), ref_format: format, object_format: object })
        .await
        .unwrap();
    assert!(storage.is_empty(repo).await.unwrap());
    assert_eq!(storage.ref_format(repo).await.unwrap(), format);
    let (first, second) = seed(&storage, repo, work.path(), object);
    assert_eq!(ObjectFormat::of_oid(&first), Some(object));

    assert!(!storage.is_empty(repo).await.unwrap());
    assert_eq!(storage.default_branch(repo).await.unwrap().as_deref(), Some("main"));
    assert_eq!(storage.resolve(repo, "main").await.unwrap().as_deref(), Some(second.as_str()));
    assert_eq!(storage.resolve(repo, "v1").await.unwrap().as_deref(), Some(first.as_str()));
    assert_eq!(storage.resolve(repo, "nope").await.unwrap(), None);

    let tree = storage.tree(repo, "main", "").await.unwrap();
    let names: Vec<_> = tree.iter().map(|e| (e.name.as_str(), e.kind)).collect();
    assert_eq!(names, vec![("src", EntryKind::Tree), ("README", EntryKind::Blob)]);
    let sub = storage.tree(repo, &second, "src").await.unwrap();
    assert_eq!(sub[0].path, "src/lib.rs");
    assert_eq!(ObjectFormat::of_oid(&sub[0].id), Some(object), "raw tree ids are read whole");

    let blob = storage.blob(repo, "main", "src/lib.rs", 1 << 20).await.unwrap();
    assert_eq!(blob.data, b"fn a() {}\nfn B() {}\nfn c() {}\n");
    let small = storage.blob(repo, "main", "src/lib.rs", 4).await.unwrap();
    assert!(small.truncated);
    assert_eq!(small.size, 30);
    assert!(matches!(storage.blob(repo, "main", "missing", 10).await, Err(StorageError::PathNotFound(_))));

    let log = storage.log(repo, "main", None, 0, 10).await.unwrap();
    assert_eq!(log.len(), 2);
    assert_eq!(log[0].subject, "second");
    assert_eq!(log[0].body, "body text");
    assert_eq!(log[0].parents, vec![first.clone()]);
    let log_path = storage.log(repo, "main", Some("src/lib.rs"), 0, 10).await.unwrap();
    assert_eq!(log_path.len(), 2);

    let diff = storage.diff(repo, Some(&first), &second, DiffOptions::default()).await.unwrap();
    assert_eq!(diff.total_files, 2);
    let lib = diff.files.iter().find(|f| f.new_path == "src/lib.rs").unwrap();
    assert_eq!((lib.additions, lib.deletions), (2, 1));
    let renamed = diff.files.iter().find(|f| f.new_path == "README").unwrap();
    assert_eq!(renamed.status, "renamed");
    let root_diff = storage.diff(repo, None, &first, DiffOptions::default()).await.unwrap();
    assert_eq!(root_diff.total_files, 2);
    assert!(root_diff.files.iter().all(|f| f.status == "added"));

    let blame = storage.blame(repo, "main", "src/lib.rs").await.unwrap();
    let total: usize = blame.iter().map(|h| h.lines.len()).sum();
    assert_eq!(total, 3);
    assert_eq!(blame[0].commit.id, first);
    assert_eq!(blame[0].commit.subject, "first");
    assert_eq!(blame[1].commit.id, second);

    let (blobs, cut) = storage.tree_blobs(repo, &second, 100).await.unwrap();
    assert!(!cut);
    let listed: Vec<_> = blobs.iter().map(|b| (b.path.as_str(), b.mode, b.size)).collect();
    assert_eq!(listed, vec![("README", 0o100644, 8), ("src/lib.rs", 0o100644, 30)]);
    assert_eq!(storage.tree_blobs(repo, &second, 1).await.unwrap(), (blobs[..1].to_vec(), true));

    let changes = storage.changed_blobs(repo, &first, &second).await.unwrap();
    assert_eq!(
        changes,
        vec![
            BlobChange { path: "README".into(), mode: 0o100644, oid: Some(blobs[0].oid.clone()) },
            BlobChange { path: "README.md".into(), mode: 0, oid: None },
            BlobChange { path: "src/lib.rs".into(), mode: 0o100644, oid: Some(blobs[1].oid.clone()) },
        ]
    );
    assert!(storage.changed_blobs(repo, &second, &second).await.unwrap().is_empty());

    let asked = vec![blobs[1].oid.clone(), object.null_oid().to_string(), second.clone(), blobs[0].oid.clone()];
    let read = storage.blobs_by_id(repo, &asked, 12).await.unwrap();
    assert_eq!(read[0], Some((30, b"fn a() {}\nfn".to_vec())));
    // missing, then a commit: neither is a blob
    assert_eq!((&read[1], &read[2]), (&None, &None));
    assert_eq!(read[3], Some((8, b"# Hello\n".to_vec())));
    assert!(matches!(storage.blobs_by_id(repo, &["main".to_string()], 12).await, Err(StorageError::Invalid(_))));

    // whole or cut short, each its own; a tree, a blob and what is not there are no commit
    let asked = [second[..8].to_string(), blobs[0].oid.clone(), "0123abc".into(), "f".repeat(64), first.clone()];
    let named = storage.commits_named(repo, &asked).await.unwrap();
    assert_eq!(named.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), [&second, &first]);
    assert_eq!(named[1].subject, "first");
    assert!(storage.commits_named(repo, &["0123abc".to_string()]).await.unwrap().is_empty());
    assert!(storage.commits_named(repo, &[]).await.unwrap().is_empty());
    for not_a_sha in ["main", "--all", "e37a08", "e37a083f\n--all"] {
        let refused = storage.commits_named(repo, &[not_a_sha.to_string()]).await;
        assert!(matches!(refused, Err(StorageError::Invalid(_))), "{not_a_sha}");
    }

    let refs = storage.refs(repo, "refs/heads/").await.unwrap();
    assert_eq!(refs.len(), 2);
    let tags = storage.refs(repo, "refs/tags/").await.unwrap();
    assert_eq!(tags[0].peeled.as_deref(), Some(first.as_str()));
    assert_eq!(tags[0].commit.as_ref().unwrap().subject, "first");

    // compare-and-swap: the 40-zero ZERO_OID means "must not exist" in either format
    storage.update_ref(repo, "refs/heads/cas", &first, Some(ZERO_OID)).await.unwrap();
    assert!(matches!(storage.update_ref(repo, "refs/heads/cas", &second, Some(ZERO_OID)).await, Err(StorageError::RefChanged(_))));
    storage.update_ref(repo, "refs/heads/cas", &second, Some(&first)).await.unwrap();
    let delete = RefChange { name: "refs/heads/cas".into(), new: None, old: Some(second.clone()) };
    storage.transact_refs(repo, &[delete]).await.unwrap();
    let create = RefChange { name: "refs/heads/cas".into(), new: Some(first.clone()), old: Some(ZERO_OID.into()) };
    storage.transact_refs(repo, &[create]).await.unwrap();
    storage.delete_ref(repo, "refs/heads/cas", Some(&first)).await.unwrap();

    // a file and a folder of the same name, either way round
    for (existing, name) in [("refs/heads/dir", "refs/heads/dir/a"), ("refs/tags/it's/a", "refs/tags/it's")] {
        storage.update_ref(repo, existing, &first, Some(ZERO_OID)).await.unwrap();
        for old in [Some(ZERO_OID), None] {
            let refused = storage.update_ref(repo, name, &first, old).await;
            assert!(matches!(&refused, Err(StorageError::RefInTheWay { existing: e, .. }) if e == existing), "{refused:?}");
        }
        storage.delete_ref(repo, existing, Some(&first)).await.unwrap();
    }

    // git reads what `git describe` prints as a commit, under refs/heads/ too: a full name is that ref
    let described = format!("main-1-g{}", &first[..7]);
    assert_eq!(storage.resolve(repo, &described).await.unwrap().as_deref(), Some(first.as_str()));
    let full = format!("refs/heads/{described}");
    for rev in [full.clone(), format!("{full}^{{commit}}")] {
        assert_eq!(storage.resolve(repo, &rev).await.unwrap(), None, "{rev}");
    }
    storage.update_ref(repo, &full, &second, Some(ZERO_OID)).await.unwrap();
    assert_eq!(storage.resolve(repo, &full).await.unwrap().as_deref(), Some(second.as_str()));
    storage.delete_ref(repo, &full, Some(&second)).await.unwrap();

    assert!(storage.is_ancestor(repo, &first, &second).await.unwrap());
    assert!(!storage.is_ancestor(repo, &second, &first).await.unwrap());

    let mut archive = storage.archive(repo, "main", ArchiveFormat::TarGz, "proj-main").await.unwrap();
    let mut bytes = Vec::new();
    tokio::io::AsyncReadExt::read_to_end(&mut archive.stdout, &mut bytes).await.unwrap();
    assert!(archive.wait().await.unwrap().success());
    assert_eq!(&bytes[..2], &[0x1f, 0x8b]);

    storage.maintenance(repo, true).await.unwrap();
    assert_eq!(storage.resolve(repo, "main").await.unwrap().as_deref(), Some(second.as_str()));

    let bundle = root.path().join("b.bundle");
    assert!(storage.bundle_create(repo, &bundle).await.unwrap());
    let opts = CreateRepoOptions { default_branch: "main".into(), ref_format: format, object_format: object };
    storage.restore_from_bundle(7, Some(&bundle), opts).await.unwrap();
    assert_eq!(storage.resolve(7, "main").await.unwrap().as_deref(), Some(second.as_str()));
    assert_eq!(storage.refs(7, "refs/").await.unwrap().len(), 3);
    // restored in its own format: its raw trees read whole
    let restored = storage.tree(7, &second, "src").await.unwrap();
    assert_eq!(ObjectFormat::of_oid(&restored[0].id), Some(object), "restored in its format");

    storage.delete_repo(repo).await.unwrap();
    assert!(!storage.repo_exists(repo).await.unwrap());
}

#[tokio::test]
async fn files_backend_uses_gitoxide() {
    exercise(RefFormat::Files, ObjectFormat::Sha1).await;
}

#[tokio::test]
async fn reftable_backend_uses_git_processes() {
    exercise(RefFormat::Reftable, ObjectFormat::Sha1).await;
}

#[tokio::test]
async fn sha256_repo_uses_git_processes() {
    exercise(RefFormat::Files, ObjectFormat::Sha256).await;
}

#[tokio::test]
async fn sha256_reftable_repo() {
    exercise(RefFormat::Reftable, ObjectFormat::Sha256).await;
}

#[tokio::test]
async fn empty_repo_bundle_is_skipped() {
    let root = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(LocalStorageConfig::new(root.path()));
    storage.create_repo(1, CreateRepoOptions { default_branch: "main".into(), ..Default::default() }).await.unwrap();
    assert!(!storage.bundle_create(1, &root.path().join("x.bundle")).await.unwrap());
}
