use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use tempfile::tempdir;
use x_idea_git::{
    ChangeKind, Diff, Error, LogDateFilter, LogQuery, LogRefKind, LogRefScope, commit_branches,
    commit_details, commit_file_diff, compute_commit_graph, log_page, log_refs,
};

fn run_git(repo: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_AUTHOR_NAME", "Alice Dev")
        .env("GIT_AUTHOR_EMAIL", "alice@example.org")
        .env("GIT_COMMITTER_NAME", "Alice Dev")
        .env("GIT_COMMITTER_EMAIL", "alice@example.org")
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

fn run_git_as(repo: &Path, name: &str, email: &str, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .env("GIT_AUTHOR_NAME", name)
        .env("GIT_AUTHOR_EMAIL", email)
        .env("GIT_COMMITTER_NAME", name)
        .env("GIT_COMMITTER_EMAIL", email)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_owned()
}

#[test]
fn non_repository_and_unborn_repository_are_handled_cleanly() {
    let non_repo = tempdir().unwrap();
    assert!(matches!(
        log_refs(non_repo.path()),
        Err(Error::NotRepository)
    ));
    assert!(matches!(
        log_page(non_repo.path(), &LogQuery::default(), None),
        Err(Error::NotRepository)
    ));

    let unborn = tempdir().unwrap();
    run_git(unborn.path(), &["init", "-b", "main"]);
    let refs = log_refs(unborn.path()).unwrap();
    assert!(refs.local.is_empty());
    let page = log_page(unborn.path(), &LogQuery::default(), None).unwrap();
    assert!(page.commits.is_empty());
    assert!(!page.has_more);
    assert!(page.next_cursor.is_none());
}

#[test]
fn refs_pagination_cursor_invalidation_and_graph_stability() {
    let temp = tempdir().unwrap();
    let repo = temp.path();
    run_git(repo, &["init", "-b", "main"]);

    fs::write(repo.join("a.txt"), "one\n").unwrap();
    run_git(repo, &["add", "a.txt"]);
    run_git(repo, &["commit", "-m", "initial commit"]);

    run_git(repo, &["checkout", "-b", "feature/ui"]);
    fs::write(repo.join("ui.txt"), "button\n").unwrap();
    run_git(repo, &["add", "ui.txt"]);
    run_git(repo, &["commit", "-m", "add ui button"]);

    run_git(repo, &["checkout", "main"]);
    fs::write(repo.join("core.txt"), "engine\n").unwrap();
    run_git(repo, &["add", "core.txt"]);
    run_git(repo, &["commit", "-m", "add core engine"]);

    run_git(repo, &["merge", "--no-ff", "feature/ui", "-m", "merge ui"]);
    run_git(repo, &["tag", "v1.0"]);

    let refs = log_refs(repo).unwrap();
    assert_eq!(refs.local.len(), 2);
    assert!(refs.local[0].is_current);
    assert_eq!(refs.local[0].display_name, "main");
    assert_eq!(refs.tags.len(), 1);
    assert_eq!(refs.tags[0].display_name, "v1.0");
    assert_eq!(refs.tags[0].kind, LogRefKind::Tag);

    // Page 1 (2 commits) + Page 2 (2 commits)
    let query = LogQuery {
        limit: 2,
        ..LogQuery::default()
    };
    let page1 = log_page(repo, &query, None).unwrap();
    assert_eq!(page1.commits.len(), 2);
    assert!(page1.has_more);
    assert!(page1.commits[0].is_merge());
    let cursor1 = page1.next_cursor.as_ref().expect("expected cursor");

    let page2 = log_page(repo, &query, Some(cursor1)).unwrap();
    assert_eq!(page2.commits.len(), 2);
    assert!(!page2.has_more);

    // Graph lanes computed for page1 prefix must stay identical when page2 is appended.
    let graph_p1 = compute_commit_graph(&page1.commits);
    let mut combined = page1.commits.clone();
    combined.extend(page2.commits.clone());
    let graph_all = compute_commit_graph(&combined);
    assert_eq!(graph_all.len(), 4);
    assert_eq!(graph_p1[0], graph_all[0]);
    assert_eq!(graph_p1[1], graph_all[1]);
    assert!(graph_all[0].outgoing_edges.len() == 2);

    // Mutating refs invalidates the existing cursor instead of mixing graphs.
    fs::write(repo.join("extra.txt"), "more\n").unwrap();
    run_git(repo, &["add", "extra.txt"]);
    run_git(repo, &["commit", "-m", "post-cursor commit"]);
    assert!(matches!(
        log_page(repo, &query, Some(cursor1)),
        Err(Error::StaleSnapshot)
    ));
}

#[test]
fn filters_cover_text_case_regex_oid_author_branch_date_and_path() {
    let temp = tempdir().unwrap();
    let repo = temp.path();
    run_git(repo, &["init", "-b", "main"]);

    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/Main.java"), "class Main {}\n").unwrap();
    run_git_as(repo, "Alice Dev", "alice@example.org", &["add", "."]);
    run_git_as(
        repo,
        "Alice Dev",
        "alice@example.org",
        &["commit", "-m", "feat: Alpha init"],
    );
    let first_oid = run_git(repo, &["rev-parse", "HEAD"]);

    run_git(repo, &["checkout", "-b", "dev"]);
    fs::create_dir_all(repo.join("docs")).unwrap();
    fs::write(repo.join("docs/guide.md"), "# Guide\n").unwrap();
    run_git_as(repo, "Bob Ops", "bob@example.org", &["add", "."]);
    run_git_as(
        repo,
        "Bob Ops",
        "bob@example.org",
        &["commit", "-m", "docs: beta-42 guide"],
    );

    // Case-insensitive vs case-sensitive search
    let ci = log_page(
        repo,
        &LogQuery {
            text: Some("alpha".into()),
            case_sensitive: false,
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(ci.commits.len(), 1);
    let cs = log_page(
        repo,
        &LogQuery {
            text: Some("alpha".into()),
            case_sensitive: true,
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert!(cs.commits.is_empty());

    // Regex search
    let regex = log_page(
        repo,
        &LogQuery {
            text: Some("beta-[0-9]+".into()),
            regex: true,
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(regex.commits.len(), 1);
    assert_eq!(regex.commits[0].subject, "docs: beta-42 guide");

    // Direct OID prefix search
    let by_oid = log_page(
        repo,
        &LogQuery {
            text: Some(first_oid[..7].to_owned()),
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(by_oid.commits.len(), 1);
    assert_eq!(by_oid.commits[0].oid, first_oid);

    // Author filter
    let by_author = log_page(
        repo,
        &LogQuery {
            author: Some("bob".into()),
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(by_author.commits.len(), 1);
    assert_eq!(by_author.commits[0].author_name, "Bob Ops");

    // Path filter
    let by_path = log_page(
        repo,
        &LogQuery {
            path: Some("docs".into()),
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(by_path.commits.len(), 1);
    assert_eq!(by_path.commits[0].subject, "docs: beta-42 guide");

    // Branch scope filter
    let main_only = log_page(
        repo,
        &LogQuery {
            scope: LogRefScope::Ref("refs/heads/main".into()),
            date: LogDateFilter::Last7Days,
            ..LogQuery::default()
        },
        None,
    )
    .unwrap();
    assert_eq!(main_only.commits.len(), 1);
    assert_eq!(main_only.commits[0].oid, first_oid);
}

#[test]
fn commit_details_branches_and_file_diff_handle_root_rename_and_binary() {
    let temp = tempdir().unwrap();
    let repo = temp.path();
    run_git(repo, &["init", "-b", "main"]);

    fs::write(repo.join("old.txt"), "hello\nworld\n").unwrap();
    fs::write(repo.join("bin.dat"), [0u8, 1, 2, 0, 255]).unwrap();
    run_git(repo, &["add", "."]);
    run_git(repo, &["commit", "-m", "root title\n\ndetailed body line"]);
    let root_oid = run_git(repo, &["rev-parse", "HEAD"]);

    run_git(repo, &["mv", "old.txt", "new.txt"]);
    fs::write(repo.join("new.txt"), "hello\nrust\n").unwrap();
    run_git(repo, &["add", "."]);
    run_git(repo, &["commit", "-m", "rename and edit"]);
    let second_oid = run_git(repo, &["rev-parse", "HEAD"]);

    let root_details = commit_details(repo, &root_oid).unwrap();
    assert_eq!(root_details.subject, "root title");
    assert_eq!(root_details.body, "detailed body line");
    assert!(root_details.parents.is_empty());
    assert_eq!(root_details.changed_files.len(), 2);

    let root_text_diff =
        commit_file_diff(repo, &root_oid, None, Path::new("old.txt"), None).unwrap();
    assert!(matches!(root_text_diff.result, Diff::Text { .. }));
    let root_bin_diff =
        commit_file_diff(repo, &root_oid, None, Path::new("bin.dat"), None).unwrap();
    assert!(matches!(root_bin_diff.result, Diff::Binary));

    let second_details = commit_details(repo, &second_oid).unwrap();
    assert_eq!(second_details.parents, vec![root_oid.clone()]);
    assert_eq!(second_details.changed_files.len(), 1);
    let renamed = &second_details.changed_files[0];
    assert_eq!(renamed.change, ChangeKind::Renamed);
    assert_eq!(renamed.path, PathBuf::from("new.txt"));
    assert_eq!(renamed.orig_path, Some(PathBuf::from("old.txt")));

    let rename_diff = commit_file_diff(
        repo,
        &second_oid,
        Some(&root_oid),
        &renamed.path,
        renamed.orig_path.as_deref(),
    )
    .unwrap();
    match rename_diff.result {
        Diff::Text { hunks, .. } => {
            assert!(!hunks.is_empty());
            assert!(hunks[0].lines.iter().any(|l| l.text == "rust"));
        }
        other => panic!("expected text diff for rename, got {other:?}"),
    }

    let branches = commit_branches(repo, &root_oid).unwrap();
    assert_eq!(branches, vec!["main".to_owned()]);
}

#[test]
fn shallow_clone_reports_is_shallow() {
    let origin = tempdir().unwrap();
    run_git(origin.path(), &["init", "-b", "main"]);
    fs::write(origin.path().join("f.txt"), "1\n").unwrap();
    run_git(origin.path(), &["add", "."]);
    run_git(origin.path(), &["commit", "-m", "c1"]);
    fs::write(origin.path().join("f.txt"), "2\n").unwrap();
    run_git(origin.path(), &["add", "."]);
    run_git(origin.path(), &["commit", "-m", "c2"]);

    let shallow_parent = tempdir().unwrap();
    let shallow_dir = shallow_parent.path().join("clone");
    let origin_url = format!("file://{}", origin.path().display());
    let output = Command::new("git")
        .args([
            "clone",
            "--depth=1",
            &origin_url,
            &shallow_dir.to_string_lossy(),
        ])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let page = log_page(&shallow_dir, &LogQuery::default(), None).unwrap();
    assert!(page.is_shallow);
    assert_eq!(page.commits.len(), 1);
}
