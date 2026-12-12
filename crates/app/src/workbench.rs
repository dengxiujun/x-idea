use crate::file_icons::{FileIconKind, classify_file_icon};
use crate::theme::{ThemeKind, WorkbenchTheme, resolve_theme};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use x_idea_workspace::{
    DirectoryEntry, FilterRule, NodeKind, NormalizedPath, Preview, PreviewContent, PreviewMetadata,
    PreviewUnavailableReason, Project, RuleAction, SettingsStore, ThemePreference, WatchBatch,
    WatchSuppression, WorkspaceSettings, WorkspaceWatcher, load_preview,
};

pub struct Workbench {
    project: Option<ProjectView>,
    preview: PreviewView,
    settings_store: Option<SettingsStore>,
    settings: WorkspaceSettings,
    settings_open: bool,
    settings_note: Option<String>,
    settings_saving: bool,
    settings_dirty: bool,
    status: String,
    generation: u64,
    preview_request: u64,
    directory_request: u64,
    watch_sender: Option<smol::channel::Sender<WatchBatch>>,
    watch_suppression: Option<WatchSuppression>,
    watch_stop: Option<Arc<AtomicBool>>,
    watch_task: Option<Task<()>>,
    theme_kind: ThemeKind,
    _appearance_subscription: Subscription,
}

struct ProjectView {
    project: Arc<Project>,
    root: PathBuf,
    display_root: PathBuf,
    name: String,
    children: HashMap<PathBuf, Vec<DirectoryEntry>>,
    expanded: BTreeSet<PathBuf>,
    loading: BTreeSet<PathBuf>,
    errors: HashMap<PathBuf, String>,
    requests: HashMap<PathBuf, u64>,
}

#[derive(Clone)]
struct TreeRow {
    path: PathBuf,
    name: String,
    kind: NodeKind,
    depth: usize,
    expanded: bool,
    loading: bool,
    error: Option<String>,
    selected: bool,
}

#[derive(Default)]
enum PreviewView {
    #[default]
    Empty,
    Loading(PathBuf),
    Text {
        path: PathBuf,
        text: SharedString,
    },
    Unavailable {
        path: PathBuf,
        reason: String,
        details: String,
    },
    Error {
        path: PathBuf,
        message: String,
    },
    Deleted(PathBuf),
}

enum PreviewOutcome {
    Loaded(Preview),
    Missing,
    Failed(String),
}

#[derive(Clone, Copy)]
enum RuleScope {
    Global,
    Project,
}

impl Workbench {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (settings_store, settings, status) = match SettingsStore::for_x_idea() {
            Ok(store) => match store.load() {
                Ok(load) => {
                    let status = load
                        .recovered_backup
                        .map(|path| {
                            format!("设置已恢复为默认值；损坏文件备份到 {}", path.display())
                        })
                        .unwrap_or_else(|| "准备就绪 · 请选择项目目录".to_owned());
                    (Some(store), load.settings, status)
                }
                Err(error) => (
                    Some(store),
                    WorkspaceSettings::default(),
                    format!("设置读取失败：{error}"),
                ),
            },
            Err(error) => (
                None,
                WorkspaceSettings::default(),
                format!("设置目录不可用：{error}"),
            ),
        };

        let theme_kind = resolve_theme(settings.ui.theme, window.appearance());
        let appearance_subscription =
            cx.observe_window_appearance(window, |workbench, window, cx| {
                if workbench.settings.ui.theme == ThemePreference::System {
                    let next = resolve_theme(ThemePreference::System, window.appearance());
                    if next != workbench.theme_kind {
                        workbench.theme_kind = next;
                        cx.notify();
                    }
                }
            });

        Self {
            project: None,
            preview: PreviewView::Empty,
            settings_store,
            settings,
            settings_open: false,
            settings_note: None,
            settings_saving: false,
            settings_dirty: false,
            status,
            generation: 0,
            preview_request: 0,
            directory_request: 0,
            watch_sender: None,
            watch_suppression: None,
            watch_stop: None,
            watch_task: None,
            theme_kind,
            _appearance_subscription: appearance_subscription,
        }
    }

    fn theme(&self) -> WorkbenchTheme {
        WorkbenchTheme::for_kind(self.theme_kind)
    }

    fn set_theme_preference(
        &mut self,
        preference: ThemePreference,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.settings.ui.theme = preference;
        self.theme_kind = resolve_theme(preference, window.appearance());
        self.settings_note = Some(format!(
            "主题已切换为{}。",
            match preference {
                ThemePreference::System => "跟随系统",
                ThemePreference::Light => "浅色",
                ThemePreference::Dark => "深色",
            }
        ));
        self.persist_settings(cx);
        cx.notify();
    }

    fn open_project(&mut self, cx: &mut Context<Self>) {
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("打开项目".into()),
        });
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                if let Some(path) = paths.into_iter().next() {
                    let _ = this.update(cx, |workbench, cx| workbench.begin_open_project(path, cx));
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("无法打开目录选择器：{error}");
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("目录选择器已关闭：{error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn begin_open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.status = format!("正在打开 {}…", path.display());
        self.settings_open = false;
        self.preview = PreviewView::Empty;
        self.project = None;
        // Stop the previous project's watcher thread instead of leaking it.
        if let Some(stop) = self.watch_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.watch_sender = None;
        self.watch_suppression = None;
        self.watch_task = None;
        let settings = self.settings.clone();
        let picked = path.clone();
        let task = cx.background_executor().spawn(async move {
            let normalized = NormalizedPath::canonicalize_directory(&picked)
                .map_err(|error| error.to_string())?;
            let project_rules = settings
                .project(&normalized)
                .map(|project| project.rules.clone())
                .unwrap_or_default();
            let project = Arc::new(
                Project::with_rules(&picked, settings.global_rules.clone(), project_rules)
                    .map_err(|error| error.to_string())?,
            );
            let root = project.root().as_path().to_path_buf();
            // Start watching before the first snapshot so changes made during the initial read
            // are either observed here or queued for the consumer.
            let watcher = WorkspaceWatcher::start(&root).map_err(|error| error.to_string())?;
            let mut children = project
                .read_root_children()
                .map_err(|error| error.to_string())?;
            if watcher
                .try_recv()
                .ok()
                .flatten()
                .is_some_and(|batch| !batch.is_empty())
            {
                children = project
                    .read_root_children()
                    .map_err(|error| error.to_string())?;
            }
            Ok::<_, String>((project, root, children, watcher))
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation {
                    return;
                }
                match result {
                    Ok((project, root, root_children, watcher)) => {
                        let name = path
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                            .unwrap_or_else(|| display_path(&path));
                        let mut children = HashMap::new();
                        children.insert(root.clone(), root_children);
                        let mut expanded = BTreeSet::new();
                        expanded.insert(root.clone());
                        workbench.project = Some(ProjectView {
                            project,
                            root,
                            display_root: path,
                            name,
                            children,
                            expanded,
                            loading: BTreeSet::new(),
                            errors: HashMap::new(),
                            requests: HashMap::new(),
                        });
                        workbench.status = "项目目录已打开 · 文件树按需加载".to_owned();
                        workbench.start_watching(watcher, cx);
                    }
                    Err(error) => {
                        workbench.status = format!("打开项目失败：{error}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn start_watching(&mut self, watcher: WorkspaceWatcher, cx: &mut Context<Self>) {
        let (sender, receiver) = smol::channel::unbounded::<WatchBatch>();
        let stop = Arc::new(AtomicBool::new(false));
        let thread_stop = stop.clone();
        let thread_sender = sender.clone();
        let suppression = watcher.suppression();
        let spawned = std::thread::Builder::new()
            .name("x-idea-watch".to_owned())
            .spawn(move || {
                while !thread_stop.load(Ordering::Relaxed) {
                    let batch = match watcher
                        .collect_changes(Duration::from_millis(400), Duration::from_millis(150))
                    {
                        Ok(Some(batch)) if !batch.is_empty() => batch,
                        Ok(_) => continue,
                        Err(_) => return,
                    };
                    if thread_sender.send_blocking(batch).is_err() {
                        return;
                    }
                }
            });
        if let Err(error) = spawned {
            self.status = format!("无法启动文件监听：{error}");
            return;
        }

        let generation = self.generation;
        self.watch_sender = Some(sender);
        self.watch_suppression = Some(suppression);
        self.watch_stop = Some(stop);
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            while let Ok(batch) = receiver.recv().await {
                let alive = this.update(cx, |workbench, cx| {
                    if generation != workbench.generation {
                        return false;
                    }
                    workbench.apply_watch_batch(batch, cx);
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn apply_watch_batch(&mut self, batch: WatchBatch, cx: &mut Context<Self>) {
        if !batch.errors.is_empty() {
            self.status = format!("文件监听警告：{}", batch.errors.join("；"));
        }
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        let gitignore = root.join(".gitignore");
        if batch.paths.iter().any(|path| path == &gitignore) {
            self.refresh_filters(cx);
        }

        let mut directories = BTreeSet::new();
        {
            let Some(project) = self.project.as_ref() else {
                return;
            };
            if batch.needs_full_refresh {
                directories.extend(project.expanded.iter().cloned());
            } else {
                for path in &batch.paths {
                    let mut current = Some(path.as_path());
                    while let Some(candidate) = current {
                        if project.expanded.contains(candidate)
                            && project.children.contains_key(candidate)
                        {
                            directories.insert(candidate.to_path_buf());
                        }
                        if candidate == root {
                            break;
                        }
                        current = candidate.parent();
                    }
                }
            }
        }
        self.reload_directories(directories.into_iter().collect(), cx);
        self.reload_preview_if_needed(&batch.paths, batch.needs_full_refresh, cx);
    }

    /// Rebuilds the filter state from the root `.gitignore` without losing expansion state.
    fn refresh_filters(&mut self, cx: &mut Context<Self>) {
        let Some(service) = self.project.as_ref().map(|project| project.project.clone()) else {
            return;
        };
        let generation = self.generation;
        let task = cx
            .background_executor()
            .spawn(async move { service.refresh_filters().map_err(|error| error.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation {
                    return;
                }
                match result {
                    Ok(()) => workbench.reload_expanded(cx),
                    Err(error) => {
                        workbench.status = format!("重新加载 .gitignore 失败：{error}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn reload_expanded(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let directories = project.expanded.iter().cloned().collect::<Vec<_>>();
        self.reload_directories(directories, cx);
    }

    /// Re-reads the given directories in one background batch, versioned per directory.
    fn reload_directories(&mut self, directories: Vec<PathBuf>, cx: &mut Context<Self>) {
        if directories.is_empty() {
            return;
        }
        let Some(project) = self.project.as_mut() else {
            return;
        };
        let mut requests = Vec::with_capacity(directories.len());
        for directory in directories {
            self.directory_request += 1;
            let token = self.directory_request;
            project.requests.insert(directory.clone(), token);
            project.loading.insert(directory.clone());
            requests.push((directory, token));
        }
        // Our own directory reads are reported as metadata changes on some platforms; ignore the
        // event they cause so a refresh cannot feed itself. Only the directory path is damped, so
        // a real child change is still delivered.
        if let Some(suppression) = &self.watch_suppression {
            suppression.suppress(
                requests.iter().map(|(directory, _)| directory.clone()),
                Duration::from_millis(800),
            );
        }
        let service = project.project.clone();
        let generation = self.generation;
        let task = cx.background_executor().spawn(async move {
            requests
                .into_iter()
                .map(|(directory, token)| {
                    let result = service
                        .read_children(&directory)
                        .map_err(|error| error.to_string());
                    (directory, token, result)
                })
                .collect::<Vec<_>>()
        });
        cx.spawn(async move |this, cx| {
            let results = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation {
                    return;
                }
                let Some(project) = workbench.project.as_mut() else {
                    return;
                };
                let mut changed = false;
                for (directory, token, result) in results {
                    if project.requests.get(&directory) != Some(&token) {
                        continue;
                    }
                    project.requests.remove(&directory);
                    project.loading.remove(&directory);
                    changed = true;
                    match result {
                        Ok(entries) => {
                            project.children.insert(directory.clone(), entries);
                            project.errors.remove(&directory);
                        }
                        Err(error) => {
                            if directory == project.root {
                                // Keep the last known root listing so the tree and its retry path
                                // survive a transient failure of the project folder itself.
                                project.errors.insert(directory.clone(), error);
                                continue;
                            }
                            project.children.remove(&directory);
                            project.errors.insert(directory.clone(), error);
                            project.expanded.remove(&directory);
                            let nested = project
                                .expanded
                                .iter()
                                .filter(|path| path.starts_with(&directory))
                                .cloned()
                                .collect::<Vec<_>>();
                            for path in nested {
                                project.expanded.remove(&path);
                                project.children.remove(&path);
                            }
                        }
                    }
                }
                if changed {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn toggle_directory(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        if project.expanded.remove(&path) {
            cx.notify();
            return;
        }
        project.expanded.insert(path.clone());
        if project.children.contains_key(&path) {
            cx.notify();
            return;
        }
        project.errors.remove(&path);
        self.reload_directories(vec![path], cx);
    }

    fn preview_file(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.preview_request += 1;
        let request = self.preview_request;
        let generation = self.generation;
        self.preview = PreviewView::Loading(path.clone());
        cx.notify();
        let task_path = path.clone();
        let task = cx.background_executor().spawn(async move {
            match load_preview(&task_path) {
                Ok(preview) => PreviewOutcome::Loaded(preview),
                Err(error) => {
                    if task_path.exists() {
                        PreviewOutcome::Failed(error.to_string())
                    } else {
                        PreviewOutcome::Missing
                    }
                }
            }
        });
        cx.spawn(async move |this, cx| {
            let outcome = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation || request != workbench.preview_request {
                    return;
                }
                workbench.preview = match outcome {
                    PreviewOutcome::Loaded(preview) => match preview.content {
                        PreviewContent::Text { text, .. } => PreviewView::Text {
                            path: preview.path,
                            text: text.into(),
                        },
                        PreviewContent::Unavailable(reason) => PreviewView::Unavailable {
                            path: preview.path,
                            reason: unavailable_reason(reason),
                            details: metadata_details(&preview.metadata),
                        },
                    },
                    PreviewOutcome::Missing => PreviewView::Deleted(path),
                    PreviewOutcome::Failed(message) => PreviewView::Error { path, message },
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn reload_preview_if_needed(
        &mut self,
        changed: &[PathBuf],
        full_refresh: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(selected) = self.preview_path().map(Path::to_path_buf) else {
            return;
        };
        let affected = full_refresh
            || changed
                .iter()
                .any(|path| path == &selected || selected.starts_with(path));
        if affected {
            self.preview_file(selected, cx);
        }
    }

    fn preview_path(&self) -> Option<&Path> {
        match &self.preview {
            PreviewView::Loading(path)
            | PreviewView::Text { path, .. }
            | PreviewView::Unavailable { path, .. }
            | PreviewView::Error { path, .. }
            | PreviewView::Deleted(path) => Some(path),
            PreviewView::Empty => None,
        }
    }

    fn add_rule(&mut self, scope: RuleScope, action: RuleAction, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            self.status = "请先打开项目，再配置目录规则".to_owned();
            cx.notify();
            return;
        };
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("选择项目内目录".into()),
        });
        cx.spawn(async move |this, cx| match receiver.await {
            Ok(Ok(Some(paths))) => {
                let Some(path) = paths.into_iter().next() else {
                    return;
                };
                // The native picker returns a platform path while the project root is canonical,
                // so both sides must be normalized before they can be compared.
                let task = cx.background_executor().spawn(async move {
                    let canonical = NormalizedPath::canonicalize_directory(&path)
                        .map_err(|error| error.to_string())?;
                    let relative = canonical
                        .as_path()
                        .strip_prefix(&root)
                        .ok()
                        .filter(|relative| !relative.as_os_str().is_empty())
                        .ok_or_else(|| "过滤规则只能选择当前项目内部的子目录".to_owned())?;
                    Ok::<String, String>(relative.to_string_lossy().replace('\\', "/"))
                });
                let result = task.await;
                let _ = this.update(cx, |workbench, cx| match result {
                    Ok(relative) => match FilterRule::new(&relative, action) {
                        Ok(rule) => workbench.store_rule(scope, rule, cx),
                        Err(error) => {
                            workbench.status = format!("过滤规则无效：{error}");
                            cx.notify();
                        }
                    },
                    Err(error) => {
                        workbench.status = error;
                        cx.notify();
                    }
                });
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("无法选择过滤目录：{error}");
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("目录选择器已关闭：{error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn store_rule(&mut self, scope: RuleScope, rule: FilterRule, cx: &mut Context<Self>) {
        match scope {
            RuleScope::Global => upsert_rule(&mut self.settings.global_rules, rule),
            RuleScope::Project => {
                let Some(root) = self.project.as_ref().map(|project| project.project.root()) else {
                    return;
                };
                upsert_rule(&mut self.settings.project_mut(root).rules, rule);
            }
        }
        self.persist_settings(cx);
        self.rebuild_project(cx);
    }

    fn remove_rule(&mut self, scope: RuleScope, index: usize, cx: &mut Context<Self>) {
        match scope {
            RuleScope::Global => {
                if index < self.settings.global_rules.len() {
                    self.settings.global_rules.remove(index);
                }
            }
            RuleScope::Project => {
                let Some(root) = self.project.as_ref().map(|project| project.project.root()) else {
                    return;
                };
                let rules = &mut self.settings.project_mut(root).rules;
                if index < rules.len() {
                    rules.remove(index);
                }
            }
        }
        self.persist_settings(cx);
        self.rebuild_project(cx);
    }

    /// Writes settings on the background executor and reports the outcome in the settings panel,
    /// so unrelated status messages cannot hide a persistence failure.
    /// At most one save is in flight; later changes coalesce into a single follow-up save.
    fn persist_settings(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.settings_store.clone() else {
            self.settings_note =
                Some("设置目录不可用：规则仅在本次运行内生效，不会被保存。".to_owned());
            return;
        };
        if self.settings_saving {
            self.settings_dirty = true;
            return;
        }
        self.settings_saving = true;
        self.settings_dirty = false;
        let settings = self.settings.clone();
        let task = cx
            .background_executor()
            .spawn(async move { store.save(&settings).map_err(|error| error.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.settings_saving = false;
                workbench.settings_note = Some(match result {
                    Ok(()) => "规则已保存到本机设置。".to_owned(),
                    Err(error) => format!("保存规则失败：{error}"),
                });
                cx.notify();
                if workbench.settings_dirty {
                    workbench.persist_settings(cx);
                }
            });
        })
        .detach();
    }

    /// Reloads the filter state after rule changes, keeping the current tree expansion.
    fn rebuild_project(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        let root = project.root.clone();
        let global_rules = self.settings.global_rules.clone();
        let project_rules = self
            .settings
            .project(project.project.root())
            .map(|settings| settings.rules.clone())
            .unwrap_or_default();
        let generation = self.generation;
        let task = cx.background_executor().spawn(async move {
            Project::with_rules(&root, global_rules, project_rules)
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation {
                    return;
                }
                match result {
                    Ok(project) => {
                        if let Some(view) = workbench.project.as_mut() {
                            view.project = project;
                        }
                        workbench.reload_expanded(cx);
                    }
                    Err(error) => {
                        workbench.status = format!("无法应用过滤规则：{error}");
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn tree_rows(&self) -> Vec<TreeRow> {
        let Some(project) = &self.project else {
            return Vec::new();
        };
        let mut rows = Vec::new();
        self.append_rows(project, &project.root, 0, &mut rows);
        rows
    }

    fn append_rows(
        &self,
        project: &ProjectView,
        directory: &Path,
        depth: usize,
        rows: &mut Vec<TreeRow>,
    ) {
        let Some(children) = project.children.get(directory) else {
            return;
        };
        for entry in children {
            let expanded = project.expanded.contains(&entry.path);
            rows.push(TreeRow {
                path: entry.path.clone(),
                name: entry.name.to_string_lossy().into_owned(),
                kind: entry.kind,
                depth,
                expanded,
                loading: project.loading.contains(&entry.path),
                error: project.errors.get(&entry.path).cloned(),
                selected: self.preview_path() == Some(entry.path.as_path()),
            });
            if entry.kind == NodeKind::Directory && expanded {
                self.append_rows(project, &entry.path, depth + 1, rows);
            }
        }
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let project_label = self
            .project
            .as_ref()
            .map(|project| format!("{} / {}", project.name, display_path(&project.display_root)))
            .unwrap_or_else(|| "未打开项目".to_owned());
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(44.))
            .px_4()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .text_color(rgb(theme.text))
            .child(div().font_weight(FontWeight::BOLD).child("X IDEA"))
            .child(
                action_button("open-project", "打开项目…", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
            )
            .child(div().text_color(rgb(theme.muted)).child(project_label))
    }

    fn render_project_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let rows = self.tree_rows();
        let root_error = self
            .project
            .as_ref()
            .and_then(|project| project.errors.get(&project.root).cloned());
        let tree = if self.project.is_none() {
            div()
                .p_4()
                .text_color(rgb(theme.muted))
                .child("点击“打开项目…”选择本地目录")
                .into_any_element()
        } else {
            div()
                .flex()
                .flex_col()
                .when_some(root_error, |panel, error| {
                    panel.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .p_3()
                            .border_b_1()
                            .border_color(rgb(theme.border))
                            .child(div().text_color(rgb(theme.error)).child(error))
                            .child(
                                action_button("retry-root", "重新读取项目目录", theme).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        let Some(root) = this
                                            .project
                                            .as_ref()
                                            .map(|project| project.root.clone())
                                        else {
                                            return;
                                        };
                                        this.reload_directories(vec![root], cx);
                                    }),
                                ),
                            ),
                    )
                })
                .children(rows.into_iter().map(|row| self.render_tree_row(row, cx)))
                .into_any_element()
        };

        div()
            .flex()
            .flex_col()
            .w(px(if self.settings_open { 360. } else { 270. }))
            .h_full()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(42.))
                    .px_3()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child("项目")
                    .child(
                        action_button(
                            "tree-settings",
                            if self.settings_open {
                                "关闭设置"
                            } else {
                                "过滤设置"
                            },
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.settings_open = !this.settings_open;
                            cx.notify();
                        })),
                    ),
            )
            .child(
                div()
                    .id("project-panel-scroll")
                    .flex_1()
                    .overflow_y_scroll()
                    .child(if self.settings_open {
                        self.render_settings(cx).into_any_element()
                    } else {
                        tree
                    }),
            )
    }

    fn render_tree_row(&self, row: TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let path = row.path.clone();
        let icon = classify_file_icon(&row.path, row.kind);
        let marker = match row.kind {
            NodeKind::Directory if row.loading => "…",
            NodeKind::Directory if row.expanded => "▾",
            NodeKind::Directory => "▸",
            NodeKind::File => "·",
            NodeKind::Symlink => "↗",
            NodeKind::Other => "?",
        };
        let mut line = div()
            .id(format!("tree:{}", row.path.display()))
            .flex()
            .items_center()
            .gap_2()
            .h(px(27.))
            .pl(px(10. + row.depth as f32 * 16.))
            .pr_2()
            .cursor_pointer()
            .when(row.selected, |line| {
                line.bg(rgb(theme.selected))
                    .border_1()
                    .border_color(rgb(theme.selected_border))
            })
            .child(
                div()
                    .w(px(12.))
                    .text_color(rgb(theme.muted_2))
                    .child(marker),
            )
            .child(file_icon_badge(icon, row.expanded, theme))
            .child(div().flex_1().overflow_hidden().child(row.name));
        line = match row.kind {
            NodeKind::Directory => line.on_click(
                cx.listener(move |this, _, _, cx| this.toggle_directory(path.clone(), cx)),
            ),
            NodeKind::File => line
                .on_click(cx.listener(move |this, _, _, cx| this.preview_file(path.clone(), cx))),
            NodeKind::Symlink | NodeKind::Other => line,
        };

        div()
            .flex()
            .flex_col()
            .child(line)
            .when_some(row.error, |container, error| {
                container.child(
                    div()
                        .pl(px(28. + row.depth as f32 * 16.))
                        .pb_1()
                        .text_color(rgb(theme.error))
                        .child(error),
                )
            })
            .into_any_element()
    }

    fn render_settings(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let preference = self.settings.ui.theme;
        let global_rules = self.settings.global_rules.clone();
        let project_rules = self
            .project
            .as_ref()
            .and_then(|project| self.settings.project(project.project.root()))
            .map(|settings| settings.rules.clone())
            .unwrap_or_default();

        div()
            .flex()
            .flex_col()
            .gap_3()
            .p_3()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_color(rgb(theme.muted)).child("外观 · 主题"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                theme_choice(
                                    "theme-system",
                                    "跟随系统",
                                    preference == ThemePreference::System,
                                    theme,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.set_theme_preference(
                                            ThemePreference::System,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(
                                theme_choice(
                                    "theme-light",
                                    "浅色",
                                    preference == ThemePreference::Light,
                                    theme,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.set_theme_preference(
                                            ThemePreference::Light,
                                            window,
                                            cx,
                                        )
                                    },
                                )),
                            )
                            .child(
                                theme_choice(
                                    "theme-dark",
                                    "深色",
                                    preference == ThemePreference::Dark,
                                    theme,
                                )
                                .on_click(cx.listener(
                                    |this, _, window, cx| {
                                        this.set_theme_preference(ThemePreference::Dark, window, cx)
                                    },
                                )),
                            ),
                    ),
            )
            .child(
                div()
                    .text_color(rgb(theme.muted))
                    .child("项目规则覆盖全局规则；设置仅保存在本机，不写入仓库。"),
            )
            .when_some(self.settings_note.clone(), |panel, note| {
                panel.child(div().text_color(rgb(theme.warning)).child(note))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(div().text_color(rgb(theme.muted)).child("添加规则"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .child(
                                action_button("add-global-hide", "全局隐藏", theme).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.add_rule(RuleScope::Global, RuleAction::Hide, cx)
                                    }),
                                ),
                            )
                            .child(
                                action_button("add-global-show", "全局显示", theme).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.add_rule(RuleScope::Global, RuleAction::Show, cx)
                                    }),
                                ),
                            )
                            .child(
                                action_button("add-project-hide", "项目隐藏", theme).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.add_rule(RuleScope::Project, RuleAction::Hide, cx)
                                    }),
                                ),
                            )
                            .child(
                                action_button("add-project-show", "项目显示", theme).on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.add_rule(RuleScope::Project, RuleAction::Show, cx)
                                    }),
                                ),
                            ),
                    ),
            )
            .child(rule_group(
                "全局规则",
                RuleScope::Global,
                global_rules,
                theme,
                cx,
            ))
            .child(rule_group(
                "当前项目规则",
                RuleScope::Project,
                project_rules,
                theme,
                cx,
            ))
    }

    fn render_editor(&self) -> impl IntoElement {
        let theme = self.theme();
        let content = match &self.preview {
            PreviewView::Empty => div()
                .flex()
                .flex_1()
                .flex_col()
                .items_center()
                .justify_center()
                .gap_2()
                .child(div().child("欢迎使用 X IDEA"))
                .child(
                    div()
                        .text_color(rgb(theme.muted))
                        .child("选择文件后显示只读预览"),
                )
                .into_any_element(),
            PreviewView::Loading(path) => preview_shell(
                path,
                "只读预览",
                div().p_5().text_color(rgb(theme.muted)).child("正在读取…"),
                theme,
            ),
            PreviewView::Text { path, text } => preview_shell(
                path,
                "只读预览",
                div()
                    .id("preview-scroll")
                    .flex_1()
                    .overflow_scroll()
                    .p_5()
                    .font_family("Consolas")
                    .text_size(px(13.))
                    .child(text.clone()),
                theme,
            ),
            PreviewView::Unavailable {
                path,
                reason,
                details,
            } => preview_shell(
                path,
                "无法预览",
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .p_5()
                    .child(div().text_color(rgb(theme.muted)).child(reason.clone()))
                    .child(div().text_color(rgb(theme.muted)).child(details.clone())),
                theme,
            ),
            PreviewView::Error { path, message } => preview_shell(
                path,
                "读取失败",
                div()
                    .p_5()
                    .text_color(rgb(theme.error))
                    .child(message.clone()),
                theme,
            ),
            PreviewView::Deleted(path) => preview_shell(
                path,
                "文件已删除",
                div()
                    .p_5()
                    .text_color(rgb(theme.muted))
                    .child("该文件已在 IDE 外删除。"),
                theme,
            ),
        };

        div()
            .flex()
            .flex_1()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme.editor))
            .child(content)
    }

    fn render_tool_panel(&self) -> impl IntoElement {
        let theme = self.theme();
        div()
            .flex()
            .flex_col()
            .gap_2()
            .h(px(96.))
            .p_3()
            .bg(rgb(theme.background))
            .border_t_1()
            .border_color(rgb(theme.border))
            .text_color(rgb(theme.text))
            .child("构建 · 终端")
            .child(
                div()
                    .text_color(rgb(theme.muted))
                    .child("工具窗口占位，尚无构建或终端功能"),
            )
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let theme = self.theme();
        div()
            .flex()
            .items_center()
            .h(px(25.))
            .px_3()
            .bg(rgb(theme.background))
            .border_t_1()
            .border_color(rgb(theme.border))
            .text_color(rgb(theme.muted))
            .child(self.status.clone())
    }
}

impl Render for Workbench {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.editor))
            .text_color(rgb(theme.text))
            .child(self.render_header(cx))
            .child(
                div()
                    .flex()
                    .flex_1()
                    .overflow_hidden()
                    .child(self.render_project_panel(cx))
                    .child(self.render_editor()),
            )
            .child(self.render_tool_panel())
            .child(self.render_status_bar())
    }
}

fn action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_sm()
        .bg(rgb(theme.raised))
        .hover(move |button| button.bg(rgb(theme.hover)))
        .active(|button| button.opacity(0.8))
        .cursor_pointer()
        .child(label.into())
}

fn theme_choice(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_2()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(if selected {
            theme.accent
        } else {
            theme.border_strong
        }))
        .when(selected, |choice| choice.bg(rgb(theme.accent_soft)))
        .hover(move |choice| choice.bg(rgb(theme.hover)))
        .cursor_pointer()
        .child(label)
}

fn file_icon_badge(icon: FileIconKind, expanded: bool, theme: WorkbenchTheme) -> AnyElement {
    if icon == FileIconKind::Directory {
        return div()
            .flex()
            .items_center()
            .justify_center()
            .w(px(16.))
            .h(px(16.))
            .text_size(px(14.))
            .text_color(rgb(if expanded {
                theme.folder_open
            } else {
                theme.folder
            }))
            .child(if expanded {
                gpui_kit::assets::IconName::FolderOpen
            } else {
                gpui_kit::assets::IconName::Folder
            })
            .into_any_element();
    }
    let color = match icon {
        FileIconKind::Java => theme.java,
        FileIconKind::Rust => theme.rust,
        FileIconKind::Maven | FileIconKind::Gradle => theme.maven,
        FileIconKind::Xml => theme.xml,
        FileIconKind::Json => theme.json,
        FileIconKind::Yaml => theme.yaml,
        FileIconKind::Markdown => theme.markdown,
        FileIconKind::Html => theme.html,
        FileIconKind::Css => theme.css,
        FileIconKind::Text | FileIconKind::Generic | FileIconKind::Symlink => theme.plain,
        FileIconKind::Directory => theme.folder,
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(16.))
        .h(px(16.))
        .rounded(px(3.))
        .border_1()
        .border_color(rgb(color))
        .text_color(rgb(color))
        .text_size(px(8.))
        .font_weight(FontWeight::BOLD)
        .child(icon.label())
        .into_any_element()
}

fn rule_group(
    title: &'static str,
    scope: RuleScope,
    rules: Vec<FilterRule>,
    theme: WorkbenchTheme,
    cx: &mut Context<Workbench>,
) -> AnyElement {
    let empty = rules.is_empty();
    div()
        .flex()
        .flex_col()
        .gap_2()
        .child(title)
        .when(empty, |group| {
            group.child(div().text_color(rgb(theme.muted)).child("暂无规则"))
        })
        .children(rules.into_iter().enumerate().map(|(index, rule)| {
            let action = match rule.action {
                RuleAction::Show => "显示",
                RuleAction::Hide => "隐藏",
            };
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(format!("{action}  {}", rule.path)))
                .child(
                    action_button(format!("remove-rule-{title}-{index}"), "移除", theme).on_click(
                        cx.listener(move |this, _, _, cx| this.remove_rule(scope, index, cx)),
                    ),
                )
        }))
        .into_any_element()
}

fn preview_shell(
    path: &Path,
    state: &str,
    body: impl IntoElement,
    theme: WorkbenchTheme,
) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .flex_col()
        .overflow_hidden()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(42.))
                .px_4()
                .border_b_1()
                .border_color(rgb(theme.border))
                .child(
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| path.display().to_string()),
                )
                .child(
                    div()
                        .text_color(rgb(theme.muted))
                        .child(format!("· {state}")),
                ),
        )
        .child(body)
        .child(
            div()
                .px_4()
                .py_2()
                .border_t_1()
                .border_color(rgb(theme.border))
                .text_color(rgb(theme.muted))
                .child("此界面只能查看文件，编辑尚未实现。"),
        )
        .into_any_element()
}

fn unavailable_reason(reason: PreviewUnavailableReason) -> String {
    match reason {
        PreviewUnavailableReason::TooLarge { size, limit } => {
            format!("文件过大（{size} 字节）；只读预览上限为 {limit} 字节。")
        }
        PreviewUnavailableReason::Binary => "检测到二进制内容，无法以文本预览。".to_owned(),
        PreviewUnavailableReason::UnsupportedEncoding => {
            "文件不是 UTF-8 编码；当前预览不进行有损转换。".to_owned()
        }
    }
}

fn upsert_rule(rules: &mut Vec<FilterRule>, rule: FilterRule) {
    if let Some(existing) = rules.iter_mut().find(|existing| existing.path == rule.path) {
        *existing = rule;
    } else {
        rules.push(rule);
    }
}

fn metadata_details(metadata: &PreviewMetadata) -> String {
    match metadata.modified {
        Some(modified) => format!(
            "{} 字节 · 修改于 {}",
            metadata.size,
            format_timestamp(modified)
        ),
        None => format!("{} 字节 · 修改时间未知", metadata.size),
    }
}

/// Formats a system time as `YYYY-MM-DD HH:MM UTC` without pulling in a date crate.
fn format_timestamp(time: SystemTime) -> String {
    let Ok(since_epoch) = time.duration_since(UNIX_EPOCH) else {
        return "未知".to_owned();
    };
    let total_seconds = since_epoch.as_secs();
    let days = (total_seconds / 86_400) as i64;
    let seconds_of_day = total_seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02} {:02}:{:02} UTC",
        seconds_of_day / 3_600,
        (seconds_of_day % 3_600) / 60
    )
}

fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let day_of_era = z - era * 146_097;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = (day_of_year - (153 * month_index + 2) / 5 + 1) as u32;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    } as u32;
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// Shows a platform path without the Windows verbatim prefix the user never typed.
fn display_path(path: &Path) -> String {
    let text = path.display().to_string();
    match text.strip_prefix(r"\?\UNC\") {
        Some(rest) => format!(r"\{rest}"),
        None => text.strip_prefix(r"\?\").unwrap_or(&text).to_owned(),
    }
}
