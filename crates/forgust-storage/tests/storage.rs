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

/// main: init, b first, direct b, the merge of feat (feat: one, feat: deep), last b.
async fn with_a_merge(format: RefFormat, object: ObjectFormat) -> (tempfile::TempDir, LocalStorage) {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(LocalStorageConfig::new(root.path()));
    storage.create_repo(1, CreateRepoOptions { default_branch: "main".into(), ref_format: format, object_format: object }).await.unwrap();
    let w = work.path();
    git(w, &["init", "-q", "-b", "main", &format!("--object-format={}", object.as_str())]);
    let commit = |file: &str, message: &[&str]| {
        let path = w.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, message.join(" ")).unwrap();
        git(w, &["add", "."]);
        let words: Vec<&str> = message.iter().flat_map(|m| ["-m", m]).collect();
        git(w, &[&["commit", "-q"], words.as_slice()].concat());
    };
    commit("a/one", &["init"]);
    commit("b/x", &["b first"]);
    git(w, &["checkout", "-q", "-b", "feat"]);
    commit("a/one", &["feat: one"]);
    commit("a/[deep]/x", &["feat: deep"]);
    git(w, &["tag", "beside"]);
    git(w, &["checkout", "-q", "main"]);
    commit("b/x", &["direct b", "Signs the Webhooks."]);
    git(w, &["tag", "-a", "v1", "-m", "one"]);
    git(w, &["merge", "-q", "--no-ff", "feat", "-m", "Merge branch 'feat'", "-m", "Add webhook things"]);
    git(w, &["tag", "v2/rc"]);
    commit("b/x", &["last b"]);
    git(w, &["push", "-q", storage.repo_path(1).to_str().unwrap(), "main", "feat", "--tags"]);
    (root, storage)
}

#[tokio::test]
async fn a_branch_s_own_line_of_commits() {
    own_line_of_commits(RefFormat::Files, ObjectFormat::Sha1).await;
}

#[tokio::test]
async fn a_branch_s_own_line_of_commits_as_git_3_makes_repositories() {
    own_line_of_commits(RefFormat::Reftable, ObjectFormat::Sha256).await;
}

async fn own_line_of_commits(format: RefFormat, object: ObjectFormat) {
    let (_root, st) = with_a_merge(format, object).await;
    let long = std::time::Duration::from_secs(60);
    let subjects = |p: &TrunkPage| p.commits.iter().map(|c| c.subject.clone()).collect::<Vec<_>>();
    let filter = |only: &[&str], except: &[&str], words: Option<&str>| TrunkFilter {
        only: only.iter().map(|s| s.to_string()).collect(),
        except: except.iter().map(|s| s.to_string()).collect(),
        words: words.map(str::to_string),
    };
    let all = TrunkFilter::default();

    // a merge is one commit; a page says where the next starts
    let first = st.trunk(1, "main", &all, 3, long).await.unwrap();
    assert_eq!(subjects(&first), ["last b", "Merge branch 'feat'", "direct b"]);
    let second = st.trunk(1, first.next.as_deref().unwrap(), &all, 3, long).await.unwrap();
    assert_eq!((subjects(&second), second.next.as_deref()), (vec!["b first".to_string(), "init".to_string()], None));
    let whole = st.trunk(1, "main", &all, 5, long).await.unwrap();
    assert_eq!((whole.commits.len(), whole.next.as_deref()), (5, None), "exactly a page: nothing follows");
    let merge = whole.commits[1].clone();
    assert_eq!(merge.parents.len(), 2);

    // by folder: what a merge brought counts as its change; a folder of the block left out; a name with a bracket
    let a = st.trunk(1, "main", &filter(&["a"], &[], None), 10, long).await.unwrap();
    assert_eq!((subjects(&a), a.next.as_deref()), (vec!["Merge branch 'feat'".to_string(), "init".to_string()], None));
    for (only, except, found) in [
        (&["a/[deep]"][..], &[][..], &["Merge branch 'feat'"][..]),
        (&["a"], &["a/one"], &["Merge branch 'feat'"]),
        (&[], &["b"], &["Merge branch 'feat'", "init"]),
        (&["b", "a/[deep]"], &[], &["last b", "Merge branch 'feat'", "direct b", "b first"]),
        (&["nowhere"], &[], &[]),
    ] {
        assert_eq!(subjects(&st.trunk(1, "main", &filter(only, except, None), 10, long).await.unwrap()), found, "{only:?} but {except:?}");
    }

    // by words, whatever their case, in the whole message; then going on from what was not given
    let words = st.trunk(1, "main", &filter(&[], &[], Some("WEBHOOK")), 1, long).await.unwrap();
    assert_eq!(subjects(&words), ["Merge branch 'feat'"]);
    let rest = st.trunk(1, words.next.as_deref().unwrap(), &filter(&[], &[], Some("WEBHOOK")), 1, long).await.unwrap();
    assert_eq!((subjects(&rest), rest.next.as_deref()), (vec!["direct b".to_string()], None));
    let both = st.trunk(1, "main", &filter(&["a"], &[], Some("webhook")), 10, long).await.unwrap();
    assert_eq!(subjects(&both), ["Merge branch 'feat'"]);
    assert!(subjects(&st.trunk(1, "main", &filter(&[], &[], Some("web.*")), 10, long).await.unwrap()).is_empty(), "words, not a pattern");

    // the ids alone, and those another revision does not have
    let ids = st.trunk_ids(1, "main", None, &all, 100).await.unwrap();
    assert_eq!(ids, whole.commits.iter().map(|c| c.id.clone()).collect::<Vec<_>>());
    assert_eq!(st.trunk_ids(1, "main", Some("v1"), &all, 100).await.unwrap(), ids[..2]);
    assert_eq!(st.trunk_ids(1, "main", Some("v1"), &filter(&["a"], &[], None), 100).await.unwrap(), ids[1..2]);
    assert_eq!(st.trunk_ids(1, "main", Some("beside"), &all, 100).await.unwrap(), ids[..3], "a commit beside the branch");

    // tags: on these commits, and among these those the branch has
    assert_eq!(st.tags_on(1, &ids).await.unwrap(), [("v1".to_string(), ids[2].clone()), ("v2/rc".to_string(), ids[1].clone())]);
    assert!(st.tags_on(1, &[]).await.unwrap().is_empty());
    let asked: Vec<String> = ["v1", "v2", "beside", "gone"].map(String::from).to_vec();
    let held = st.tags_in(1, Some(&ids[2]), &asked).await.unwrap();
    assert_eq!(held, [("v1".to_string(), ids[2].clone())], "`v2` is no tag, `v2/rc` was not asked for");
    let beside = st.resolve(1, "beside").await.unwrap().unwrap();
    let there = st.tags_in(1, None, &asked).await.unwrap();
    assert_eq!(there, [("beside".to_string(), beside.clone()), ("v1".to_string(), ids[2].clone())]);

    // which have a commit: itself, what came after it, what a merge brought; not one git does not have
    let among = [ids[0].clone(), ids[2].clone(), ids[3].clone(), beside.clone(), "f".repeat(ids[0].len())];
    let has = async |commit: &String| st.having(1, commit, &among).await.unwrap();
    assert_eq!(has(&ids[2]).await, [ids[0].clone(), ids[2].clone()]);
    assert_eq!(has(&ids[3]).await, [ids[0].clone(), ids[2].clone(), ids[3].clone(), beside.clone()]);
    assert_eq!(has(&beside).await, [ids[0].clone(), beside.clone()]);
    assert!(st.having(1, &ids[0], &[]).await.unwrap().is_empty());
    assert!(matches!(st.having(1, "main", &among).await, Err(StorageError::Invalid(_))));
    // the other way round: which of them one has; and which are on its own line, what it merged left out
    let had = async |rev: &str| st.had_by(1, rev, &among).await.unwrap();
    assert_eq!(had("main").await, among[..4]);
    assert_eq!(had(&ids[2]).await, [ids[2].clone(), ids[3].clone()]);
    assert_eq!(had("beside").await, [ids[3].clone(), beside.clone()]);
    assert!(st.had_by(1, "main", &[]).await.unwrap().is_empty());
    let on = async |heads: &[&String]| {
        let heads: Vec<String> = heads.iter().map(|h| h.to_string()).collect();
        st.on_lines(1, &heads, &among).await.unwrap()
    };
    assert_eq!(on(&[&ids[0]]).await, [ids[0].clone(), ids[2].clone(), ids[3].clone()]);
    assert_eq!(on(&[&ids[2], &beside]).await, [ids[2].clone(), ids[3].clone(), beside.clone()]);
    assert!(on(&[]).await.is_empty());

    // the files each changed, a merge's as one change
    let files = st.files_changed(1, &[ids[1].clone(), ids[4].clone(), ids[0].clone()]).await.unwrap();
    let paths = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let expected = [(&ids[1], paths(&["a/[deep]/x", "a/one"])), (&ids[4], paths(&["a/one"])), (&ids[0], paths(&["b/x"]))];
    assert_eq!(files, expected.map(|(id, p)| (id.clone(), p)));
    // one that is not there takes nothing from the others
    let unknown = "f".repeat(ids[0].len());
    assert_eq!(st.files_changed(1, &[unknown.clone(), ids[0].clone()]).await.unwrap(), files[2..]);
    assert!(st.files_changed(1, &[unknown]).await.unwrap().is_empty());

    for bad in ["../x", "", "/a"] {
        let refused = st.trunk(1, "main", &filter(&[bad], &[], None), 10, long).await;
        assert!(matches!(refused, Err(StorageError::Invalid(_))), "{bad:?}");
    }
    assert!(matches!(st.trunk(1, "--all", &all, 10, long).await, Err(StorageError::Invalid(_))));
    assert!(matches!(st.tags_on(1, &["main".to_string()]).await, Err(StorageError::Invalid(_))));
}

/// A search that stops for lack of time says where: going on finds each match once.
#[tokio::test]
async fn a_search_goes_on_where_it_stopped() {
    use std::io::Write;
    let root = tempfile::tempdir().unwrap();
    let storage = LocalStorage::new(LocalStorageConfig::new(root.path()));
    storage.create_repo(1, CreateRepoOptions { default_branch: "main".into(), ..Default::default() }).await.unwrap();
    // 1200 commits, every hundredth with the word
    let mut import = Command::new("git")
        .args(["--git-dir", storage.repo_path(1).to_str().unwrap(), "fast-import", "--quiet"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut stream = String::new();
    for i in 1..=1200 {
        let message = if i % 100 == 0 { format!("needle {i}") } else { format!("hay {i}") };
        stream += &format!("commit refs/heads/main\ncommitter A <a@example.com> {i} +0000\ndata {}\n{message}\n", message.len());
    }
    import.stdin.take().unwrap().write_all(stream.as_bytes()).unwrap();
    assert!(import.wait().unwrap().success());
    let filter = TrunkFilter { words: Some("needle".into()), ..Default::default() };
    let (mut from, mut found, mut pages) = (Some("main".to_string()), Vec::new(), 0);
    while let Some(at) = from {
        let page = storage.trunk(1, &at, &filter, 100, std::time::Duration::ZERO).await.unwrap();
        found.extend(page.commits.iter().map(|c| c.subject.clone()));
        from = page.next;
        pages += 1;
    }
    assert_eq!(found, (1..=12).rev().map(|i| format!("needle {}", i * 100)).collect::<Vec<_>>());
    assert_eq!(pages, 3, "a stretch of 500 commits each time");
}
