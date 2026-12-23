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

fn bot() -> Identity {
    Identity { name: "Forgust".into(), email: "forgust@localhost".into() }
}

/// main: base + 2 commits; topic: 20 commits on its own file; clash: edits the same line as main.
/// Each format the merge tests run in.
const FORMATS: [ObjectFormat; 2] = [ObjectFormat::Sha1, ObjectFormat::Sha256];

async fn setup(object_format: ObjectFormat) -> (tempfile::TempDir, tempfile::TempDir, LocalStorage) {
    let root = tempfile::tempdir().unwrap();
    let work = tempfile::tempdir().unwrap();
    let st = LocalStorage::new(LocalStorageConfig::new(root.path()));
    st.create_repo(1, CreateRepoOptions { default_branch: "main".into(), ref_format: RefFormat::Files, object_format }).await.unwrap();
    let w = work.path();
    git(w, &["init", "-q", "-b", "main", &format!("--object-format={}", object_format.as_str())]);
    std::fs::write(w.join("shared.txt"), "one\ntwo\nthree\n").unwrap();
    git(w, &["add", "."]);
    git(w, &["commit", "-q", "-m", "base"]);
    git(w, &["checkout", "-q", "-b", "topic"]);
    for i in 0..20 {
        std::fs::write(w.join("topic.txt"), format!("{i}\n").repeat(i + 1)).unwrap();
        git(w, &["add", "."]);
        git(w, &["commit", "-q", "-m", &format!("topic {i}")]);
    }
    git(w, &["checkout", "-q", "-b", "clash", "main"]);
    std::fs::write(w.join("shared.txt"), "one\nTWO (clash)\nthree\n").unwrap();
    git(w, &["commit", "-q", "-am", "clash"]);
    git(w, &["checkout", "-q", "main"]);
    std::fs::write(w.join("shared.txt"), "one\nTWO (main)\nthree\n").unwrap();
    git(w, &["commit", "-q", "-am", "main 1"]);
    std::fs::write(w.join("main.txt"), "m\n").unwrap();
    git(w, &["add", "."]);
    git(w, &["commit", "-q", "-m", "main 2"]);
    git(w, &["push", "-q", st.repo_path(1).to_str().unwrap(), "main", "topic", "clash"]);
    (root, work, st)
}

#[tokio::test]
async fn merge_tree_clean_and_conflicting() {
    for format in FORMATS {
        let (_r, _w, st) = setup(format).await;
        let clean = st.merge_tree(1, "main", "topic", None).await.unwrap();
        assert!(clean.clean());
        let conflict = st.merge_tree(1, "main", "clash", None).await.unwrap();
        assert_eq!(conflict.conflicts, vec!["shared.txt".to_string()]);
    }
}

/// Every entry of a directory gets the commit `git log -1` says, whatever its
/// name; a few asked by name too.
#[tokio::test]
async fn last_commits_are_those_of_git_log() {
    use std::time::Duration;
    for format in FORMATS {
        let (_r, w, st) = setup(format).await;
        let w = w.path();
        std::fs::create_dir_all(w.join("a dir/deeper")).unwrap();
        for (i, f) in ["a dir/é \"x\".txt", "a dir/:(top)*", "a dir/deeper/one", "a dir/tab\there", "top"].iter().enumerate() {
            std::fs::write(w.join(f), "x").unwrap();
            git(w, &["add", "."]);
            git(w, &["commit", "-q", "-m", &format!("file {i}")]);
        }
        git(w, &["push", "-q", st.repo_path(1).to_str().unwrap(), "main"]);
        let head = st.resolve(1, "main").await.unwrap().unwrap();
        for dir in ["", "a dir", "a dir/deeper"] {
            let (found, complete) = st.last_commits(1, &head, dir, &[], Duration::from_secs(30)).await.unwrap();
            assert!(complete);
            for e in st.tree(1, &head, dir).await.unwrap() {
                let log = git(w, &["--literal-pathspecs", "log", "-1", "--format=%H", "main", "--", &e.path]);
                assert_eq!(found.get(&e.path).map(|c| &c.id), Some(&log), "{}", e.path);
            }
        }
        let only = ["a dir/:(top)*".to_string(), "a dir/deeper".to_string(), "a dir/tab\there".to_string()];
        let (found, complete) = st.last_commits(1, &head, "a dir", &only, Duration::from_secs(30)).await.unwrap();
        assert!(complete);
        assert_eq!(only.each_ref().map(|p| found[p].subject.as_str()), ["file 1", "file 2", "file 3"]);
        assert_eq!(found.len(), 3);
    }
}

/// A pushed `.gitattributes` never sets the size of the conflict markers, even
/// where the repository's attributes are read from its HEAD, in a repository
/// made before Forgust saw to it; an administrator's own lines stay.
#[tokio::test]
async fn pushed_attributes_do_not_size_conflict_markers() {
    let (_r, w, st) = setup(ObjectFormat::Sha1).await;
    let (w, repo) = (w.path(), st.repo_path(1));
    std::fs::write(w.join(".gitattributes"), "* conflict-marker-size=20\n").unwrap();
    git(w, &["add", "."]);
    git(w, &["commit", "-q", "-m", "attributes"]);
    git(w, &["push", "-q", repo.to_str().unwrap(), "main"]);
    git(&repo, &["--git-dir=.", "config", "attr.tree", "HEAD"]);
    let attributes = repo.join("info/attributes");
    std::fs::write(&attributes, "*.bin -diff").unwrap();
    for _ in 0..2 {
        let r = st.merge_tree(1, "main", "clash", None).await.unwrap();
        let merged = git(&repo, &["--git-dir=.", "cat-file", "-p", &format!("{}:shared.txt", r.tree)]);
        assert!(merged.contains("\n<<<<<<< main\n"), "{merged}");
    }
    assert_eq!(std::fs::read_to_string(&attributes).unwrap(), "*.bin -diff\n* conflict-marker-size=7\n");
}

#[tokio::test]
async fn merge_commit_and_compare_and_swap() {
    for format in FORMATS {
        let (_r, _w, st) = setup(format).await;
        let main = st.resolve(1, "main").await.unwrap().unwrap();
        let topic = st.resolve(1, "topic").await.unwrap().unwrap();
        let m = st.merge_tree(1, &main, &topic, None).await.unwrap();
        let author = Identity { name: "Olivia".into(), email: "o@example.com".into() };
        let c = st.commit_tree(1, &m.tree, &[main.clone(), topic.clone()], "Merge branch 'topic'", &author, &bot()).await.unwrap();
        let info = st.commit(1, &c).await.unwrap().unwrap();
        assert_eq!(info.parents, vec![main.clone(), topic.clone()]);
        assert_eq!(info.author.name, "Olivia");
        assert_eq!(info.committer.name, "Forgust");

        // CAS: fails when the branch moved, succeeds with the right expectation
        assert!(matches!(st.update_ref(1, "refs/heads/main", &c, Some(&topic)).await, Err(StorageError::RefChanged(_))));
        st.update_ref(1, "refs/heads/main", &c, Some(&main)).await.unwrap();
        assert_eq!(st.resolve(1, "main").await.unwrap().unwrap(), c);
        // "must not exist"
        st.update_ref(1, "refs/keep-around/x", &c, Some(ZERO_OID)).await.unwrap();
        assert!(st.update_ref(1, "refs/keep-around/x", &c, Some(ZERO_OID)).await.is_err());
        assert!(st.update_ref(1, "refs/heads/../x", &c, None).await.is_err());
    }
}

#[tokio::test]
async fn rebase_twenty_commits_without_a_working_copy() {
    for format in FORMATS {
        let (_r, _w, st) = setup(format).await;
        let main = st.resolve(1, "main").await.unwrap().unwrap();
        let base = st.merge_base(1, "main", "topic").await.unwrap().unwrap();
        let replays = replay_rebases();
        let new_tip = st.rebase(1, &main, &base, "refs/heads/topic", &bot()).await.unwrap();
        assert_eq!(replay_rebases(), replays + 1, "git replay should do the work");
        let commits = st.rev_list(1, &main, &new_tip, false).await.unwrap();
        assert_eq!(commits.len(), 20);
        assert!(st.is_ancestor(1, &main, &new_tip).await.unwrap());
        let tip = st.commit(1, &new_tip).await.unwrap().unwrap();
        assert_eq!(tip.subject, "topic 19");
        assert_eq!(tip.author.name, "Ada");
        // the rebased tree has both sides
        assert!(st.blob(1, &new_tip, "main.txt", 100).await.is_ok());
        assert!(st.blob(1, &new_tip, "topic.txt", 100).await.is_ok());
        // nothing left behind
        assert!(st.refs(1, "refs/forgust/").await.unwrap().is_empty());
        assert!(st.refs(1, REBASE_PREFIX).await.unwrap().is_empty());
    }
}

/// A merge status writes the merged tree, which no ref reaches: the full
/// maintenance deletes such objects once they are two weeks old, and keeps
/// newer ones (a merge may be about to give its tree a commit and a ref).
#[tokio::test]
async fn full_maintenance_prunes_old_unreachable_objects() {
    let (_r, _w, st) = setup(ObjectFormat::Sha1).await;
    let repo = st.repo_path(1);
    let has = |oid: &str| {
        Command::new("git")
            .arg("--git-dir")
            .arg(&repo)
            .args(["cat-file", "-e", oid])
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .status()
            .unwrap()
            .success()
    };
    let old = st.merge_tree(1, "main", "topic", None).await.unwrap().tree;
    let loose = repo.join("objects").join(&old[..2]).join(&old[2..]);
    let month_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(30 * 24 * 3600);
    std::fs::File::open(&loose).unwrap().set_modified(month_ago).unwrap();
    let fresh = st.merge_tree(1, "main", "clash", None).await.unwrap().tree;
    assert!(has(&old) && has(&fresh));

    st.maintenance(1, true).await.unwrap();
    assert!(!has(&old), "a month-old unreachable tree is deleted");
    assert!(has(&fresh), "a fresh one stays");
    // what the refs reach is all there
    git(&repo, &["--git-dir=.", "fsck", "--connectivity-only", "--no-progress"]);
    assert!(st.merge_tree(1, "main", "topic", None).await.unwrap().clean());
    assert_eq!(st.rev_list(1, "main", "topic", false).await.unwrap().len(), 20);
}

#[tokio::test]
async fn rebase_reports_conflicts() {
    for format in FORMATS {
        let (_r, _w, st) = setup(format).await;
        let main = st.resolve(1, "main").await.unwrap().unwrap();
        let base = st.merge_base(1, "main", "clash").await.unwrap().unwrap();
        match st.rebase(1, &main, &base, "refs/heads/clash", &bot()).await {
            Err(StorageError::Conflict(paths)) => assert_eq!(paths, vec!["shared.txt".to_string()]),
            other => panic!("expected a conflict, got {other:?}"),
        }
    }
}

#[tokio::test]
async fn tree_with_changes_edits_without_a_working_copy() {
    for format in FORMATS {
        use forgust_storage::FileChange;
        let (_r, _w, st) = setup(format).await;
        let main = st.resolve(1, "main").await.unwrap().unwrap();
        let files = st.list_paths(1, &main, 1000).await.unwrap().0;
        let existing = files.first().unwrap().clone();
        let tree = st
            .tree_with_changes(
                1,
                &main,
                &[
                    FileChange { path: existing.clone(), content: Some(b"rewritten\n".to_vec()) },
                    FileChange { path: "new/dir/file.txt".into(), content: Some(b"new\n".to_vec()) },
                ],
            )
            .await
            .unwrap();
        let c = st.commit_tree(1, &tree, std::slice::from_ref(&main), "edit", &bot(), &bot()).await.unwrap();
        assert_eq!(st.blob(1, &c, &existing, 1 << 20).await.unwrap().data, b"rewritten\n");
        assert_eq!(st.blob(1, &c, "new/dir/file.txt", 1 << 20).await.unwrap().data, b"new\n");
        // a deletion, and the parent is untouched
        let tree = st.tree_with_changes(1, &c, &[FileChange { path: "new/dir/file.txt".into(), content: None }]).await.unwrap();
        let c2 = st.commit_tree(1, &tree, std::slice::from_ref(&c), "rm", &bot(), &bot()).await.unwrap();
        assert!(!st.list_paths(1, &c2, 1000).await.unwrap().0.contains(&"new/dir/file.txt".to_string()));
        assert!(st.list_paths(1, &c, 1000).await.unwrap().0.contains(&"new/dir/file.txt".to_string()));
        // a directory is not a file
        assert!(st.tree_with_changes(1, &c, &[FileChange { path: "new".into(), content: Some(b"x".to_vec()) }]).await.is_err());
        assert!(st.tree_with_changes(1, &c, &[FileChange { path: "../x".into(), content: Some(b"x".to_vec()) }]).await.is_err());
    }
}

#[tokio::test]
async fn ahead_behind_counts_every_branch_against_the_default() {
    let (_root, _work, st) = setup(ObjectFormat::Sha1).await;
    let names = |l: &[&str]| l.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mut v = st.ahead_behind(1, "main", &names(&["topic", "clash", "main"])).await.unwrap();
    v.sort();
    // topic: its 20 commits, without main's 2; clash: its one, without main's 2
    assert_eq!(v, vec![("clash".to_string(), 1, 2), ("main".to_string(), 0, 0), ("topic".to_string(), 20, 2)]);
    // only the branches asked for
    assert_eq!(st.ahead_behind(1, "main", &names(&["topic"])).await.unwrap(), vec![("topic".to_string(), 20, 2)]);
    // a base that does not exist: nothing to compare with
    assert!(st.ahead_behind(1, "no-such-branch", &names(&["topic"])).await.unwrap().is_empty());
}

#[tokio::test]
async fn ahead_behind_skips_odd_names_and_counts_against_the_branch() {
    let (_root, work, st) = setup(ObjectFormat::Sha1).await;
    let w = work.path();
    let bare = st.repo_path(1);
    // a tag named as the base branch, on an older commit, and a branch no revision can name
    git(w, &["tag", "main", "main~2"]);
    git(w, &["push", "-q", bare.to_str().unwrap(), "refs/tags/main", "topic:refs/heads/-wip"]);
    let names = ["-wip", "topic"].map(String::from);
    assert_eq!(st.ahead_behind(1, "main", &names).await.unwrap(), vec![("topic".to_string(), 20, 2)]);
}

struct Stamp;

#[async_trait::async_trait]
impl CommitSigner for Stamp {
    async fn sign(&self, _: &[u8]) -> std::result::Result<String, String> {
        Ok("-----BEGIN SSH SIGNATURE-----\nabc\n-----END SSH SIGNATURE-----\n".into())
    }
}

/// A signed commit is built here, not by `git commit-tree`: but for its signature, it is the same.
#[tokio::test]
async fn a_signed_commit_is_what_git_makes() {
    for format in FORMATS {
        let (r, _w, plain) = setup(format).await;
        let signing = LocalStorage::new(LocalStorageConfig::new(r.path()));
        signing.sign_commits(std::sync::Arc::new(Stamp));
        let dir = plain.repo_path(1);
        let main = plain.resolve(1, "main").await.unwrap().unwrap();
        let topic = plain.resolve(1, "topic").await.unwrap().unwrap();
        let tree = plain.merge_tree(1, "main", "topic", None).await.unwrap().tree;
        let id = |name: &str, email: &str| Identity { name: name.into(), email: email.into() };
        let cases = [
            (vec![main.clone(), topic.clone()], "Merge\n\nbody", bot()),
            (vec![main.clone()], "ends\n\n\n", id(" ,Ada <L>, \"", " <ada@example.com>; ")),
            (vec![main.clone(), main.clone()], "  é ünï", id("Zoë \n O'Neil'", "")),
            (vec![], "", bot()),
        ];
        for (parents, message, author) in cases {
            let mut made = Vec::new();
            for st in [&plain, &signing] {
                let oid = st.commit_tree(1, &tree, &parents, message, &author, &bot()).await.unwrap();
                git(&dir, &["--git-dir=.", "fsck", "--strict", &oid]);
                let raw = Command::new("git").arg("--git-dir").arg(&dir).args(["cat-file", "commit", &oid]).output().unwrap().stdout;
                made.push(String::from_utf8(raw).unwrap());
            }
            let header = if format == ObjectFormat::Sha256 { "gpgsig-sha256" } else { "gpgsig" };
            let signature = format!("{header} -----BEGIN SSH SIGNATURE-----\n abc\n -----END SSH SIGNATURE-----\n");
            assert!(made[1].contains(&signature), "{}", made[1]);
            // the seconds may differ, not the time zone
            let timeless = |c: &str| {
                let mut out = String::new();
                for l in c.replace(&signature, "").split('\n') {
                    let ident = l.starts_with("author ") || l.starts_with("committer ");
                    let mut words: Vec<&str> = l.split(' ').collect();
                    if ident {
                        words.remove(words.len() - 2);
                    }
                    out += &format!("{}\n", words.join(" "));
                }
                out
            };
            assert_eq!(timeless(&made[0]), timeless(&made[1]));
        }
        // what git refuses too
        for (tree, parents, author) in [(&main, vec![], bot()), (&tree, vec![tree.clone()], bot()), (&tree, vec![], id(" <> ", "x"))] {
            for st in [&plain, &signing] {
                assert!(st.commit_tree(1, tree, &parents, "x", &author, &bot()).await.is_err());
            }
        }
    }
}
