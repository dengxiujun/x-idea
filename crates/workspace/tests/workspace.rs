use std::fs;
use tempfile::tempdir;
use x_idea_workspace::{
    FilterRule, MAX_PREVIEW_BYTES, NodeKind, NormalizedPath, PreviewContent,
    PreviewUnavailableReason, Project, ProjectError, RECENT_PROJECTS_LIMIT, RecentProjects,
    RecentProjectsStore, RecoveryReason, RuleAction, RulePattern, SettingsStore, ThemePreference,
    WorkspaceSettings, load_preview,
};

#[test]
fn reads_only_direct_children_and_sorts_directories_first() {
    let temp = tempdir().unwrap();
    fs::create_dir(temp.path().join("z_dir")).unwrap();
    fs::create_dir(temp.path().join("a_dir")).unwrap();
    fs::write(temp.path().join("z_dir").join("nested.txt"), "nested").unwrap();
    fs::write(temp.path().join("a_file.txt"), "a").unwrap();
    fs::write(temp.path().join("z_file.txt"), "z").unwrap();
    fs::create_dir(temp.path().join("target")).unwrap();

    let project = Project::open(temp.path()).unwrap();
    let entries = project.read_root_children().unwrap();
    let names = entries
        .iter()
        .map(|entry| entry.name.to_string_lossy().into_owned())
        .collect::<Vec<_>>();

    assert_eq!(names, ["a_dir", "z_dir", "a_file.txt", "z_file.txt"]);
    assert_eq!(entries[0].kind, NodeKind::Directory);
    assert_eq!(entries[1].kind, NodeKind::Directory);
    assert!(!entries.iter().any(|entry| entry.name == "nested.txt"));

    let nested = project.read_children(&entries[1].path).unwrap();
    assert_eq!(nested.len(), 1);
    assert_eq!(nested[0].name, "nested.txt");
}

#[test]
fn filter_precedence_can_explicitly_show_gitignored_and_builtin_directories() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join(".gitignore"), "ignored/\n").unwrap();
    fs::create_dir(temp.path().join("ignored")).unwrap();
    fs::write(temp.path().join("ignored").join("visible.txt"), "shown").unwrap();
    fs::create_dir(temp.path().join("target")).unwrap();

    let defaults = Project::open(temp.path()).unwrap();
    let default_names = names(defaults.read_root_children().unwrap());
    assert!(!default_names.contains(&"ignored".to_owned()));
    assert!(!default_names.contains(&"target".to_owned()));

    let global_show = vec![FilterRule::new("ignored", RuleAction::Show).unwrap()];
    let shown = Project::with_rules(temp.path(), global_show, Vec::new()).unwrap();
    let shown_entries = shown.read_root_children().unwrap();
    let ignored = shown_entries
        .iter()
        .find(|entry| entry.name == "ignored")
        .unwrap();
    assert_eq!(
        names(shown.read_children(&ignored.path).unwrap()),
        ["visible.txt"]
    );

    let global_show = vec![
        FilterRule::new("ignored", RuleAction::Show).unwrap(),
        FilterRule::new("target", RuleAction::Show).unwrap(),
    ];
    let project_hide = vec![FilterRule::new("target", RuleAction::Hide).unwrap()];
    let hidden = Project::with_rules(temp.path(), global_show.clone(), project_hide).unwrap();
    assert!(!names(hidden.read_root_children().unwrap()).contains(&"target".to_owned()));

    let project_show_wins_tie = vec![
        FilterRule::new("target", RuleAction::Hide).unwrap(),
        FilterRule::new("target", RuleAction::Show).unwrap(),
    ];
    let visible = Project::with_rules(temp.path(), global_show, project_show_wins_tie).unwrap();
    assert!(names(visible.read_root_children().unwrap()).contains(&"target".to_owned()));
}

#[test]
fn glob_rules_are_root_anchored_ordered_and_project_scoped() {
    let temp = tempdir().unwrap();
    fs::create_dir_all(temp.path().join("build/reports")).unwrap();
    fs::create_dir_all(temp.path().join("src/main")).unwrap();
    fs::write(temp.path().join("build/reports/a.log"), "a").unwrap();
    fs::write(temp.path().join("build/reports/a.html"), "h").unwrap();
    fs::write(temp.path().join("root.log"), "root").unwrap();
    fs::write(temp.path().join("src/main/x.log"), "x").unwrap();
    fs::create_dir(temp.path().join(".x-idea")).unwrap();
    fs::create_dir(temp.path().join(".git")).unwrap();

    let root_only = Project::with_rules(
        temp.path(),
        vec![FilterRule::new("*.log", RuleAction::Hide).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let root_names = names(root_only.read_root_children().unwrap());
    assert!(
        !root_names.contains(&"root.log".to_owned()),
        "{root_names:?}"
    );
    assert!(!root_names.contains(&".x-idea".to_owned()));
    assert!(!root_names.contains(&".git".to_owned()));
    let src = root_only
        .read_root_children()
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "src")
        .unwrap();
    let main = root_only
        .read_children(src.path)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(names(root_only.read_children(main.path).unwrap()).contains(&"x.log".to_owned()));

    let recursive = Project::with_rules(
        temp.path(),
        vec![FilterRule::new("**/*.log", RuleAction::Hide).unwrap()],
        Vec::new(),
    )
    .unwrap();
    assert!(!names(recursive.read_root_children().unwrap()).contains(&"root.log".to_owned()));
    let src = recursive
        .read_root_children()
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "src")
        .unwrap();
    let main = recursive
        .read_children(src.path)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(!names(recursive.read_children(main.path).unwrap()).contains(&"x.log".to_owned()));

    let global = vec![
        FilterRule::new("**/*.log", RuleAction::Hide).unwrap(),
        FilterRule::new("build/reports/*.log", RuleAction::Show).unwrap(),
    ];
    let ordered = Project::with_rules(temp.path(), global.clone(), Vec::new()).unwrap();
    assert!(!names(ordered.read_root_children().unwrap()).contains(&"root.log".to_owned()));
    let build = ordered
        .read_root_children()
        .unwrap()
        .into_iter()
        .find(|entry| entry.name == "build")
        .expect("later show rule exposes the hidden build ancestor");
    let reports = ordered
        .read_children(build.path)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    assert!(names(ordered.read_children(reports.path).unwrap()).contains(&"a.log".to_owned()));

    let project_hide = vec![FilterRule::new("*.log", RuleAction::Hide).unwrap()];
    let global_show = vec![FilterRule::new("*.log", RuleAction::Show).unwrap()];
    let overridden = Project::with_rules(temp.path(), global_show, project_hide).unwrap();
    assert!(!names(overridden.read_root_children().unwrap()).contains(&"root.log".to_owned()));

    let hide_all = Project::with_rules(
        temp.path(),
        vec![FilterRule::new("**", RuleAction::Show).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let protected = names(hide_all.read_root_children().unwrap());
    assert!(!protected.contains(&".git".to_owned()));
    assert!(!protected.contains(&".x-idea".to_owned()));

    let case_sensitive = Project::with_rules(
        temp.path(),
        vec![FilterRule::new("*.LOG", RuleAction::Hide).unwrap()],
        Vec::new(),
    )
    .unwrap();
    assert!(
        names(case_sensitive.read_root_children().unwrap()).contains(&"root.log".to_owned()),
        "patterns are case-sensitive on every platform"
    );
}

#[test]
fn exposing_a_descendant_only_reveals_literal_ancestors() {
    let temp = tempdir().unwrap();
    fs::create_dir_all(temp.path().join("build/reports")).unwrap();
    fs::write(temp.path().join("build/reports/a.html"), "h").unwrap();
    fs::create_dir_all(temp.path().join("target/out")).unwrap();
    fs::write(temp.path().join("target/out/b.html"), "b").unwrap();

    let global = vec![
        FilterRule::new("build", RuleAction::Hide).unwrap(),
        FilterRule::new("build/reports/a.html", RuleAction::Show).unwrap(),
    ];
    let exposed = Project::with_rules(temp.path(), global, Vec::new()).unwrap();
    let root_names = names(exposed.read_root_children().unwrap());
    assert!(root_names.contains(&"build".to_owned()), "{root_names:?}");
    assert!(!root_names.contains(&"target".to_owned()), "{root_names:?}");

    let global = vec![FilterRule::new("build/reports/a.html", RuleAction::Show).unwrap()];
    let project = vec![FilterRule::new("build", RuleAction::Hide).unwrap()];
    let outranked = Project::with_rules(temp.path(), global, project).unwrap();
    assert!(!names(outranked.read_root_children().unwrap()).contains(&"build".to_owned()));

    let generic = Project::with_rules(
        temp.path(),
        vec![FilterRule::new("**/*.html", RuleAction::Show).unwrap()],
        Vec::new(),
    )
    .unwrap();
    let root_names = names(generic.read_root_children().unwrap());
    assert!(!root_names.contains(&"target".to_owned()), "{root_names:?}");
}

#[test]
fn filter_paths_and_directory_reads_reject_escape_attempts() {
    assert!(RulePattern::parse("").is_err());
    assert!(RulePattern::parse("../outside").is_err());
    assert!(RulePattern::parse("safe/../../outside").is_err());
    assert!(RulePattern::parse("/absolute").is_err());
    assert!(RulePattern::parse(r"C:\absolute").is_err());
    assert!(RulePattern::parse(r"build\reports").is_err());
    assert!(RulePattern::parse("foo**bar").is_err());
    assert!(RulePattern::parse("!negated").is_err());
    assert!(RulePattern::parse("{a,b}").is_err());
    assert!(RulePattern::parse("a/[!b]").is_err());
    assert!(RulePattern::parse("a/[unclosed").is_err());
    assert_eq!(
        RulePattern::parse("./safe//nested").unwrap().as_str(),
        "safe/nested"
    );

    let temp = tempdir().unwrap();
    let project_root = temp.path().join("project");
    let outside = temp.path().join("outside");
    fs::create_dir(&project_root).unwrap();
    fs::create_dir(&outside).unwrap();
    let project = Project::open(&project_root).unwrap();

    assert!(matches!(
        project.read_children("../outside"),
        Err(ProjectError::OutsideRoot(_))
    ));
    assert!(matches!(
        project.read_children(&outside),
        Err(ProjectError::OutsideRoot(_))
    ));
}

#[cfg(unix)]
#[test]
fn symlinks_are_visible_but_never_traversed() {
    use std::os::unix::fs::symlink;

    let temp = tempdir().unwrap();
    fs::create_dir(temp.path().join("real")).unwrap();
    symlink(temp.path().join("real"), temp.path().join("linked")).unwrap();
    let project = Project::open(temp.path()).unwrap();
    let entries = project.read_root_children().unwrap();
    let linked = entries.iter().find(|entry| entry.name == "linked").unwrap();
    assert_eq!(linked.kind, NodeKind::Symlink);
    assert!(!linked.is_expandable());
    assert!(matches!(
        project.read_children(&linked.path),
        Err(ProjectError::SymlinkTraversal(_))
    ));
}

#[test]
fn preview_enforces_limit_and_detects_bom_binary_and_invalid_utf8() {
    let temp = tempdir().unwrap();

    let bom = temp.path().join("bom.txt");
    fs::write(&bom, [0xef, 0xbb, 0xbf, b'h', b'i']).unwrap();
    assert_eq!(
        load_preview(&bom).unwrap().content,
        PreviewContent::Text {
            text: "hi".to_owned(),
            had_bom: true,
        }
    );

    let at_limit = temp.path().join("at-limit.txt");
    fs::write(&at_limit, vec![b'a'; MAX_PREVIEW_BYTES as usize]).unwrap();
    assert!(matches!(
        load_preview(&at_limit).unwrap().content,
        PreviewContent::Text { .. }
    ));

    let too_large = temp.path().join("too-large.txt");
    fs::write(&too_large, vec![b'a'; MAX_PREVIEW_BYTES as usize + 1]).unwrap();
    assert!(matches!(
        load_preview(&too_large).unwrap().content,
        PreviewContent::Unavailable(PreviewUnavailableReason::TooLarge { .. })
    ));

    let binary = temp.path().join("binary.dat");
    fs::write(&binary, b"abc\0def").unwrap();
    assert_eq!(
        load_preview(&binary).unwrap().content,
        PreviewContent::Unavailable(PreviewUnavailableReason::Binary)
    );

    let invalid = temp.path().join("invalid.txt");
    fs::write(&invalid, [0xff, 0xfe, 0x41]).unwrap();
    assert_eq!(
        load_preview(&invalid).unwrap().content,
        PreviewContent::Unavailable(PreviewUnavailableReason::UnsupportedEncoding)
    );

    let missing = temp.path().join("missing.txt");
    assert!(load_preview(missing).unwrap_err().is_not_found());
}

#[test]
fn settings_persist_as_toml_and_project_settings_are_separate() {
    let temp = tempdir().unwrap();
    let project_dir = temp.path().join("project");
    fs::create_dir(&project_dir).unwrap();
    let settings_path = temp.path().join("data").join("settings.toml");
    let store = SettingsStore::new(&settings_path);
    let project_store = x_idea_workspace::ProjectSettingsStore::new(
        project_dir.join(".x-idea").join("settings.toml"),
    );

    let mut settings = WorkspaceSettings::default();
    settings.global_rules = vec![FilterRule::new("global-cache", RuleAction::Hide).unwrap()];
    let project_settings = x_idea_workspace::ProjectSettings {
        version: x_idea_workspace::SETTINGS_VERSION,
        rules: vec![FilterRule::new("target", RuleAction::Show).unwrap()],
    };
    store.save(&settings).unwrap();
    store.save(&settings).unwrap();
    project_store.save(&project_settings).unwrap();
    project_store.save(&project_settings).unwrap();

    let loaded = store.load().unwrap();
    assert_eq!(loaded.settings, settings);
    assert_eq!(project_store.load().unwrap().settings, project_settings);
    assert!(loaded.recovered_backup.is_none());
    assert!(
        fs::read_dir(settings_path.parent().unwrap())
            .unwrap()
            .all(|entry| !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains(".tmp-"))
    );

    fs::write(&settings_path, b"version = [").unwrap();
    let recovered = store.load().unwrap();
    assert_eq!(recovered.settings, WorkspaceSettings::default());
    assert!(matches!(
        recovered.recovery_reason,
        Some(RecoveryReason::Corrupt(_))
    ));
    let backup = recovered.recovered_backup.unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"version = [");
    assert!(!settings_path.exists());
}

#[test]
fn saving_settings_never_touches_gitignore_or_other_project_files() {
    let temp = tempdir().unwrap();
    let project_dir = temp.path().join("project");
    fs::create_dir_all(project_dir.join("build/reports")).unwrap();
    fs::write(project_dir.join(".gitignore"), "ignored/\n").unwrap();
    fs::write(project_dir.join("build/reports/index.html"), "report").unwrap();

    let settings_store = SettingsStore::new(temp.path().join("data/settings.toml"));
    let project_store =
        x_idea_workspace::ProjectSettingsStore::new(project_dir.join(".x-idea/settings.toml"));
    let mut settings = WorkspaceSettings::default();
    settings.global_rules = vec![FilterRule::new("**/*.log", RuleAction::Hide).unwrap()];
    let project_settings = x_idea_workspace::ProjectSettings {
        version: x_idea_workspace::SETTINGS_VERSION,
        rules: vec![FilterRule::new("build/**", RuleAction::Show).unwrap()],
    };
    settings_store.save(&settings).unwrap();
    project_store.save(&project_settings).unwrap();

    assert_eq!(
        fs::read_to_string(project_dir.join(".gitignore")).unwrap(),
        "ignored/\n"
    );
    assert_eq!(
        fs::read_to_string(project_dir.join("build/reports/index.html")).unwrap(),
        "report"
    );
    let project_entries = fs::read_dir(&project_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(!project_entries.iter().any(|name| name.contains(".tmp-")));

    let project = Project::with_rules(
        &project_dir,
        settings.global_rules.clone(),
        project_settings.rules.clone(),
    )
    .unwrap();
    let names = names(project.read_root_children().unwrap());
    assert!(names.contains(&"build".to_owned()));
    assert_eq!(
        fs::read_to_string(project_dir.join(".gitignore")).unwrap(),
        "ignored/\n"
    );
}

#[test]
fn recent_projects_round_trip_and_promote_without_duplicates() {
    let temp = tempdir().unwrap();
    let store = RecentProjectsStore::new(temp.path().join("recent-projects.toml"));
    assert!(store.load().unwrap().projects.projects.is_empty());

    let mut projects = RecentProjects::default();
    projects.record("/workspace/alpha", 10);
    projects.record("/workspace/beta", 20);
    store.save(&projects).unwrap();
    projects.record("/workspace/alpha", 30);
    store.save(&projects).unwrap();

    let loaded = store.load().unwrap().projects;
    assert_eq!(
        loaded
            .projects
            .iter()
            .map(|entry| entry.path.to_string_lossy().into_owned())
            .collect::<Vec<_>>(),
        ["/workspace/alpha", "/workspace/beta"]
    );
    assert_eq!(loaded.projects[0].opened_at, 30);
    assert_eq!(loaded.projects[1].opened_at, 20);
    assert!(loaded.projects[0].name() != "".to_owned());
}

#[test]
fn recent_projects_are_capped_and_removable() {
    let temp = tempdir().unwrap();
    let store = RecentProjectsStore::new(temp.path().join("recent-projects.toml"));
    let mut projects = RecentProjects::default();
    for index in 0..(RECENT_PROJECTS_LIMIT + 5) {
        projects.record(format!("/workspace/p{index}"), index as u64);
    }
    store.save(&projects).unwrap();

    let loaded = store.load().unwrap().projects;
    assert_eq!(loaded.projects.len(), RECENT_PROJECTS_LIMIT);
    assert_eq!(
        loaded.projects[0].path.to_string_lossy(),
        format!("/workspace/p{}", RECENT_PROJECTS_LIMIT + 4)
    );

    let mut removable = loaded;
    assert!(removable.remove(std::path::Path::new("/workspace/p10")));
    assert!(!removable.remove(std::path::Path::new("/workspace/missing")));
    store.save(&removable).unwrap();
    assert!(
        !store
            .load()
            .unwrap()
            .projects
            .projects
            .iter()
            .any(|entry| entry.path.to_string_lossy() == "/workspace/p10")
    );
}

#[test]
fn corrupt_recent_projects_recover_with_a_backup() {
    let temp = tempdir().unwrap();
    let path = temp.path().join("recent-projects.toml");
    let store = RecentProjectsStore::new(&path);
    fs::write(&path, b"version = [").unwrap();

    let recovered = store.load().unwrap();
    assert!(recovered.projects.projects.is_empty());
    assert!(matches!(
        recovered.recovery_reason,
        Some(RecoveryReason::Corrupt(_))
    ));
    let backup = recovered.recovered_backup.unwrap();
    assert_eq!(fs::read(backup).unwrap(), b"version = [");
    assert!(!path.exists());
}

#[test]
fn corrupt_non_utf8_and_unsupported_versions_recover_with_backup() {
    let temp = tempdir().unwrap();
    let settings_path = temp.path().join("settings.toml");
    let store = SettingsStore::new(&settings_path);

    fs::write(&settings_path, [0xff, 0xfe, 0x00]).unwrap();
    let recovered = store.load().unwrap();
    assert_eq!(recovered.settings, WorkspaceSettings::default());
    assert!(matches!(
        recovered.recovery_reason,
        Some(RecoveryReason::Corrupt(_))
    ));
    let backup = recovered.recovered_backup.unwrap();
    assert_eq!(fs::read(&backup).unwrap(), [0xff, 0xfe, 0x00]);
    assert!(!settings_path.exists());

    fs::write(&settings_path, b"version = 99\nglobal_rules = []\n").unwrap();
    let recovered = store.load().unwrap();
    assert_eq!(
        recovered.recovery_reason,
        Some(RecoveryReason::UnsupportedVersion(99))
    );
    assert!(recovered.recovered_backup.is_some());

    let project_path = temp.path().join("project-settings.toml");
    let project_store = x_idea_workspace::ProjectSettingsStore::new(&project_path);
    fs::write(&project_path, b"version = 42\nrules = []\n").unwrap();
    let recovered = project_store.load().unwrap();
    assert_eq!(
        recovered.recovery_reason,
        Some(RecoveryReason::UnsupportedVersion(42))
    );
    assert!(recovered.recovered_backup.is_some());
    assert!(!project_path.exists());
}

fn names(entries: Vec<x_idea_workspace::DirectoryEntry>) -> Vec<String> {
    entries
        .into_iter()
        .map(|entry| entry.name.to_string_lossy().into_owned())
        .collect()
}

#[test]
fn old_settings_default_ui_and_new_ui_values_round_trip() {
    let temp = tempdir().unwrap();
    let settings_path = temp.path().join("settings.toml");
    let store = SettingsStore::new(&settings_path);

    fs::write(
        &settings_path,
        br#"version = 1

global_rules = []
"#,
    )
    .unwrap();
    let old = store.load().unwrap().settings;
    assert_eq!(old.ui.theme, ThemePreference::System);
    assert_eq!(old.ui.project_width, 300);
    assert_eq!(old.ui.bottom_height, 180);

    let mut updated = old;
    updated.ui.theme = ThemePreference::Dark;
    updated.ui.project_width = 412;
    updated.ui.bottom_height = 236;
    store.save(&updated).unwrap();
    assert_eq!(store.load().unwrap().settings, updated);
}

#[test]
fn refresh_filters_reloads_edited_gitignore_without_reopening() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join(".gitignore"), "").unwrap();
    fs::create_dir(temp.path().join("generated")).unwrap();
    fs::write(temp.path().join("generated").join("a.txt"), "a").unwrap();

    let project = Project::open(temp.path()).unwrap();
    let before = names(project.read_root_children().unwrap());
    assert!(before.contains(&"generated".to_owned()), "{before:?}");

    fs::write(temp.path().join(".gitignore"), "generated/\n").unwrap();
    project.refresh_filters().unwrap();

    let after = names(project.read_root_children().unwrap());
    assert!(!after.contains(&"generated".to_owned()), "{after:?}");
}

#[test]
fn watcher_coalesces_changes_and_ignores_read_only_access() {
    use std::time::Duration;
    use x_idea_workspace::WorkspaceWatcher;

    let temp = tempdir().unwrap();
    fs::create_dir(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src").join("main.java"), "class A {}").unwrap();
    let watcher = WorkspaceWatcher::start(temp.path()).unwrap();

    // macOS replays the events that happened just before the stream started, so its own
    // fixtures can arrive after the watch is installed. Drain until the watcher has been quiet
    // for a full second instead of assuming a fixed delay is enough.
    while watcher
        .collect_changes(Duration::from_secs(1), Duration::from_millis(150))
        .unwrap()
        .is_some()
    {}

    // Reading the project must not be reported as a change.
    let suppression = watcher.suppression();
    let project = Project::open(temp.path()).unwrap();
    let entries = project.read_root_children().unwrap();
    suppression.suppress(
        std::iter::once(entries[0].path.clone()),
        Duration::from_secs(2),
    );
    project.read_children(&entries[0].path).unwrap();
    assert_eq!(entries.len(), 1);
    let read_batch = watcher
        .collect_changes(Duration::from_millis(800), Duration::from_millis(150))
        .unwrap();
    assert!(
        read_batch.is_none(),
        "read-only access reported: {read_batch:?}"
    );

    fs::write(temp.path().join("a.txt"), "a").unwrap();
    fs::write(temp.path().join("b.txt"), "b").unwrap();
    let batch = watcher
        .collect_changes(Duration::from_secs(5), Duration::from_millis(150))
        .unwrap()
        .expect("expected a change batch");
    let paths = batch
        .paths
        .iter()
        .map(|path| path.file_name().unwrap().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    assert!(paths.contains(&"a.txt".to_owned()), "{paths:?}");
    assert!(paths.contains(&"b.txt".to_owned()), "{paths:?}");
}

#[test]
fn canonicalized_selection_matches_the_project_root() {
    let temp = tempdir().unwrap();
    fs::create_dir(temp.path().join("sub")).unwrap();
    let project = Project::open(temp.path()).unwrap();
    let root = project.root().as_path().to_path_buf();

    // A picker may hand back a path in a different textual form than the stored root.
    let picked = root.join("sub").join("..").join("sub");
    let canonical = NormalizedPath::canonicalize_directory(&picked).unwrap();
    let relative = canonical
        .as_path()
        .strip_prefix(&root)
        .expect("canonical selection must be inside the canonical root");

    assert_eq!(relative, std::path::Path::new("sub"));
}

#[test]
fn ds_store_is_hidden_everywhere_even_with_explicit_show_rules() {
    let temp = tempdir().unwrap();
    fs::write(temp.path().join(".DS_Store"), "finder").unwrap();
    fs::create_dir(temp.path().join("src")).unwrap();
    fs::write(temp.path().join("src/.DS_Store"), "finder").unwrap();
    fs::write(temp.path().join("src/Main.java"), "class Main {}").unwrap();
    fs::create_dir(temp.path().join("target")).unwrap();
    fs::write(temp.path().join("target/.DS_Store"), "finder").unwrap();
    fs::write(temp.path().join("target/app.jar"), "jar").unwrap();

    let project = Project::with_rules(
        temp.path(),
        vec![
            FilterRule::new(".DS_Store", RuleAction::Show).unwrap(),
            FilterRule::new("**/.DS_Store", RuleAction::Show).unwrap(),
            FilterRule::new("target", RuleAction::Show).unwrap(),
        ],
        Vec::new(),
    )
    .unwrap();

    let root_names = names(project.read_root_children().unwrap());
    assert!(
        !root_names.contains(&".DS_Store".to_owned()),
        "{root_names:?}"
    );

    let src_names = names(
        project
            .read_children(&project.root().as_path().join("src"))
            .unwrap(),
    );
    assert_eq!(src_names, ["Main.java"]);

    let target_names = names(
        project
            .read_children(&project.root().as_path().join("target"))
            .unwrap(),
    );
    assert_eq!(target_names, ["app.jar"]);
}
