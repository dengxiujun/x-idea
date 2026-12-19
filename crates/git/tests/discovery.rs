use std::{path::Path, process::Command};
use x_idea_git::{Error, ExcludeOutcome, Head, branch, ensure_project_settings_excluded, snapshot};
fn git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(["-C"])
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.org")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.org")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}
#[test]
fn discovery_and_worktrees() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir(&repo).unwrap();
    assert!(matches!(snapshot(tmp.path()), Err(Error::NotRepository)));
    git(&repo, &["init", "-b", "primary"]);
    let unborn = snapshot(&repo).unwrap();
    assert!(
        matches!(unborn.id.head, Head::Unborn { ref reference } if reference == "refs/heads/primary")
    );
    assert_eq!(branch(&repo).unwrap(), None);
    std::fs::write(repo.join("file"), "one").unwrap();
    git(&repo, &["add", "file"]);
    let indexed = snapshot(&repo).unwrap();
    assert_ne!(unborn.id.index_fingerprint, indexed.id.index_fingerprint);
    std::fs::write(repo.join("file"), "two").unwrap();
    git(&repo, &["add", "file"]);
    assert_ne!(
        indexed.id.index_fingerprint,
        snapshot(&repo).unwrap().id.index_fingerprint
    );
    git(&repo, &["commit", "-m", "initial"]);
    assert_eq!(branch(&repo).unwrap().as_deref(), Some("primary"));
    let nested = repo.join("src");
    std::fs::create_dir(&nested).unwrap();
    assert_eq!(
        snapshot(&nested).unwrap().id.identity,
        snapshot(&repo).unwrap().id.identity
    );
    assert_ne!(
        snapshot(&repo).unwrap().id.read_epoch,
        snapshot(&repo).unwrap().id.read_epoch
    );
    let worktree = tmp.path().join("linked");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "linked",
            worktree.to_str().unwrap(),
        ],
    );
    let main = snapshot(&repo).unwrap();
    let linked = snapshot(&worktree).unwrap();
    assert_eq!(main.id.identity.common_dir, linked.id.identity.common_dir);
    assert_ne!(main.id.identity.git_dir, linked.id.identity.git_dir);
    assert_ne!(main.id.identity.worktree, linked.id.identity.worktree);
    assert_ne!(main.id.head, linked.id.head);
    assert_eq!(
        ensure_project_settings_excluded(&worktree).unwrap(),
        ExcludeOutcome::Added
    );
    assert_eq!(
        ensure_project_settings_excluded(&repo).unwrap(),
        ExcludeOutcome::AlreadyPresent
    );
    assert!(
        std::fs::read_to_string(repo.join(".git/info/exclude"))
            .unwrap()
            .contains(".x-idea/")
    );
    std::fs::write(worktree.join("second"), "two").unwrap();
    git(&worktree, &["add", "second"]);
    assert_ne!(
        linked.id.index_fingerprint,
        snapshot(&worktree).unwrap().id.index_fingerprint
    );
    git(&repo, &["tag", "v1"]);
    assert!(
        snapshot(&worktree)
            .unwrap()
            .id
            .refs
            .iter()
            .any(|r| r.name == "refs/tags/v1")
    );
    git(&repo, &["checkout", "--detach"]);
    assert!(matches!(
        snapshot(&repo).unwrap().id.head,
        Head::Detached { .. }
    ));
    assert_eq!(branch(&repo).unwrap(), None);
}

#[test]
fn damaged_git_marker_is_not_reported_as_a_non_repository() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join(".git"), "gitdir: /does-not-exist\n").unwrap();
    assert!(matches!(snapshot(&project), Err(Error::Git(_))));
}

#[cfg(target_os = "linux")]
#[test]
fn non_utf8_project_path_is_not_converted_to_lossy_text() {
    use std::os::unix::ffi::OsStringExt;
    let tmp = tempfile::tempdir().unwrap();
    let name = std::ffi::OsString::from_vec(b"repo-\xff".to_vec());
    let repo = tmp.path().join(name);
    std::fs::create_dir(&repo).unwrap();
    git(&repo, &["init", "-b", "initial"]);
    let snapshot = snapshot(&repo).unwrap();
    assert_eq!(
        snapshot.id.identity.worktree,
        std::fs::canonicalize(&repo).unwrap()
    );
    assert!(matches!(snapshot.id.head, Head::Unborn { .. }));
}
