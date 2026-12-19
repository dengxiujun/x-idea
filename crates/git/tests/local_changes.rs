//! End-to-end fixtures for read-only Local Changes status and diff.
//! Every repository is a real temporary repository with isolated Git configuration.
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use x_idea_git::{
    ChangeKind, Diff, DiffBase, DiffLineKind, Error, Head, StatusEntry, StatusGroup,
    StatusSnapshot, diff, diff_with_original, snapshot, status,
};

fn git_command(dir: &Path, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command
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
        .env("GIT_COMMITTER_EMAIL", "test@example.org");
    command
}

fn git_output(dir: &Path, args: &[&str]) -> std::process::Output {
    git_command(dir, args).output().unwrap()
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = git_output(dir, args);
    assert!(
        output.status.success(),
        "{args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn init(dir: &Path) {
    fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "primary"]);
}

fn write(dir: &Path, path: &str, content: impl AsRef<[u8]>) {
    let target = dir.join(path);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(target, content).unwrap();
}

fn commit_all(dir: &Path, message: &str) {
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
}

fn entries_for<'a>(snapshot: &'a StatusSnapshot, path: &str) -> Vec<&'a StatusEntry> {
    snapshot
        .entries
        .iter()
        .filter(|entry| entry.path == Path::new(path))
        .collect()
}

fn texts(result: &Diff) -> Vec<String> {
    match result {
        Diff::Text { hunks, .. } => hunks
            .iter()
            .flat_map(|hunk| hunk.lines.iter().map(|line| line.text.clone()))
            .collect(),
        other => panic!("expected a text diff, got {other:?}"),
    }
}

#[test]
fn staged_and_unstaged_content_of_one_path_yields_two_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");

    write(&repo, "file.txt", "one\ntwo\n");
    git(&repo, &["add", "file.txt"]);
    write(&repo, "file.txt", "one\ntwo\nthree\n");

    // Assert against the real index and worktree content.
    assert_eq!(git(&repo, &["show", "HEAD:file.txt"]), "one\n");
    assert_eq!(git(&repo, &["show", ":file.txt"]), "one\ntwo\n");
    assert_eq!(
        fs::read_to_string(repo.join("file.txt")).unwrap(),
        "one\ntwo\nthree\n"
    );
    assert_eq!(
        git(&repo, &["diff", "--cached", "--name-only"]),
        "file.txt\n"
    );
    assert_eq!(git(&repo, &["diff", "--name-only"]), "file.txt\n");

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "file.txt");
    assert_eq!(entries.len(), 2, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(entries[0].change, ChangeKind::Modified);
    assert_eq!(entries[0].orig_path, None);
    assert_eq!(entries[1].group, StatusGroup::Worktree);
    assert_eq!(entries[1].change, ChangeKind::Modified);
    assert!(entries.iter().all(|entry| !entry.is_submodule));

    let metadata = snapshot(&repo).unwrap();
    assert_eq!(result.id.head, metadata.id.head);
    assert_eq!(result.id.index_fingerprint, metadata.id.index_fingerprint);
    assert_eq!(result.id.refs, metadata.id.refs);
    assert_eq!(result.id.identity, metadata.id.identity);
}

#[test]
fn untracked_file_and_directory_are_reported_without_expansion() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "tracked.txt", "t\n");
    write(&repo, ".gitignore", "ignored.txt\n");
    commit_all(&repo, "initial");

    write(&repo, "untracked.txt", "u\n");
    write(&repo, "ignored.txt", "i\n");
    write(&repo, "newdir/a.txt", "a\n");
    write(&repo, "newdir/nested/b.txt", "b\n");

    let result = status(&repo).unwrap();
    let mut untracked = result
        .entries
        .iter()
        .filter(|entry| entry.group == StatusGroup::Untracked)
        .collect::<Vec<_>>();
    untracked.sort_by(|left, right| left.path.cmp(&right.path));
    let paths = untracked
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    assert_eq!(
        paths,
        vec![PathBuf::from("newdir/"), PathBuf::from("untracked.txt")],
        "{:?}",
        result.entries
    );
    assert!(
        untracked
            .iter()
            .all(|entry| entry.change == ChangeKind::Added && entry.orig_path.is_none())
    );
    // Git reports the directory itself; nothing inside it is listed.
    assert_eq!(
        git(
            &repo,
            &["ls-files", "--others", "--directory", "--exclude-standard"]
        ),
        "newdir/\nuntracked.txt\n"
    );
    assert!(result.entries.iter().all(
        |entry| !entry.path.starts_with("newdir/a") && !entry.path.starts_with("newdir/nested")
    ));
    // Ignored paths are not part of Local Changes.
    assert!(
        entries_for(&result, "ignored.txt").is_empty(),
        "{:?}",
        result.entries
    );
}

#[test]
fn staged_and_unstaged_deletions_are_grouped() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "staged.txt", "one\n");
    write(&repo, "worktree.txt", "two\n");
    write(&repo, "kept.txt", "three\n");
    commit_all(&repo, "initial");

    git(&repo, &["rm", "-q", "staged.txt"]);
    fs::remove_file(repo.join("worktree.txt")).unwrap();

    assert_eq!(
        git(&repo, &["diff", "--cached", "--name-status"]),
        "D\tstaged.txt\n"
    );
    assert_eq!(git(&repo, &["diff", "--name-status"]), "D\tworktree.txt\n");

    let result = status(&repo).unwrap();
    let staged = entries_for(&result, "staged.txt");
    assert_eq!(staged.len(), 1, "{:?}", result.entries);
    assert_eq!(staged[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(staged[0].change, ChangeKind::Deleted);
    let worktree = entries_for(&result, "worktree.txt");
    assert_eq!(worktree.len(), 1, "{:?}", result.entries);
    assert_eq!(worktree[0].group, StatusGroup::Worktree);
    assert_eq!(worktree[0].change, ChangeKind::Deleted);
    assert!(entries_for(&result, "kept.txt").is_empty());
}

#[test]
fn staged_rename_keeps_original_path() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "before.txt", "content\n");
    commit_all(&repo, "initial");

    git(&repo, &["mv", "before.txt", "after.txt"]);
    assert_eq!(git(&repo, &["ls-files", "--", "before.txt"]), "");
    assert_eq!(git(&repo, &["ls-files", "--", "after.txt"]), "after.txt\n");

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "after.txt");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(entries[0].change, ChangeKind::Renamed);
    assert_eq!(
        entries[0].orig_path.as_deref(),
        Some(Path::new("before.txt"))
    );
    assert!(entries_for(&result, "before.txt").is_empty());
}

#[test]
fn merge_conflict_is_grouped_once_and_never_faked_as_text() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "conflict.txt", "base\n");
    commit_all(&repo, "initial");

    git(&repo, &["checkout", "-q", "-b", "other"]);
    write(&repo, "conflict.txt", "other\n");
    commit_all(&repo, "other");
    git(&repo, &["checkout", "-q", "primary"]);
    write(&repo, "conflict.txt", "primary\n");
    commit_all(&repo, "primary");
    let merge = git_output(&repo, &["merge", "other"]);
    assert!(!merge.status.success());

    // The index really holds three stages for the conflicted path.
    assert_eq!(
        git(&repo, &["ls-files", "-u", "--", "conflict.txt"])
            .lines()
            .count(),
        3
    );

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "conflict.txt");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::Conflict);
    assert_eq!(entries[0].change, ChangeKind::Conflict);
    assert!(!entries[0].is_submodule);

    for base in [
        DiffBase::HeadToIndex,
        DiffBase::IndexToWorktree,
        DiffBase::HeadToWorktree,
    ] {
        let result = diff(&repo, base, "conflict.txt").unwrap();
        assert!(
            matches!(&result.result, Diff::Unavailable { reason } if !reason.is_empty()),
            "{base:?}: {:?}",
            result.result
        );
        assert_eq!(result.base, base);
        assert_eq!(result.path, PathBuf::from("conflict.txt"));
    }
}

#[test]
fn unborn_repository_supports_staged_unstaged_and_untracked() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "staged.txt", "one\n");
    git(&repo, &["add", "staged.txt"]);
    write(&repo, "staged.txt", "one\ntwo\n");
    write(&repo, "untracked.txt", "u\n");

    assert!(
        !git_output(&repo, &["rev-parse", "--verify", "HEAD"])
            .status
            .success()
    );

    let result = status(&repo).unwrap();
    assert!(
        matches!(&result.id.head, Head::Unborn { reference } if reference == "refs/heads/primary"),
        "{:?}",
        result.id.head
    );
    let staged = entries_for(&result, "staged.txt");
    assert_eq!(staged.len(), 2, "{:?}", result.entries);
    assert_eq!(staged[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(staged[0].change, ChangeKind::Added);
    assert_eq!(staged[1].group, StatusGroup::Worktree);
    assert_eq!(staged[1].change, ChangeKind::Modified);
    let untracked = entries_for(&result, "untracked.txt");
    assert_eq!(untracked.len(), 1);
    assert_eq!(untracked[0].group, StatusGroup::Untracked);

    // HEAD to index against the empty tree shows the staged content.
    let head_to_index = diff(&repo, DiffBase::HeadToIndex, "staged.txt").unwrap();
    let Diff::Text { hunks, truncated } = &head_to_index.result else {
        panic!("expected text: {:?}", head_to_index.result);
    };
    assert!(!truncated);
    assert_eq!(hunks.len(), 1);
    assert_eq!((hunks[0].old_start, hunks[0].old_lines), (0, 0));
    assert_eq!((hunks[0].new_start, hunks[0].new_lines), (1, 1));
    assert_eq!(hunks[0].lines.len(), 1);
    assert_eq!(hunks[0].lines[0].kind, DiffLineKind::Added);
    assert_eq!(hunks[0].lines[0].old_line, None);
    assert_eq!(hunks[0].lines[0].new_line, Some(1));
    assert_eq!(hunks[0].lines[0].text, "one");

    // index to worktree shows only the unstaged line.
    let index_to_worktree = diff(&repo, DiffBase::IndexToWorktree, "staged.txt").unwrap();
    assert_eq!(texts(&index_to_worktree.result), vec!["one", "two"]);

    // HEAD to worktree uses the empty tree baseline for an unborn branch.
    let head_to_worktree = diff(&repo, DiffBase::HeadToWorktree, "staged.txt").unwrap();
    assert_eq!(texts(&head_to_worktree.result), vec!["one", "two"]);

    let untracked_diff = diff(&repo, DiffBase::HeadToWorktree, "untracked.txt").unwrap();
    assert_eq!(texts(&untracked_diff.result), vec!["u"]);
    // An untracked path has no index or HEAD side to compare against.
    assert_eq!(
        diff(&repo, DiffBase::HeadToIndex, "untracked.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
    assert_eq!(
        diff(&repo, DiffBase::IndexToWorktree, "untracked.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
}

#[test]
fn initial_head_to_worktree_covers_a_staged_change() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");

    write(&repo, "file.txt", "one\ntwo\n");
    git(&repo, &["add", "file.txt"]);

    let status_snapshot = status(&repo).unwrap();
    let staged = entries_for(&status_snapshot, "file.txt");
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].group, StatusGroup::ExternallyStaged);

    let head_to_worktree = diff(&repo, DiffBase::HeadToWorktree, "file.txt").unwrap();
    let head_to_index = diff(&repo, DiffBase::HeadToIndex, "file.txt").unwrap();
    assert_eq!(
        head_to_worktree.result, head_to_index.result,
        "with a clean worktree both baselines carry the staged change"
    );
    assert_eq!(texts(&head_to_worktree.result), vec!["one", "two"]);
    assert_eq!(head_to_worktree.base, DiffBase::HeadToWorktree);
    assert_eq!(head_to_worktree.path, PathBuf::from("file.txt"));
    assert_eq!(
        diff(&repo, DiffBase::IndexToWorktree, "file.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
}

#[test]
fn all_three_baselines_are_distinct_for_one_path() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");

    write(&repo, "file.txt", "two\n");
    git(&repo, &["add", "file.txt"]);
    write(&repo, "file.txt", "three\n");
    assert_eq!(git(&repo, &["show", "HEAD:file.txt"]), "one\n");
    assert_eq!(git(&repo, &["show", ":file.txt"]), "two\n");
    assert_eq!(
        fs::read_to_string(repo.join("file.txt")).unwrap(),
        "three\n"
    );

    let head_to_index = diff(&repo, DiffBase::HeadToIndex, "file.txt").unwrap();
    let index_to_worktree = diff(&repo, DiffBase::IndexToWorktree, "file.txt").unwrap();
    let head_to_worktree = diff(&repo, DiffBase::HeadToWorktree, "file.txt").unwrap();

    assert_eq!(texts(&head_to_index.result), vec!["one", "two"]);
    assert_eq!(texts(&index_to_worktree.result), vec!["two", "three"]);
    assert_eq!(texts(&head_to_worktree.result), vec!["one", "three"]);

    let removed = |result: &Diff| match result {
        Diff::Text { hunks, .. } => hunks[0]
            .lines
            .iter()
            .find(|line| line.kind == DiffLineKind::Removed)
            .map(|line| (line.old_line, line.text.clone())),
        other => panic!("expected text, got {other:?}"),
    };
    assert_eq!(
        removed(&head_to_index.result),
        Some((Some(1), "one".to_owned()))
    );
    assert_eq!(
        removed(&index_to_worktree.result),
        Some((Some(1), "two".to_owned()))
    );
    assert_eq!(
        removed(&head_to_worktree.result),
        Some((Some(1), "one".to_owned()))
    );

    // Each result is bound to repository metadata that still matches the repository.
    for result in [&head_to_index, &index_to_worktree, &head_to_worktree] {
        let metadata = snapshot(&repo).unwrap();
        assert_eq!(result.id.head, metadata.id.head);
        assert_eq!(result.id.index_fingerprint, metadata.id.index_fingerprint);
    }
}

#[test]
fn binary_content_is_reported_as_binary_for_every_baseline() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "bin.dat", [0u8, 1, 2, 3, b'\n']);
    commit_all(&repo, "initial");

    write(&repo, "bin.dat", [0u8, 9, 8, 7, b'\n']);
    git(&repo, &["add", "bin.dat"]);
    write(&repo, "bin.dat", [0u8, 4, 5, 6, b'\n']);

    let result = status(&repo).unwrap();
    assert_eq!(
        entries_for(&result, "bin.dat")
            .iter()
            .map(|entry| (entry.group, entry.change))
            .collect::<Vec<_>>(),
        vec![
            (StatusGroup::ExternallyStaged, ChangeKind::Modified),
            (StatusGroup::Worktree, ChangeKind::Modified),
        ]
    );

    for base in [
        DiffBase::HeadToIndex,
        DiffBase::IndexToWorktree,
        DiffBase::HeadToWorktree,
    ] {
        let result = diff(&repo, base, "bin.dat").unwrap();
        assert_eq!(result.result, Diff::Binary, "{base:?}");
    }
}

#[test]
fn submodule_changes_are_reported_as_structured_submodule() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "top.txt", "top\n");
    commit_all(&repo, "initial");

    let nested = repo.join("sub");
    init(&nested);
    write(&nested, "s.txt", "s1\n");
    commit_all(&nested, "sub initial");
    git(&repo, &["add", "-A"]);
    boot_gitlink(&repo);
    let staged = git(&repo, &["ls-files", "--stage", "--", "sub"]);
    assert!(staged.starts_with("160000"), "{staged}");

    // A new commit inside the submodule is an unstaged parent change.
    write(&nested, "s.txt", "s2\n");
    commit_all(&nested, "sub second");

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "sub");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert!(entries[0].is_submodule);
    assert_eq!(entries[0].change, ChangeKind::Modified);
    assert_eq!(
        diff(&repo, DiffBase::IndexToWorktree, "sub")
            .unwrap()
            .result,
        Diff::Submodule
    );
    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "sub").unwrap().result,
        Diff::Submodule
    );

    // Staging the submodule update moves the entry to the staged group.
    git(&repo, &["add", "sub"]);
    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "sub");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert!(entries[0].is_submodule);
    assert_eq!(entries[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(
        diff(&repo, DiffBase::HeadToIndex, "sub").unwrap().result,
        Diff::Submodule
    );
}

/// Commit the submodule gitlink without relying on `git submodule add`.
fn boot_gitlink(repo: &Path) {
    git(repo, &["commit", "-q", "-m", "add gitlink"]);
}

#[test]
fn untracked_text_is_synthesized_and_untracked_directories_stay_unavailable() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "tracked.txt", "t\n");
    commit_all(&repo, "initial");

    write(&repo, "notes.txt", "alpha\nbeta\n");
    write(&repo, "blob.dat", [0u8, 1, 2]);
    write(&repo, "rawdir/a.txt", "a\n");
    write(&repo, "nodir/empty.txt", "");

    let result = diff(&repo, DiffBase::HeadToWorktree, "notes.txt").unwrap();
    let Diff::Text { hunks, truncated } = &result.result else {
        panic!("expected text: {:?}", result.result);
    };
    assert!(!truncated);
    assert_eq!(hunks.len(), 1);
    assert_eq!(hunks[0].old_start, 0);
    assert_eq!(hunks[0].old_lines, 0);
    assert_eq!(hunks[0].new_start, 1);
    assert_eq!(hunks[0].new_lines, 2);
    assert!(hunks[0].id.starts_with("hunk:0,0,1,2"));
    assert_eq!(
        hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.old_line, line.new_line, line.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Added, None, Some(1), "alpha"),
            (DiffLineKind::Added, None, Some(2), "beta"),
        ]
    );
    // The same result is stable across reads.
    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "notes.txt")
            .unwrap()
            .result,
        result.result
    );

    let directory = diff(&repo, DiffBase::HeadToWorktree, "rawdir").unwrap();
    assert!(
        matches!(&directory.result, Diff::Unavailable { reason } if reason.contains("目录")),
        "{:?}",
        directory.result
    );
    // Git reports the directory itself; its content is not expanded.
    let collapsed = git(&repo, &["ls-files", "--others", "--directory"]);
    assert!(collapsed.contains("rawdir/\n"), "{collapsed}");
    assert!(!collapsed.contains("rawdir/a.txt"), "{collapsed}");
    let untracked = status(&repo).unwrap();
    assert!(
        untracked.entries.iter().any(
            |entry| entry.path == Path::new("rawdir/") && entry.group == StatusGroup::Untracked
        ),
        "{:?}",
        untracked.entries
    );
    assert!(
        untracked
            .entries
            .iter()
            .all(|entry| !entry.path.starts_with("rawdir/a.txt"))
    );

    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "blob.dat")
            .unwrap()
            .result,
        Diff::Binary
    );
    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "nodir/empty.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
}

#[test]
fn crlf_and_missing_final_newline_are_preserved() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    // Keep line endings byte-identical regardless of the host Git defaults.
    git(&repo, &["config", "core.autocrlf", "false"]);
    git(&repo, &["config", "core.safecrlf", "false"]);
    write(&repo, "crlf.txt", "a\r\nb\r\n");
    write(&repo, "nonl.txt", "x");
    commit_all(&repo, "initial");

    write(&repo, "crlf.txt", "a\r\nB\r\n");
    write(&repo, "nonl.txt", "y");

    let crlf = diff(&repo, DiffBase::IndexToWorktree, "crlf.txt").unwrap();
    let Diff::Text { hunks, .. } = &crlf.result else {
        panic!("expected text: {:?}", crlf.result);
    };
    let lines = &hunks[0].lines;
    assert_eq!(lines.len(), 3, "{lines:?}");
    assert_eq!(
        (lines[0].kind, lines[0].text.as_str()),
        (DiffLineKind::Context, "a\r")
    );
    assert_eq!(
        (lines[1].kind, lines[1].old_line, lines[1].text.as_str()),
        (DiffLineKind::Removed, Some(2), "b\r")
    );
    assert_eq!(
        (lines[2].kind, lines[2].new_line, lines[2].text.as_str()),
        (DiffLineKind::Added, Some(2), "B\r")
    );

    let nonl = diff(&repo, DiffBase::IndexToWorktree, "nonl.txt").unwrap();
    let Diff::Text { hunks, .. } = &nonl.result else {
        panic!("expected text: {:?}", nonl.result);
    };
    assert_eq!(
        hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Removed, "x"),
            (DiffLineKind::Meta, "\\ No newline at end of file"),
            (DiffLineKind::Added, "y"),
            (DiffLineKind::Meta, "\\ No newline at end of file"),
        ]
    );
}

#[test]
fn deleted_and_unchanged_paths_are_distinguished() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "gone.txt", "a\nb\n");
    write(&repo, "kept.txt", "k\n");
    commit_all(&repo, "initial");
    fs::remove_file(repo.join("gone.txt")).unwrap();

    let deleted = diff(&repo, DiffBase::IndexToWorktree, "gone.txt").unwrap();
    let Diff::Text { hunks, .. } = &deleted.result else {
        panic!("expected text: {:?}", deleted.result);
    };
    assert_eq!(
        hunks[0]
            .lines
            .iter()
            .map(|line| (line.kind, line.old_line, line.new_line, line.text.as_str()))
            .collect::<Vec<_>>(),
        vec![
            (DiffLineKind::Removed, Some(1), None, "a"),
            (DiffLineKind::Removed, Some(2), None, "b"),
        ]
    );
    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "gone.txt")
            .unwrap()
            .result,
        deleted.result
    );
    assert_eq!(
        diff(&repo, DiffBase::IndexToWorktree, "kept.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
    assert_eq!(
        diff(&repo, DiffBase::HeadToWorktree, "never.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
}

#[test]
fn staged_addition_of_a_new_file_diffs_against_the_head_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "existing.txt", "e\n");
    commit_all(&repo, "initial");

    write(&repo, "added.txt", "new one\nnew two\n");
    git(&repo, &["add", "added.txt"]);
    assert_eq!(git(&repo, &["ls-files", "--", "added.txt"]), "added.txt\n");
    assert_eq!(
        git(
            &repo,
            &["ls-tree", "--name-only", "HEAD", "--", "added.txt"]
        ),
        ""
    );

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "added.txt");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::ExternallyStaged);
    assert_eq!(entries[0].change, ChangeKind::Added);

    for base in [DiffBase::HeadToIndex, DiffBase::HeadToWorktree] {
        let added = diff(&repo, base, "added.txt").unwrap();
        let Diff::Text { hunks, .. } = &added.result else {
            panic!("{base:?}: {:?}", added.result);
        };
        assert_eq!((hunks[0].old_start, hunks[0].old_lines), (0, 0), "{base:?}");
        assert_eq!((hunks[0].new_start, hunks[0].new_lines), (1, 2), "{base:?}");
        assert_eq!(texts(&added.result), vec!["new one", "new two"]);
    }
    assert_eq!(
        diff(&repo, DiffBase::IndexToWorktree, "added.txt")
            .unwrap()
            .result,
        Diff::Empty
    );
}

#[test]
fn configured_external_diff_and_textconv_are_never_used() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, ".gitattributes", "*.txt diff=fake\n");
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");
    git(
        &repo,
        &["config", "diff.external", "/nonexistent-external-diff"],
    );
    git(
        &repo,
        &["config", "diff.fake.textconv", "/nonexistent-textconv"],
    );

    write(&repo, "file.txt", "two\n");

    // Git itself would fail here when it tries to run the configured helpers.
    let changed = diff(&repo, DiffBase::IndexToWorktree, "file.txt").unwrap();
    assert_eq!(texts(&changed.result), vec!["one", "two"]);
}

#[test]
fn option_like_and_spaced_paths_are_never_interpreted_by_git() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "--dash file.txt", "one\n");
    write(&repo, ":colon file.txt", "one\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "initial"]);

    write(&repo, "--dash file.txt", "two\n");
    write(&repo, ":colon file.txt", "two\n");

    let result = status(&repo).unwrap();
    for path in ["--dash file.txt", ":colon file.txt"] {
        let entries = entries_for(&result, path);
        assert_eq!(entries.len(), 1, "{path}: {:?}", result.entries);
        assert_eq!(entries[0].group, StatusGroup::Worktree);
        assert_eq!(entries[0].change, ChangeKind::Modified);
        let changed = diff(&repo, DiffBase::IndexToWorktree, path).unwrap();
        assert_eq!(texts(&changed.result), vec!["one", "two"], "{path}");
        assert_eq!(changed.path, PathBuf::from(path));
    }
}

#[test]
fn non_ascii_paths_round_trip_through_status_and_diff() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "目录/文件 名.txt", "one\n");
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "initial"]);

    write(&repo, "目录/文件 名.txt", "two\n");

    let result = status(&repo).unwrap();
    let entries = entries_for(&result, "目录/文件 名.txt");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::Worktree);
    let changed = diff(&repo, DiffBase::IndexToWorktree, entries[0].path.as_path()).unwrap();
    assert_eq!(texts(&changed.result), vec!["one", "two"]);
}

/// Only Linux filesystems accept file names that are not valid UTF-8.
#[cfg(target_os = "linux")]
#[test]
fn unix_paths_keep_their_raw_bytes() {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt};

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    let raw_name = OsStr::from_bytes(b"raw-\xff-name.txt");
    fs::write(repo.join(raw_name), "one\n").unwrap();
    git(&repo, &["add", "-A"]);
    git(&repo, &["commit", "-q", "-m", "initial"]);

    fs::write(repo.join(raw_name), "two\n").unwrap();

    let result = status(&repo).unwrap();
    let entry = result
        .entries
        .iter()
        .find(|entry| entry.path.as_os_str() == raw_name)
        .unwrap_or_else(|| panic!("no lossless path in {:?}", result.entries));
    assert_eq!(entry.group, StatusGroup::Worktree);
    assert_eq!(entry.change, ChangeKind::Modified);

    let changed = diff(&repo, DiffBase::IndexToWorktree, entry.path.as_path()).unwrap();
    assert_eq!(texts(&changed.result), vec!["one", "two"]);
}

#[test]
fn a_nested_project_root_reports_paths_relative_to_the_worktree_root() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "nested/file.txt", "one\n");
    commit_all(&repo, "initial");
    write(&repo, "nested/file.txt", "two\n");

    let nested = repo.join("nested");
    let result = status(&nested).unwrap();
    assert_eq!(
        result.id.identity.worktree,
        fs::canonicalize(&repo).unwrap()
    );
    let entries = entries_for(&result, "nested/file.txt");
    assert_eq!(entries.len(), 1, "{:?}", result.entries);
    assert_eq!(entries[0].group, StatusGroup::Worktree);

    let changed = diff(&nested, DiffBase::IndexToWorktree, "nested/file.txt").unwrap();
    assert_eq!(texts(&changed.result), vec!["one", "two"]);
}

#[test]
fn outside_a_repository_there_is_no_status_or_diff() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(matches!(status(tmp.path()), Err(Error::NotRepository)));
    assert!(matches!(
        diff(tmp.path(), DiffBase::HeadToWorktree, "file.txt"),
        Err(Error::NotRepository)
    ));
}

#[test]
fn read_only_status_and_diff_leave_index_and_worktree_untouched() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");
    write(&repo, "file.txt", "two\n");
    write(&repo, "new.txt", "untracked\n");

    let index_path = repo.join(".git/index");
    let index_before = fs::read(&index_path).unwrap();
    let worktree_before = fs::read(repo.join("file.txt")).unwrap();
    let untracked_before = fs::read(repo.join("new.txt")).unwrap();

    let current = status(&repo).unwrap();
    assert_eq!(entries_for(&current, "file.txt").len(), 1);
    let staged = diff(&repo, DiffBase::HeadToIndex, "file.txt").unwrap();
    assert!(matches!(staged.result, Diff::Empty));
    let unstaged = diff(&repo, DiffBase::IndexToWorktree, "file.txt").unwrap();
    assert_eq!(texts(&unstaged.result), vec!["one", "two"]);
    let untracked = diff(&repo, DiffBase::HeadToWorktree, "new.txt").unwrap();
    assert_eq!(texts(&untracked.result), vec!["untracked"]);

    assert_eq!(fs::read(&index_path).unwrap(), index_before);
    assert_eq!(fs::read(repo.join("file.txt")).unwrap(), worktree_before);
    assert_eq!(fs::read(repo.join("new.txt")).unwrap(), untracked_before);
}

#[test]
fn oversized_untracked_text_is_truncated_and_reported() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    let content = "line of text\n".repeat(100_000);
    write(&repo, "large.txt", &content);

    let current = status(&repo).unwrap();
    assert_eq!(
        entries_for(&current, "large.txt")[0].group,
        StatusGroup::Untracked
    );
    let changed = diff(&repo, DiffBase::HeadToWorktree, "large.txt").unwrap();
    match changed.result {
        Diff::Text { hunks, truncated } => {
            assert!(truncated);
            assert_eq!(hunks.len(), 1);
            assert!(hunks[0].new_lines > 0);
            assert!(
                hunks[0]
                    .lines
                    .iter()
                    .all(|line| line.kind != DiffLineKind::Meta)
            );
        }
        other => panic!("expected truncated text diff, got {other:?}"),
    }
}

#[cfg(unix)]
#[test]
fn tracked_symlink_target_change_does_not_follow_the_target() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "d1/file.txt", "first directory\n");
    write(&repo, "d2/file.txt", "second directory\n");
    symlink("d1", repo.join("link")).unwrap();
    commit_all(&repo, "initial");

    fs::remove_file(repo.join("link")).unwrap();
    symlink("d2", repo.join("link")).unwrap();

    let current = status(&repo).unwrap();
    let entries = entries_for(&current, "link");
    assert_eq!(entries.len(), 1, "{:?}", current.entries);
    assert_eq!(entries[0].group, StatusGroup::Worktree);
    let changed = diff(&repo, DiffBase::IndexToWorktree, "link").unwrap();
    let lines = texts(&changed.result);
    assert!(lines.iter().any(|line| line == "d1"));
    assert!(lines.iter().any(|line| line == "d2"));
}

#[cfg(unix)]
#[test]
fn mode_only_change_is_structured_unavailable() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "script.sh", "echo hello\n");
    commit_all(&repo, "initial");
    let path = repo.join("script.sh");
    let mut permissions = fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(&path, permissions).unwrap();

    let current = status(&repo).unwrap();
    let entries = entries_for(&current, "script.sh");
    assert_eq!(entries.len(), 1, "{:?}", current.entries);
    assert_eq!(entries[0].group, StatusGroup::Worktree);
    let changed = diff(&repo, DiffBase::IndexToWorktree, "script.sh").unwrap();
    assert!(matches!(changed.result, Diff::Unavailable { .. }));
}

#[test]
fn detached_head_and_linked_worktree_status_and_diff_work() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    let linked = tmp.path().join("linked");
    init(&repo);
    write(&repo, "file.txt", "one\n");
    commit_all(&repo, "initial");
    git(
        &repo,
        &[
            "worktree",
            "add",
            "-b",
            "linked-branch",
            linked.to_str().unwrap(),
        ],
    );
    write(&linked, "file.txt", "linked\n");

    let linked_status = status(&linked).unwrap();
    assert_eq!(entries_for(&linked_status, "file.txt").len(), 1);
    let linked_diff = diff(&linked, DiffBase::IndexToWorktree, "file.txt").unwrap();
    assert_eq!(texts(&linked_diff.result), vec!["one", "linked"]);

    git(&repo, &["checkout", "--detach"]);
    write(&repo, "file.txt", "detached\n");
    let detached_status = status(&repo).unwrap();
    assert_eq!(entries_for(&detached_status, "file.txt").len(), 1);
    let detached_diff = diff(&repo, DiffBase::HeadToWorktree, "file.txt").unwrap();
    assert_eq!(texts(&detached_diff.result), vec!["one", "detached"]);
}

#[cfg(unix)]
#[test]
fn untracked_symlink_diff_shows_the_link_target_not_the_target_contents() {
    use std::os::unix::fs::symlink;

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "target.txt", "secret target content\n");
    write(&repo, "dir/file.txt", "nested target content\n");
    commit_all(&repo, "initial");
    symlink("target.txt", repo.join("link-file")).unwrap();
    symlink("dir", repo.join("link-dir")).unwrap();

    let current = status(&repo).unwrap();
    assert_eq!(
        entries_for(&current, "link-file")[0].group,
        StatusGroup::Untracked
    );
    assert_eq!(
        entries_for(&current, "link-dir")[0].group,
        StatusGroup::Untracked
    );

    let file_link = diff(&repo, DiffBase::HeadToWorktree, "link-file").unwrap();
    let lines = texts(&file_link.result);
    assert!(lines.iter().any(|line| line == "target.txt"), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("secret target content")),
        "{lines:?}"
    );

    let dir_link = diff(&repo, DiffBase::HeadToWorktree, "link-dir").unwrap();
    let lines = texts(&dir_link.result);
    assert!(lines.iter().any(|line| line == "dir"), "{lines:?}");
    assert!(
        !lines
            .iter()
            .any(|line| line.contains("nested target content")),
        "{lines:?}"
    );
}

#[test]
fn staged_rename_diff_uses_both_original_and_new_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init(&repo);
    write(&repo, "before.txt", "one\ntwo\nthree\nfour\n");
    commit_all(&repo, "initial");
    git(&repo, &["mv", "before.txt", "after.txt"]);

    let pure_rename =
        diff_with_original(&repo, DiffBase::HeadToIndex, "after.txt", "before.txt").unwrap();
    assert!(
        matches!(&pure_rename.result, Diff::Unavailable { reason } if reason.contains("重命名")),
        "{:?}",
        pure_rename.result
    );
    assert_eq!(
        pure_rename.orig_path.as_deref(),
        Some(Path::new("before.txt"))
    );

    write(&repo, "after.txt", "one\ntwo\nthree\nchanged\n");
    git(&repo, &["add", "after.txt"]);
    let edited_rename =
        diff_with_original(&repo, DiffBase::HeadToIndex, "after.txt", "before.txt").unwrap();
    let lines = texts(&edited_rename.result);
    assert!(lines.iter().any(|line| line == "four"), "{lines:?}");
    assert!(lines.iter().any(|line| line == "changed"), "{lines:?}");
}
