use crate::diff_window::{
    DiffWindow, GitDiffMode, RepoDiffContent, RepositoryDiffKey, RepositoryDiffState,
    count_diff_changes, diff_window_options, render_git_side_by_side_diff, render_git_text_diff,
    render_repo_diff_body, step_diff_index,
};
use crate::file_icons::{FileIconKind, classify_file_icon};
use crate::git_log::{
    BranchMenuGroup, ChangedFileRow, DisplayRefBadge, LOG_DETAILS_TOP_HEIGHT_DEFAULT,
    LOG_DETAILS_TOP_HEIGHT_MAX, LOG_DETAILS_TOP_HEIGHT_MIN, LOG_DETAILS_WIDTH_DEFAULT,
    LOG_DETAILS_WIDTH_MAX, LOG_DETAILS_WIDTH_MIN, LOG_REFS_WIDTH_DEFAULT, LOG_REFS_WIDTH_MAX,
    LOG_REFS_WIDTH_MIN, build_changed_files_tree, change_kind_color, clamp_log_details_top_height,
    clamp_log_details_width, clamp_log_refs_width, collect_branch_menu_groups,
    collect_changed_file_dir_keys, collect_favorite_branch_refs, compact_ref_badges,
    compute_top_stems, filter_branch_refs, format_commit_timestamp, git_change_short_name,
    is_favorite_branch_ref, is_hidden_log_file, render_commit_graph_row,
};
use crate::layout::{
    BOTTOM_HEIGHT_MAX, BOTTOM_HEIGHT_MIN, GIT_CHANGES_WIDTH_DEFAULT, GIT_CHANGES_WIDTH_MAX,
    GIT_CHANGES_WIDTH_MIN, PROJECT_WIDTH_MAX, PROJECT_WIDTH_MIN, SETTINGS_DIALOG_DEFAULT_HEIGHT,
    SETTINGS_DIALOG_DEFAULT_WIDTH, clamp_bottom_height, clamp_git_changes_width,
    clamp_project_width, clamp_settings_dialog_size, resize_centered_settings_dialog,
};
use crate::preview_tabs::PreviewTabs;
use crate::settings_flow::{
    RuleEffect, SaveOutcome, Scope as SettingsScope, SettingsSession, build_rule, move_rule,
    rule_effect, search_matches,
};
use crate::theme::{ThemeKind, WorkbenchTheme, resolve_theme};
use gpui_kit::assets::IconName;
use gpui_kit::base::{ScrollbarMode, ScrollbarStyles, Theme as ScrollbarTheme};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::cell::Cell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use x_idea_workspace::{
    DirectoryEntry, NodeKind, NormalizedPath, Preview, PreviewContent, PreviewMetadata,
    PreviewUnavailableReason, Project, ProjectSettings, ProjectSettingsStore, RecentProject,
    RecentProjects, RecentProjectsLoad, RecentProjectsStore, RuleAction, SettingsStore,
    ThemePreference, WatchBatch, WatchSuppression, WorkspaceSettings, WorkspaceWatcher,
    load_preview,
};

/// What a window is for. The launcher and the workbench are separate windows so each can
/// open at its own size and centred on the display.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum WorkbenchMode {
    Welcome,
    Workbench,
}

pub(crate) struct LoadedProject {
    pub(crate) project: Arc<Project>,
    pub(crate) root: PathBuf,
    pub(crate) branch: Option<String>,
    pub(crate) root_children: Vec<DirectoryEntry>,
    pub(crate) watcher: WorkspaceWatcher,
    pub(crate) settings_store: ProjectSettingsStore,
    pub(crate) settings: ProjectSettings,
}

/// Launcher window: compact, centred, no project.
pub fn welcome_window_options(cx: &mut App) -> WindowOptions {
    window_options(cx, 900., 600.)
}

/// Workbench window: the size a project needs, also centred at creation.
pub fn project_window_options(cx: &mut App) -> WindowOptions {
    window_options(cx, 1400., 900.)
}

fn window_options(cx: &mut App, width: f32, height: f32) -> WindowOptions {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(width), px(height)),
            cx,
        ))),
        window_min_size: Some(size(px(720.), px(480.))),
        ..WindowOptions::default()
    };
    #[cfg(target_os = "windows")]
    {
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("X IDEA".into()),
                appears_transparent: true,
                ..TitlebarOptions::default()
            }),
            ..options
        }
    }
    #[cfg(target_os = "macos")]
    {
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("X IDEA".into()),
                appears_transparent: true,
                traffic_light_position: Some(point(px(14.), px(14.))),
            }),
            // 应用自主接管 40px 顶栏拖动与双击缩放，避免 AppKit 仅识别顶部 28px 且消除单击延迟
            app_owns_titlebar_drag: true,
            ..options
        }
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        options
    }
}

/// Pages that exist in the dialog. Everything else is a disabled placeholder in the nav.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsPage {
    Appearance,
    FileVisibility,
}

impl SettingsPage {
    const fn breadcrumb(self) -> (&'static str, &'static str) {
        match self {
            Self::Appearance => ("外观与行为", "外观"),
            Self::FileVisibility => ("项目与文件", "文件可见性"),
        }
    }
}

const APP_ICON_DARK_PNG: &[u8] = include_bytes!("../assets/icon-dark-128.png");
const APP_ICON_LIGHT_PNG: &[u8] = include_bytes!("../assets/icon-light-128.png");

fn app_brand_icon(kind: ThemeKind) -> Arc<Image> {
    use std::sync::OnceLock;
    static DARK: OnceLock<Arc<Image>> = OnceLock::new();
    static LIGHT: OnceLock<Arc<Image>> = OnceLock::new();
    match kind {
        ThemeKind::Dark => DARK
            .get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    APP_ICON_DARK_PNG.to_vec(),
                ))
            })
            .clone(),
        ThemeKind::Light => LIGHT
            .get_or_init(|| {
                Arc::new(Image::from_bytes(
                    ImageFormat::Png,
                    APP_ICON_LIGHT_PNG.to_vec(),
                ))
            })
            .clone(),
    }
}

/// Documented placeholder categories. They stay visible but cannot be opened.
const UNAVAILABLE_CATEGORIES: &[&str] = &["快捷键", "插件", "版本控制", "工具", "高级设置"];

pub struct Workbench {
    mode: WorkbenchMode,
    window_handle: AnyWindowHandle,
    recent_store: Option<RecentProjectsStore>,
    recent: RecentProjects,
    recent_unavailable: BTreeSet<PathBuf>,
    recent_status: Option<String>,
    recent_check_request: u64,
    welcome_search: Entity<InputState>,
    _welcome_search_subscription: Subscription,
    welcome_opening: Option<WelcomeOpening>,
    welcome_error: Option<String>,
    recent_menu: Option<PathBuf>,
    project: Option<ProjectView>,
    tabs: PreviewTabs,
    preview: PreviewView,
    project_visible: bool,
    bottom_tool: Option<BottomTool>,
    workspace_zoom: WorkspaceZoom,
    #[cfg(target_os = "macos")]
    titlebar_dragging: bool,
    menu_open: bool,
    #[cfg(target_os = "windows")]
    open_menu: Option<MainMenu>,
    alt_pressed: bool,
    settings_store: Option<SettingsStore>,
    project_settings_store: Option<ProjectSettingsStore>,
    settings: WorkspaceSettings,
    project_settings: ProjectSettings,
    settings_session: Option<SettingsSession>,
    settings_session_id: u64,
    settings_open: bool,
    settings_notes: Vec<String>,
    settings_saving: bool,
    settings_confirm_discard: bool,
    settings_page: SettingsPage,
    settings_search: Entity<InputState>,
    _settings_search_subscription: Subscription,
    rule_input: Entity<InputState>,
    _rule_input_subscription: Subscription,
    rule_editor: Option<RuleEditor>,
    settings_dialog_width: f32,
    settings_dialog_height: f32,
    gear_menu_open: bool,
    system_dark: bool,
    status: String,
    generation: u64,
    branch_refresh: BranchRefreshState,
    preview_request: u64,
    directory_request: u64,
    filter_request: u64,
    watch_sender: Option<smol::channel::Sender<WatchBatch>>,
    watch_suppression: Option<WatchSuppression>,
    watch_stop: Option<Arc<AtomicBool>>,
    watch_task: Option<Task<()>>,
    branch_refresh_task: Option<Task<()>>,
    git_panel: GitPanelState,
    git_log: GitLogState,
    log_ref_search: Entity<InputState>,
    _log_ref_search_subscription: Subscription,
    log_text_search: Entity<InputState>,
    _log_text_search_subscription: Subscription,
    log_branch_input: Entity<InputState>,
    _log_branch_input_subscription: Subscription,
    log_author_input: Entity<InputState>,
    _log_author_input_subscription: Subscription,
    log_path_input: Entity<InputState>,
    _log_path_input_subscription: Subscription,
    repo_diff_tab: Option<RepositoryDiffState>,
    repo_diff_tab_active: bool,
    repo_diff_request: u64,
    diff_in_separate_window: bool,
    diff_window: Option<(AnyWindowHandle, Entity<DiffWindow>)>,
    theme_kind: ThemeKind,
    _appearance_subscription: Subscription,
    _activation_subscription: Subscription,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum WorkspaceZoom {
    #[default]
    Normal,
    /// Double-clicked Editor Tab / Tab bar: hides Project & bottom tool window (IDEA Hide All Tool Windows).
    EditorMaximized {
        saved_project_visible: bool,
        saved_bottom_tool: Option<BottomTool>,
    },
    /// Double-clicked Bottom Tool Window header: bottom tool fills workbench height (IDEA Maximize Tool Window).
    BottomMaximized,
}

impl WorkspaceZoom {
    fn toggle_editor_maximize(
        &mut self,
        project_visible: &mut bool,
        bottom_tool: &mut Option<BottomTool>,
    ) {
        match *self {
            Self::EditorMaximized {
                saved_project_visible,
                saved_bottom_tool,
            } => {
                *project_visible = saved_project_visible;
                *bottom_tool = saved_bottom_tool;
                *self = Self::Normal;
            }
            Self::Normal | Self::BottomMaximized => {
                if *project_visible || bottom_tool.is_some() {
                    *self = Self::EditorMaximized {
                        saved_project_visible: *project_visible,
                        saved_bottom_tool: *bottom_tool,
                    };
                    *project_visible = false;
                    *bottom_tool = None;
                } else {
                    *project_visible = true;
                    *self = Self::Normal;
                }
            }
        }
    }

    fn toggle_bottom_maximize(&mut self, bottom_tool: Option<BottomTool>) {
        if bottom_tool.is_none() {
            return;
        }
        *self = match *self {
            Self::BottomMaximized => Self::Normal,
            Self::Normal | Self::EditorMaximized { .. } => Self::BottomMaximized,
        };
    }

    fn toggle_project_panel(&mut self, project_visible: &mut bool) {
        match *self {
            Self::BottomMaximized | Self::EditorMaximized { .. } => {
                *self = Self::Normal;
                *project_visible = true;
            }
            Self::Normal => {
                *project_visible = !*project_visible;
            }
        }
    }

    fn toggle_bottom_tool(&mut self, bottom_tool: &mut Option<BottomTool>, tool: BottomTool) {
        if *bottom_tool == Some(tool) {
            *bottom_tool = None;
            if *self == Self::BottomMaximized {
                *self = Self::Normal;
            }
        } else {
            *bottom_tool = Some(tool);
            if matches!(*self, Self::EditorMaximized { .. }) {
                *self = Self::Normal;
            }
        }
    }

    fn on_bottom_tool_closed(&mut self) {
        if *self == Self::BottomMaximized {
            *self = Self::Normal;
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct WelcomeOpening {
    name: String,
    path: String,
}

impl WelcomeOpening {
    fn from_path(path: &Path) -> Self {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| display_path(path));
        Self {
            name,
            path: display_path(path),
        }
    }
}

#[derive(Default)]
struct BranchRefreshState {
    epoch: u64,
    in_flight: bool,
}

impl BranchRefreshState {
    fn release(&mut self) {
        self.epoch += 1;
        self.in_flight = false;
    }

    fn start(&mut self) -> Option<u64> {
        if self.in_flight {
            return None;
        }
        self.in_flight = true;
        Some(self.epoch)
    }

    fn is_current(&self, epoch: u64) -> bool {
        self.epoch == epoch
    }

    fn complete(&mut self, epoch: u64) -> bool {
        if !self.is_current(epoch) {
            return false;
        }
        self.in_flight = false;
        true
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GitSelection {
    path: PathBuf,
    orig_path: Option<PathBuf>,
    group: x_idea_git::StatusGroup,
    base: x_idea_git::DiffBase,
}

enum GitStatusView {
    Idle,
    Loading,
    Ready(x_idea_git::StatusSnapshot),
    NotRepository,
    Stale,
    Error(String),
}

enum GitDiffView {
    Empty,
    Loading,
    Ready(Box<x_idea_git::DiffSnapshot>),
    Stale,
    Unavailable(String),
    Error(String),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum GitPanelTab {
    #[default]
    LocalChanges,
    Log,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum LogFilterMenu {
    Branch,
    User,
    Date,
    Paths,
}

enum GitLogRefsView {
    Idle,
    Loading,
    Ready(x_idea_git::LogRefsSnapshot),
    NotRepository,
    Error(String),
}

enum GitLogCommitsView {
    Idle,
    Loading,
    Ready,
    NotRepository,
    Error(String),
}

enum GitCommitDetailsView {
    Empty,
    Loading,
    Ready(Box<x_idea_git::CommitDetails>),
    Error(String),
}

enum GitCommitBranchesView {
    Idle,
    Loading,
    Ready(Vec<String>),
    Error(String),
}

struct GitLogState {
    epoch: u64,
    refs_request: u64,
    refs: GitLogRefsView,
    commits_request: u64,
    commits_in_flight: bool,
    commits_view: GitLogCommitsView,
    commits: Vec<x_idea_git::CommitSummary>,
    graph_rows: Vec<x_idea_git::GraphRow>,
    top_stems: Vec<bool>,
    has_more: bool,
    next_cursor: Option<x_idea_git::LogCursor>,
    is_shallow: bool,
    scope: x_idea_git::LogRefScope,
    author_filter: Option<String>,
    path_filter: Option<String>,
    known_authors: Vec<(String, String)>,
    regex: bool,
    case_sensitive: bool,
    date: x_idea_git::LogDateFilter,
    open_filter_menu: Option<LogFilterMenu>,
    branch_submenu: Option<BranchMenuGroup>,
    branch_favorites_added: BTreeSet<String>,
    branch_favorites_removed: BTreeSet<String>,
    branch_submenu_scroll: UniformListScrollHandle,
    branch_search_scroll: UniformListScrollHandle,
    selected_oid: Option<String>,
    selected_changed_path: Option<PathBuf>,
    details_request: u64,
    details: GitCommitDetailsView,
    branches_request: u64,
    branches: GitCommitBranchesView,
    expand_branches: bool,
    show_branches_pane: bool,
    show_details_pane: bool,
    group_changed_files_by_dir: bool,
    collapsed_ref_groups: [bool; 3],
    collapsed_changed_dirs: BTreeSet<String>,
    refs_width: u16,
    details_width: u16,
    details_top_height: u16,
    scroll_handle: UniformListScrollHandle,
}

impl Default for GitLogState {
    fn default() -> Self {
        Self {
            epoch: 1,
            refs_request: 0,
            refs: GitLogRefsView::Idle,
            commits_request: 0,
            commits_in_flight: false,
            commits_view: GitLogCommitsView::Idle,
            commits: Vec::new(),
            graph_rows: Vec::new(),
            top_stems: Vec::new(),
            has_more: false,
            next_cursor: None,
            is_shallow: false,
            scope: x_idea_git::LogRefScope::All,
            author_filter: None,
            path_filter: None,
            known_authors: Vec::new(),
            regex: false,
            case_sensitive: false,
            date: x_idea_git::LogDateFilter::All,
            open_filter_menu: None,
            branch_submenu: None,
            branch_favorites_added: BTreeSet::new(),
            branch_favorites_removed: BTreeSet::new(),
            branch_submenu_scroll: UniformListScrollHandle::new(),
            branch_search_scroll: UniformListScrollHandle::new(),
            selected_oid: None,
            selected_changed_path: None,
            details_request: 0,
            details: GitCommitDetailsView::Empty,
            branches_request: 0,
            branches: GitCommitBranchesView::Idle,
            expand_branches: false,
            show_branches_pane: true,
            show_details_pane: true,
            group_changed_files_by_dir: true,
            collapsed_ref_groups: [false; 3],
            collapsed_changed_dirs: BTreeSet::new(),
            refs_width: LOG_REFS_WIDTH_DEFAULT,
            details_width: LOG_DETAILS_WIDTH_DEFAULT,
            details_top_height: LOG_DETAILS_TOP_HEIGHT_DEFAULT,
            scroll_handle: UniformListScrollHandle::new(),
        }
    }
}

impl GitLogState {
    fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self {
            epoch,
            ..Self::default()
        };
    }

    fn clear_commit_selection(&mut self) {
        self.selected_oid = None;
        self.selected_changed_path = None;
        self.details_request = self.details_request.wrapping_add(1);
        self.details = GitCommitDetailsView::Empty;
        self.branches_request = self.branches_request.wrapping_add(1);
        self.branches = GitCommitBranchesView::Idle;
        self.expand_branches = false;
        self.collapsed_changed_dirs.clear();
    }

    fn rebuild_graph(&mut self) {
        self.graph_rows = x_idea_git::compute_commit_graph(&self.commits);
        self.top_stems = compute_top_stems(&self.graph_rows);
    }
}

struct GitPanelState {
    epoch: u64,
    active_tab: GitPanelTab,
    status_request: u64,
    status_in_flight: bool,
    status: GitStatusView,
    selected: Option<GitSelection>,
    diff_request: u64,
    diff_in_flight: bool,
    diff: GitDiffView,
    refresh_diff_requested: bool,
    collapsed_groups: [bool; 4],
    changes_width: u16,
    show_diff_preview: bool,
    diff_mode: GitDiffMode,
    active_diff_index: usize,
}

impl Default for GitPanelState {
    fn default() -> Self {
        Self {
            epoch: 1,
            active_tab: GitPanelTab::LocalChanges,
            status_request: 0,
            status_in_flight: false,
            status: GitStatusView::Idle,
            selected: None,
            diff_request: 0,
            diff_in_flight: false,
            diff: GitDiffView::Empty,
            refresh_diff_requested: false,
            collapsed_groups: [false; 4],
            changes_width: GIT_CHANGES_WIDTH_DEFAULT,
            show_diff_preview: true,
            diff_mode: GitDiffMode::SideBySide,
            active_diff_index: 0,
        }
    }
}

impl GitPanelState {
    fn reset(&mut self) {
        let epoch = self.epoch.wrapping_add(1);
        *self = Self {
            epoch,
            ..Self::default()
        };
    }

    fn clear_selection(&mut self) {
        self.selected = None;
        self.diff_request = self.diff_request.wrapping_add(1);
        self.diff_in_flight = false;
        self.diff = GitDiffView::Empty;
        self.active_diff_index = 0;
    }
}

struct ProjectView {
    project: Arc<Project>,
    root: PathBuf,
    name: String,
    branch: Option<String>,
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum BottomTool {
    Problems,
    Build,
    Terminal,
    Git,
}

impl BottomTool {
    const fn label(self) -> &'static str {
        match self {
            Self::Problems => "Problems",
            Self::Build => "Build",
            Self::Terminal => "Terminal",
            Self::Git => "Git",
        }
    }
}

#[derive(Default)]
enum PreviewView {
    #[default]
    Empty,
    Loading,
    Text {
        text: SharedString,
        details: String,
    },
    Unavailable {
        reason: String,
        details: String,
    },
    Error {
        message: String,
    },
    Deleted,
}

enum PreviewOutcome {
    Loaded(Preview),
    Missing,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RuleScope {
    Global,
    Project,
}

impl RuleScope {
    const fn settings_scope(self) -> SettingsScope {
        match self {
            Self::Global => SettingsScope::Global,
            Self::Project => SettingsScope::Project,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Global => "全局",
            Self::Project => "项目",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct RuleEditor {
    scope: RuleScope,
    action: RuleAction,
}

#[derive(Clone)]
struct RuleDrag {
    scope: RuleScope,
    index: usize,
    label: String,
    background: u32,
    border: u32,
    text: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum SettingsResizeEdge {
    Right,
    Bottom,
    BottomRight,
}

#[derive(Clone)]
struct SettingsResizeDrag {
    edge: SettingsResizeEdge,
    start: Rc<Cell<Option<Point<Pixels>>>>,
    width: f32,
    height: f32,
}

struct SettingsResizePreview;

impl Render for SettingsResizePreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}

impl Render for RuleDrag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_3()
            .py_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(self.border))
            .bg(rgb(self.background))
            .text_color(rgb(self.text))
            .child(self.label.clone())
    }
}

impl Workbench {
    /// Launcher window. It owns no project and opens one in a new workbench window.
    pub fn welcome(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::new(WorkbenchMode::Welcome, window, cx)
    }

    /// Workbench window created from a fully loaded project, so the window appears ready.
    pub fn for_project(loaded: LoadedProject, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut workbench = Self::new(WorkbenchMode::Workbench, window, cx);
        workbench.adopt_project(loaded, cx);
        workbench
    }

    fn new(mode: WorkbenchMode, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let settings_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索设置"));
        let search_subscription = cx.subscribe(&settings_search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let rule_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如 **/*.log 或 build/**"));
        let rule_input_subscription = cx.subscribe(&rule_input, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let settings_store = SettingsStore::for_x_idea().ok();
        let recent_store = RecentProjectsStore::for_x_idea().ok();
        let welcome_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索最近项目"));
        let welcome_search_subscription =
            cx.subscribe(&welcome_search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let log_ref_search = cx.new(|cx| InputState::new(window, cx).placeholder("搜索分支或引用"));
        let log_ref_search_subscription =
            cx.subscribe(&log_ref_search, |_, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let log_text_search =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索提交说明或哈希"));
        let log_text_search_subscription =
            cx.subscribe(&log_text_search, |workbench, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    workbench.request_git_log_page(false, cx);
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let log_branch_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索分支或标签…"));
        let log_branch_input_subscription =
            cx.subscribe(&log_branch_input, |workbench, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let query = workbench
                        .log_branch_input
                        .read(cx)
                        .value()
                        .trim()
                        .to_owned();
                    if let GitLogRefsView::Ready(snapshot) = &workbench.git_log.refs {
                        if let Some(first) = filter_branch_refs(snapshot, &query).into_iter().next()
                        {
                            workbench.git_log.scope = x_idea_git::LogRefScope::Ref(first.full_name);
                            workbench.git_log.open_filter_menu = None;
                            workbench.git_log.branch_submenu = None;
                            workbench.request_git_log_page(false, cx);
                            cx.notify();
                        }
                    }
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let log_author_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索作者名或邮箱…"));
        let log_author_input_subscription =
            cx.subscribe(&log_author_input, |workbench, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let value = workbench
                        .log_author_input
                        .read(cx)
                        .value()
                        .trim()
                        .to_owned();
                    workbench.git_log.author_filter = (!value.is_empty()).then_some(value);
                    workbench.git_log.open_filter_menu = None;
                    workbench.request_git_log_page(false, cx);
                    cx.notify();
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let log_path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入目录或文件路径…"));
        let log_path_input_subscription =
            cx.subscribe(&log_path_input, |workbench, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    let value = workbench.log_path_input.read(cx).value().trim().to_owned();
                    workbench.git_log.path_filter = (!value.is_empty()).then_some(value);
                    workbench.git_log.open_filter_menu = None;
                    workbench.request_git_log_page(false, cx);
                    cx.notify();
                } else if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let settings = WorkspaceSettings::default();
        let status = match &settings_store {
            Some(_) => "准备就绪 · 请选择项目目录".to_owned(),
            None => "设置目录不可用：本次更改只在当前运行内生效。".to_owned(),
        };

        let system_dark = matches!(
            window.appearance(),
            gpui_kit::WindowAppearance::Dark | gpui_kit::WindowAppearance::VibrantDark
        );
        let theme_kind = resolve_theme(settings.ui.theme, window.appearance());
        sync_scrollbar_theme(cx, theme_kind);
        let appearance_subscription =
            cx.observe_window_appearance(window, |workbench, window, cx| {
                let dark = matches!(
                    window.appearance(),
                    gpui_kit::WindowAppearance::Dark | gpui_kit::WindowAppearance::VibrantDark
                );
                workbench.system_dark = dark;
                if workbench.settings.ui.theme == ThemePreference::System {
                    let next = resolve_theme(ThemePreference::System, window.appearance());
                    if next != workbench.theme_kind {
                        workbench.theme_kind = next;
                        sync_scrollbar_theme(cx, next);
                        workbench.sync_diff_window_theme(cx);
                        cx.notify();
                    }
                }
            });

        // The menu bar is application-wide but describes the active window.
        let activation_subscription = cx.observe_window_activation(window, |workbench, _, cx| {
            crate::menus::install(cx, workbench.menu_scope());
            workbench.refresh_branch(cx);
            if workbench.bottom_tool == Some(BottomTool::Git) {
                workbench.git_panel.refresh_diff_requested = true;
                workbench.refresh_git_status(cx);
            }
        });
        let window_handle = window.window_handle();
        let mut workbench = Self {
            mode,
            window_handle,
            recent_store,
            recent: RecentProjects::default(),
            recent_unavailable: BTreeSet::new(),
            recent_status: None,
            recent_check_request: 0,
            welcome_search,
            _welcome_search_subscription: welcome_search_subscription,
            welcome_opening: None,
            welcome_error: None,
            recent_menu: None,
            project: None,
            tabs: PreviewTabs::default(),
            preview: PreviewView::Empty,
            project_visible: true,
            bottom_tool: None,
            workspace_zoom: WorkspaceZoom::Normal,
            #[cfg(target_os = "macos")]
            titlebar_dragging: false,
            menu_open: false,
            #[cfg(target_os = "windows")]
            open_menu: None,
            alt_pressed: false,
            settings_store,
            project_settings_store: None,
            settings,
            project_settings: ProjectSettings::default(),
            settings_session: None,
            settings_session_id: 0,
            settings_open: false,
            settings_notes: Vec::new(),
            settings_saving: false,
            settings_confirm_discard: false,
            settings_page: SettingsPage::Appearance,
            settings_search,
            _settings_search_subscription: search_subscription,
            rule_input,
            _rule_input_subscription: rule_input_subscription,
            rule_editor: None,
            settings_dialog_width: SETTINGS_DIALOG_DEFAULT_WIDTH,
            settings_dialog_height: SETTINGS_DIALOG_DEFAULT_HEIGHT,
            gear_menu_open: false,
            system_dark,
            status,
            generation: 0,
            branch_refresh: BranchRefreshState::default(),
            preview_request: 0,
            directory_request: 0,
            filter_request: 0,
            watch_sender: None,
            watch_suppression: None,
            watch_stop: None,
            watch_task: None,
            branch_refresh_task: None,
            git_panel: GitPanelState::default(),
            git_log: GitLogState::default(),
            log_ref_search,
            _log_ref_search_subscription: log_ref_search_subscription,
            log_text_search,
            _log_text_search_subscription: log_text_search_subscription,
            log_branch_input,
            _log_branch_input_subscription: log_branch_input_subscription,
            log_author_input,
            _log_author_input_subscription: log_author_input_subscription,
            log_path_input,
            _log_path_input_subscription: log_path_input_subscription,
            repo_diff_tab: None,
            repo_diff_tab_active: false,
            repo_diff_request: 0,
            diff_in_separate_window: false,
            diff_window: None,
            theme_kind,
            _appearance_subscription: appearance_subscription,
            _activation_subscription: activation_subscription,
        };
        if let Some(store) = workbench.settings_store.clone() {
            // Settings are read off the UI thread: the window is usable with defaults meanwhile.
            let loader = store.clone();
            let task = cx
                .background_executor()
                .spawn(async move { loader.load().map_err(|error| error.to_string()) });
            cx.spawn(async move |this, cx| {
                let result = task.await;
                let _ = this.update(cx, |workbench, cx| {
                    workbench.apply_loaded_settings(result, cx);
                });
            })
            .detach();
            // Only the exact legacy X IDEA path is removed; settings are not imported from it.
            cx.background_executor()
                .spawn(async move {
                    let _ = store.remove_legacy_json();
                })
                .detach();
        }
        if mode == WorkbenchMode::Welcome {
            workbench.load_recent_projects(cx);
        }
        workbench
    }

    fn menu_scope(&self) -> crate::menus::MenuScope {
        match self.mode {
            WorkbenchMode::Welcome => crate::menus::MenuScope::Welcome,
            WorkbenchMode::Workbench => crate::menus::MenuScope::Workbench,
        }
    }

    fn theme(&self) -> WorkbenchTheme {
        WorkbenchTheme::for_kind(self.theme_kind)
    }

    fn current_appearance(&self) -> gpui_kit::WindowAppearance {
        if self.system_dark {
            gpui_kit::WindowAppearance::Dark
        } else {
            gpui_kit::WindowAppearance::Light
        }
    }

    fn apply_loaded_settings(
        &mut self,
        result: Result<x_idea_workspace::SettingsLoad, String>,
        cx: &mut Context<Self>,
    ) {
        // A dialog opened before the load finished owns the current values; never overwrite it.
        if self.settings_session.is_some() {
            return;
        }
        match result {
            Ok(load) => {
                self.settings = load.settings;
                self.theme_kind = resolve_theme(self.settings.ui.theme, self.current_appearance());
                sync_scrollbar_theme(cx, self.theme_kind);
                if let Some(backup) = load.recovered_backup {
                    self.status =
                        format!("设置已恢复为默认值；损坏文件备份到 {}", backup.display());
                }
            }
            Err(error) => {
                self.status = format!("设置读取失败：{error}");
            }
        }
        cx.notify();
    }

    fn set_theme_preference(
        &mut self,
        preference: ThemePreference,
        _window: &Window,
        cx: &mut Context<Self>,
    ) {
        // Theme is a draft change: it previews immediately and only persists on apply.
        self.settings.ui.theme = preference;
        self.theme_kind = resolve_theme(preference, self.current_appearance());
        sync_scrollbar_theme(cx, self.theme_kind);
        self.sync_diff_window_theme(cx);
        self.settings_notes.clear();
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
                    let message = format!("无法打开目录选择器：{error}");
                    if workbench.mode == WorkbenchMode::Welcome {
                        workbench.welcome_error = Some(message);
                    } else {
                        workbench.status = message;
                    }
                    cx.notify();
                });
            }
            Err(error) => {
                let _ = this.update(cx, |workbench, cx| {
                    let message = format!("目录选择器已关闭：{error}");
                    if workbench.mode == WorkbenchMode::Welcome {
                        workbench.welcome_error = Some(message);
                    } else {
                        workbench.status = message;
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Drops everything that belongs to the open project; the window, theme and settings stay.
    fn release_project(&mut self) {
        self.generation += 1;
        self.branch_refresh.release();
        self.settings_open = false;
        self.settings_session = None;
        self.settings_confirm_discard = false;
        self.settings_notes.clear();
        self.menu_open = false;
        self.tabs.clear();
        self.preview = PreviewView::Empty;
        self.project_visible = true;
        self.bottom_tool = None;
        self.workspace_zoom = WorkspaceZoom::Normal;
        self.project = None;
        self.project_settings_store = None;
        self.project_settings = ProjectSettings::default();
        // Stop the previous project's watcher thread instead of leaking it.
        if let Some(stop) = self.watch_stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.watch_sender = None;
        self.watch_suppression = None;
        self.watch_task = None;
        self.branch_refresh_task = None;
        self.git_panel.reset();
        self.git_log.reset();
        self.repo_diff_tab = None;
        self.repo_diff_tab_active = false;
        self.repo_diff_request = self.repo_diff_request.wrapping_add(1);
    }

    /// Leaves the workbench for the welcome screen: a new launcher window replaces this one, so
    /// both windows can open at their own size and centred on the display.
    fn close_project(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.project.is_none() {
            return;
        }
        // Stop the watcher and drop the project before this window goes away.
        self.close_diff_window(cx);
        self.release_project();
        let replace = window.window_handle();
        let options = welcome_window_options(cx);
        Self::swap_window(cx, replace, options, |window, cx| {
            cx.new(|cx| Workbench::welcome(window, cx))
        });
    }

    /// Opens the replacement window first and only then closes this one, so the application
    /// never drops to zero windows and never leaves the user without feedback on failure.
    fn swap_window(
        cx: &mut Context<Self>,
        replace: AnyWindowHandle,
        options: WindowOptions,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<Workbench> + 'static,
    ) {
        let task = gpui_kit::open_window(options, cx, build);
        cx.spawn(async move |this, cx| match task.await {
            Ok(_) => {
                let _ = replace.update(cx, |_, window, _| window.remove_window());
            }
            Err(error) => {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("无法打开新窗口：{error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn load_recent_projects(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.recent_store.clone() else {
            self.recent_status = Some("最近项目目录不可用，本次记录不会保存。".to_owned());
            return;
        };
        let task = cx
            .background_executor()
            .spawn(async move { store.load().map_err(|error| error.to_string()) });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.apply_loaded_recent(result, cx)
            });
        })
        .detach();
    }

    fn apply_loaded_recent(
        &mut self,
        result: Result<RecentProjectsLoad, String>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(load) => {
                self.recent = load.projects;
                self.recent_status = load.recovered_backup.map(|backup| {
                    format!("最近项目记录已重置；损坏文件备份到 {}", backup.display())
                });
            }
            Err(error) => {
                self.recent = RecentProjects::default();
                self.recent_status = Some(format!("最近项目读取失败：{error}"));
            }
        }
        self.refresh_recent_availability(cx);
        cx.notify();
    }

    /// Directory checks run off the UI thread; a stale answer never overwrites a newer one.
    fn refresh_recent_availability(&mut self, cx: &mut Context<Self>) {
        self.recent_check_request += 1;
        let request = self.recent_check_request;
        if self.recent.projects.is_empty() {
            self.recent_unavailable.clear();
            return;
        }
        let paths = self
            .recent
            .projects
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let task = cx.background_executor().spawn(async move {
            paths
                .into_iter()
                .filter(|path| !path.is_dir())
                .collect::<BTreeSet<PathBuf>>()
        });
        cx.spawn(async move |this, cx| {
            let unavailable = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if request != workbench.recent_check_request {
                    return;
                }
                if workbench.recent_unavailable != unavailable {
                    workbench.recent_unavailable = unavailable;
                    cx.notify();
                }
            });
        })
        .detach();
    }

    /// Only a successful open is recorded, and it refreshes the entry instead of duplicating it.
    fn record_recent_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let opened_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|elapsed| elapsed.as_secs())
            .unwrap_or_default();
        self.recent.record(path, opened_at);
        if let Some(entry) = self.recent.projects.first() {
            let opened = entry.path.clone();
            self.recent_unavailable.remove(&opened);
        }
        self.persist_recent(cx);
    }

    fn persist_recent(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.recent_store.clone() else {
            return;
        };
        let projects = self.recent.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.save(&projects).map_err(|error| error.to_string()) })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.recent_status = Some(format!("最近项目保存失败：{error}"));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn remove_recent_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.recent_menu = None;
        if self.recent.remove(&path) {
            self.recent_unavailable.remove(&path);
            self.persist_recent(cx);
        }
        cx.notify();
    }

    fn open_recent_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.recent_menu = None;
        self.begin_open_project(path, cx);
    }

    fn cancel_welcome_open(&mut self, cx: &mut Context<Self>) {
        if self.welcome_opening.take().is_some() {
            self.generation += 1;
            cx.notify();
        }
    }

    /// Loads a project off the UI thread. The launcher hands the result to a new workbench
    /// window; an open workbench replaces its own project in place.
    fn begin_open_project(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.generation += 1;
        let generation = self.generation;
        self.recent_menu = None;
        if self.mode == WorkbenchMode::Welcome {
            self.welcome_error = None;
            self.welcome_opening = Some(WelcomeOpening::from_path(&path));
        } else {
            self.status = format!("正在打开 {}…", path.display());
        }
        cx.notify();
        let global_rules = self.settings.global_rules.clone();
        let picked = path.clone();
        let task = cx.background_executor().spawn(async move {
            let normalized = NormalizedPath::canonicalize_directory(&picked)
                .map_err(|error| error.to_string())?;
            let settings_store = ProjectSettingsStore::for_project(normalized.as_path());
            let settings = settings_store
                .load()
                .map_err(|error| error.to_string())?
                .settings;
            let project = Arc::new(
                Project::with_rules(&picked, global_rules, settings.rules.clone())
                    .map_err(|error| error.to_string())?,
            );
            let root = project.root().as_path().to_path_buf();
            let branch = branch_label(x_idea_git::current_head(&root));
            // Start watching before the first snapshot so changes made during the initial read
            // are either observed here or queued for the consumer.
            let watcher = WorkspaceWatcher::start(&root).map_err(|error| error.to_string())?;
            let mut root_children = project
                .read_root_children()
                .map_err(|error| error.to_string())?;
            if watcher
                .try_recv()
                .ok()
                .flatten()
                .is_some_and(|batch| !batch.is_empty())
            {
                root_children = project
                    .read_root_children()
                    .map_err(|error| error.to_string())?;
            }
            Ok::<_, String>(LoadedProject {
                project,
                root,
                branch,
                root_children,
                watcher,
                settings_store,
                settings,
            })
        });

        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation {
                    return;
                }
                match result {
                    Ok(loaded) if workbench.mode == WorkbenchMode::Welcome => {
                        let replace = workbench.window_handle;
                        let options = project_window_options(cx);
                        Self::swap_window(cx, replace, options, move |window, cx| {
                            cx.new(move |cx| Workbench::for_project(loaded, window, cx))
                        });
                    }
                    Ok(loaded) => workbench.adopt_project(loaded, cx),
                    Err(error) => {
                        workbench.welcome_opening = None;
                        let message = format!("打开项目失败：{error}");
                        if workbench.mode == WorkbenchMode::Welcome {
                            workbench.welcome_error = Some(message);
                        } else {
                            workbench.status = message;
                        }
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    /// Installs a loaded project into this window, replacing any project already open here.
    fn adopt_project(&mut self, loaded: LoadedProject, cx: &mut Context<Self>) {
        self.release_project();
        let LoadedProject {
            project,
            root,
            branch,
            root_children,
            watcher,
            settings_store,
            settings,
        } = loaded;
        let name = root
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| display_path(&root));
        let mut children = HashMap::new();
        children.insert(root.clone(), root_children);
        let mut expanded = BTreeSet::new();
        expanded.insert(root.clone());
        self.project_settings_store = Some(settings_store);
        self.project_settings = settings;
        self.project = Some(ProjectView {
            project,
            root: root.clone(),
            name,
            branch,
            children,
            expanded,
            loading: BTreeSet::new(),
            errors: HashMap::new(),
            requests: HashMap::new(),
        });
        self.status = "项目目录已打开 · 文件树按需加载".to_owned();
        self.start_watching(watcher, cx);
        self.start_branch_refresh(cx);
        self.record_recent_project(root, cx);
    }

    fn start_branch_refresh(&mut self, cx: &mut Context<Self>) {
        let generation = self.branch_refresh.epoch;
        self.branch_refresh_task = Some(cx.spawn(async move |this, cx| {
            let mut git_tick = 0u8;
            loop {
                smol::Timer::after(Duration::from_secs(2)).await;
                let tick = git_tick;
                git_tick = (git_tick + 1) % 3;
                let alive = this.update(cx, |workbench, cx| {
                    if !workbench.branch_refresh.is_current(generation)
                        || workbench.project.is_none()
                    {
                        return false;
                    }
                    workbench.refresh_branch(cx);
                    if workbench.bottom_tool == Some(BottomTool::Git) && tick == 0 {
                        workbench.refresh_git_status(cx);
                    }
                    true
                });
                if !matches!(alive, Ok(true)) {
                    break;
                }
            }
        }));
    }

    fn refresh_branch(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        let Some(generation) = self.branch_refresh.start() else {
            return;
        };
        let task = cx.background_executor().spawn(async move {
            let branch = branch_label(x_idea_git::current_head(&root));
            (root, branch)
        });
        cx.spawn(async move |this, cx| {
            let (root, branch) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if !workbench.branch_refresh.complete(generation) {
                    return;
                }
                let Some(project) = workbench.project.as_mut() else {
                    return;
                };
                if project.root != root {
                    return;
                }
                if project.branch != branch {
                    project.branch = branch;
                    if workbench.bottom_tool == Some(BottomTool::Git) {
                        workbench.git_panel.refresh_diff_requested = true;
                        workbench.request_git_status(true, cx);
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn refresh_git_status(&mut self, cx: &mut Context<Self>) {
        self.request_git_status(false, cx);
    }

    fn request_git_status(&mut self, force: bool, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            self.git_panel.status = GitStatusView::Idle;
            self.git_panel.clear_selection();
            return;
        };
        if self.git_panel.status_in_flight && !force {
            return;
        }
        self.git_panel.status_request = self.git_panel.status_request.wrapping_add(1);
        let request = self.git_panel.status_request;
        let epoch = self.git_panel.epoch;
        self.git_panel.status_in_flight = true;
        if force {
            self.git_panel.refresh_diff_requested = true;
        }
        if !matches!(&self.git_panel.status, GitStatusView::Ready(_)) {
            self.git_panel.status = GitStatusView::Loading;
        }
        let task_root = root.clone();
        let task = cx.background_executor().spawn(async move {
            let result = x_idea_git::status(task_root.as_path());
            (task_root, result)
        });
        cx.spawn(async move |this, cx| {
            let (root, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_panel.epoch != epoch
                    || workbench
                        .project
                        .as_ref()
                        .map(|project| project.root.as_path())
                        != Some(root.as_path())
                    || workbench.git_panel.status_request != request
                {
                    return;
                }
                workbench.git_panel.status_in_flight = false;
                workbench.apply_git_status_result(result, cx);
            });
        })
        .detach();
    }

    fn apply_git_status_result(
        &mut self,
        result: Result<x_idea_git::StatusSnapshot, x_idea_git::Error>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(mut snapshot) => {
                filter_visible_git_entries(&mut snapshot.entries);
                let previous_entries = match &self.git_panel.status {
                    GitStatusView::Ready(previous) => Some(previous.entries.clone()),
                    _ => None,
                };
                let selected_entry = self.git_panel.selected.as_ref().and_then(|selected| {
                    snapshot
                        .entries
                        .iter()
                        .find(|entry| entry.path == selected.path && entry.group == selected.group)
                        .cloned()
                });
                let selection_changed = match (&self.git_panel.selected, &selected_entry) {
                    (Some(selected), Some(entry)) => *selected != git_selection_for(entry),
                    _ => false,
                };
                if selected_entry.is_none() {
                    self.git_panel.clear_selection();
                } else if selection_changed {
                    let entry = selected_entry.expect("checked selection");
                    self.git_panel.selected = Some(git_selection_for(&entry));
                    self.git_panel.diff_request = self.git_panel.diff_request.wrapping_add(1);
                    self.git_panel.diff_in_flight = false;
                    self.git_panel.diff = GitDiffView::Empty;
                }
                if self.git_panel.selected.is_none()
                    && let Some(entry) = snapshot.entries.first()
                {
                    self.git_panel.selected = Some(git_selection_for(entry));
                }
                if self
                    .git_panel
                    .selected
                    .as_ref()
                    .is_some_and(|selection| selection.group == x_idea_git::StatusGroup::Conflict)
                {
                    self.git_panel.diff = GitDiffView::Unavailable(
                        "冲突项暂不显示文本 Diff；请先解决冲突".to_owned(),
                    );
                }
                let entries_changed =
                    previous_entries.as_deref() != Some(snapshot.entries.as_slice());
                let refresh_requested = std::mem::take(&mut self.git_panel.refresh_diff_requested);
                let diff_missing = self.git_panel.selected.as_ref().is_some_and(|selection| {
                    !matches!(
                        &self.git_panel.diff,
                        GitDiffView::Ready(diff)
                            if diff.path == selection.path
                                && diff.orig_path == selection.orig_path
                                && diff.base == selection.base
                    )
                });
                self.git_panel.status = GitStatusView::Ready(snapshot);
                if self.git_panel.selected.is_some()
                    && !self.git_panel.diff_in_flight
                    && (entries_changed || refresh_requested || diff_missing)
                {
                    self.refresh_git_diff(cx);
                }
            }
            Err(x_idea_git::Error::NotRepository) => {
                self.git_panel.status = GitStatusView::NotRepository;
                self.git_panel.clear_selection();
            }
            Err(x_idea_git::Error::StaleSnapshot) => {
                self.git_panel.status = GitStatusView::Stale;
                self.git_panel.diff = GitDiffView::Stale;
            }
            Err(error) => {
                self.git_panel.status = GitStatusView::Error(git_error_text(&error));
                self.git_panel.clear_selection();
            }
        }
        cx.notify();
    }

    fn toggle_git_group(&mut self, group: x_idea_git::StatusGroup, cx: &mut Context<Self>) {
        let index = git_group_index(group);
        self.git_panel.collapsed_groups[index] = !self.git_panel.collapsed_groups[index];
        cx.notify();
    }

    fn expand_all_git_groups(&mut self, cx: &mut Context<Self>) {
        self.git_panel.collapsed_groups = [false; 4];
        cx.notify();
    }

    fn collapse_all_git_groups(&mut self, cx: &mut Context<Self>) {
        self.git_panel.collapsed_groups = [true; 4];
        cx.notify();
    }

    fn toggle_git_diff_preview(&mut self, cx: &mut Context<Self>) {
        self.git_panel.show_diff_preview = !self.git_panel.show_diff_preview;
        cx.notify();
    }

    fn toggle_git_diff_mode(&mut self, cx: &mut Context<Self>) {
        self.git_panel.diff_mode = self.git_panel.diff_mode.toggled();
        cx.notify();
    }

    fn step_git_diff(&mut self, delta: isize, cx: &mut Context<Self>) {
        let count = match &self.git_panel.diff {
            GitDiffView::Ready(diff) => match &diff.result {
                x_idea_git::Diff::Text { hunks, .. } => count_diff_changes(hunks),
                _ => 0,
            },
            _ => 0,
        };
        if count == 0 {
            self.git_panel.active_diff_index = 0;
            return;
        }
        self.git_panel.active_diff_index =
            step_diff_index(self.git_panel.active_diff_index, count, delta);
        cx.notify();
    }

    fn switch_git_tab(&mut self, tab: GitPanelTab, cx: &mut Context<Self>) {
        if self.git_panel.active_tab == tab {
            return;
        }
        self.git_panel.active_tab = tab;
        match tab {
            GitPanelTab::LocalChanges => {
                if matches!(self.git_panel.status, GitStatusView::Idle) {
                    self.request_git_status(true, cx);
                }
            }
            GitPanelTab::Log => {
                if matches!(self.git_log.refs, GitLogRefsView::Idle)
                    || matches!(self.git_log.commits_view, GitLogCommitsView::Idle)
                {
                    self.refresh_git_log(cx);
                }
            }
        }
        cx.notify();
    }

    fn close_bottom_tool(&mut self, cx: &mut Context<Self>) {
        if self.bottom_tool.take().is_some() {
            self.workspace_zoom.on_bottom_tool_closed();
            cx.notify();
        }
    }

    fn toggle_editor_maximize(&mut self, cx: &mut Context<Self>) {
        self.workspace_zoom
            .toggle_editor_maximize(&mut self.project_visible, &mut self.bottom_tool);
        cx.notify();
    }

    fn toggle_bottom_maximize(&mut self, cx: &mut Context<Self>) {
        self.workspace_zoom.toggle_bottom_maximize(self.bottom_tool);
        cx.notify();
    }

    fn toggle_project_panel(&mut self, cx: &mut Context<Self>) {
        self.workspace_zoom
            .toggle_project_panel(&mut self.project_visible);
        cx.notify();
    }

    fn sync_diff_window_theme(&mut self, cx: &mut Context<Self>) {
        let theme_kind = self.theme_kind;
        if let Some((handle, entity)) = self.diff_window.clone() {
            let ok = handle
                .update(cx, |_, _, cx| {
                    entity.update(cx, |win, cx| win.set_theme(theme_kind, cx));
                })
                .is_ok();
            if !ok {
                self.diff_window = None;
            }
        }
    }

    fn close_diff_window(&mut self, cx: &mut Context<Self>) {
        if let Some((handle, _)) = self.diff_window.take() {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    }

    fn current_log_query(&self, cx: &App) -> x_idea_git::LogQuery {
        let text = self.log_text_search.read(cx).value().trim().to_owned();
        x_idea_git::LogQuery {
            scope: self.git_log.scope.clone(),
            text: (!text.is_empty()).then_some(text),
            regex: self.git_log.regex,
            case_sensitive: self.git_log.case_sensitive,
            author: self.git_log.author_filter.clone(),
            date: self.git_log.date,
            path: self.git_log.path_filter.clone(),
            limit: x_idea_git::DEFAULT_LOG_PAGE_SIZE,
        }
    }

    fn refresh_git_log(&mut self, cx: &mut Context<Self>) {
        self.request_git_log_refs(cx);
        self.request_git_log_page(false, cx);
    }

    fn request_git_log_refs(&mut self, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            self.git_log.refs = GitLogRefsView::Idle;
            return;
        };
        self.git_log.refs_request = self.git_log.refs_request.wrapping_add(1);
        let request = self.git_log.refs_request;
        let epoch = self.git_log.epoch;
        if !matches!(self.git_log.refs, GitLogRefsView::Ready(_)) {
            self.git_log.refs = GitLogRefsView::Loading;
        }
        let task_root = root.clone();
        let task = cx
            .background_executor()
            .spawn(async move { (task_root.clone(), x_idea_git::log_refs(&task_root)) });
        cx.spawn(async move |this, cx| {
            let (root, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_log.epoch != epoch
                    || workbench.git_log.refs_request != request
                    || workbench.project.as_ref().map(|p| p.root.as_path()) != Some(root.as_path())
                {
                    return;
                }
                workbench.git_log.refs = match result {
                    Ok(snapshot) => GitLogRefsView::Ready(snapshot),
                    Err(x_idea_git::Error::NotRepository) => GitLogRefsView::NotRepository,
                    Err(error) => GitLogRefsView::Error(git_error_text(&error)),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn request_git_log_page(&mut self, append: bool, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            self.git_log.commits_view = GitLogCommitsView::Idle;
            self.git_log.commits.clear();
            self.git_log.rebuild_graph();
            return;
        };
        let cursor = if append {
            let Some(c) = self.git_log.next_cursor.clone() else {
                return;
            };
            if self.git_log.commits_in_flight {
                return;
            }
            Some(c)
        } else {
            None
        };
        let query = self.current_log_query(cx);
        self.git_log.commits_request = self.git_log.commits_request.wrapping_add(1);
        let request = self.git_log.commits_request;
        let epoch = self.git_log.epoch;
        self.git_log.commits_in_flight = true;
        if !append {
            self.git_log.commits_view = GitLogCommitsView::Loading;
            self.git_log.has_more = false;
            self.git_log.next_cursor = None;
        }
        let task_root = root.clone();
        let task = cx.background_executor().spawn(async move {
            let result = x_idea_git::log_page(&task_root, &query, cursor.as_ref());
            (task_root, append, result)
        });
        cx.spawn(async move |this, cx| {
            let (root, append, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_log.epoch != epoch
                    || workbench.git_log.commits_request != request
                    || workbench.project.as_ref().map(|p| p.root.as_path()) != Some(root.as_path())
                {
                    return;
                }
                workbench.git_log.commits_in_flight = false;
                match result {
                    Ok(page) => {
                        for commit in &page.commits {
                            let pair = (commit.author_name.clone(), commit.author_email.clone());
                            if !pair.0.is_empty()
                                && !workbench.git_log.known_authors.contains(&pair)
                            {
                                workbench.git_log.known_authors.push(pair);
                            }
                        }
                        workbench.git_log.is_shallow = page.is_shallow;
                        workbench.git_log.has_more = page.has_more;
                        workbench.git_log.next_cursor = page.next_cursor;
                        if append {
                            workbench.git_log.commits.extend(page.commits);
                        } else {
                            workbench.git_log.commits = page.commits;
                        }
                        workbench.git_log.rebuild_graph();
                        workbench.git_log.commits_view = GitLogCommitsView::Ready;
                        let selected_still_present =
                            workbench.git_log.selected_oid.as_ref().is_some_and(|oid| {
                                workbench.git_log.commits.iter().any(|c| &c.oid == oid)
                            });
                        if !selected_still_present {
                            if let Some(first_oid) =
                                workbench.git_log.commits.first().map(|c| c.oid.clone())
                            {
                                workbench.select_log_commit(first_oid, cx);
                            } else {
                                workbench.git_log.clear_commit_selection();
                            }
                        }
                    }
                    Err(x_idea_git::Error::StaleSnapshot) if append => {
                        // Refs changed mid-pagination: discard cursor and reload page 1.
                        workbench.refresh_git_log(cx);
                    }
                    Err(x_idea_git::Error::NotRepository) => {
                        workbench.git_log.commits_view = GitLogCommitsView::NotRepository;
                        workbench.git_log.commits.clear();
                        workbench.git_log.rebuild_graph();
                        workbench.git_log.clear_commit_selection();
                    }
                    Err(error) => {
                        workbench.git_log.commits_view =
                            GitLogCommitsView::Error(git_error_text(&error));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_log_scope(&mut self, scope: x_idea_git::LogRefScope, cx: &mut Context<Self>) {
        self.git_log.open_filter_menu = None;
        self.git_log.branch_submenu = None;
        if self.git_log.scope == scope {
            self.git_log.scope = x_idea_git::LogRefScope::All;
        } else {
            self.git_log.scope = scope;
        }
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn apply_log_branch_scope(
        &mut self,
        scope: x_idea_git::LogRefScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git_log.scope = scope;
        self.git_log.open_filter_menu = None;
        self.git_log.branch_submenu = None;
        self.log_branch_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn toggle_branch_favorite(&mut self, reference: &x_idea_git::LogRef, cx: &mut Context<Self>) {
        let is_fav = match &self.git_log.refs {
            GitLogRefsView::Ready(snapshot) => is_favorite_branch_ref(
                snapshot,
                reference,
                &self.git_log.branch_favorites_added,
                &self.git_log.branch_favorites_removed,
            ),
            _ => false,
        };
        if is_fav {
            self.git_log
                .branch_favorites_added
                .remove(&reference.full_name);
            self.git_log
                .branch_favorites_removed
                .insert(reference.full_name.clone());
        } else {
            self.git_log
                .branch_favorites_removed
                .remove(&reference.full_name);
            self.git_log
                .branch_favorites_added
                .insert(reference.full_name.clone());
        }
        cx.notify();
    }

    fn set_log_date_filter(&mut self, date: x_idea_git::LogDateFilter, cx: &mut Context<Self>) {
        self.git_log.date = date;
        self.git_log.open_filter_menu = None;
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn apply_log_author_filter(
        &mut self,
        author: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git_log.author_filter = author
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        self.git_log.open_filter_menu = None;
        self.log_author_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn apply_log_path_filter(
        &mut self,
        path: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.git_log.path_filter = path.map(|s| s.trim().to_owned()).filter(|s| !s.is_empty());
        self.git_log.open_filter_menu = None;
        self.log_path_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn clear_log_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.git_log.scope = x_idea_git::LogRefScope::All;
        self.git_log.author_filter = None;
        self.git_log.path_filter = None;
        self.git_log.regex = false;
        self.git_log.case_sensitive = false;
        self.git_log.date = x_idea_git::LogDateFilter::All;
        self.git_log.open_filter_menu = None;
        self.git_log.branch_submenu = None;
        self.log_text_search
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.log_branch_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.log_author_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.log_path_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.request_git_log_page(false, cx);
        cx.notify();
    }

    fn select_log_commit(&mut self, oid: String, cx: &mut Context<Self>) {
        if self.git_log.selected_oid.as_deref() == Some(oid.as_str())
            && matches!(self.git_log.details, GitCommitDetailsView::Ready(_))
        {
            return;
        }
        self.git_log.selected_oid = Some(oid.clone());
        self.git_log.selected_changed_path = None;
        self.git_log.expand_branches = false;
        self.git_log.collapsed_changed_dirs.clear();
        self.request_commit_details(oid.clone(), cx);
        self.request_commit_branches(oid, cx);
        cx.notify();
    }

    fn request_commit_details(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        self.git_log.details_request = self.git_log.details_request.wrapping_add(1);
        let request = self.git_log.details_request;
        let epoch = self.git_log.epoch;
        self.git_log.details = GitCommitDetailsView::Loading;
        let task_root = root.clone();
        let task_oid = oid.clone();
        let task = cx.background_executor().spawn(async move {
            let result = x_idea_git::commit_details(&task_root, &task_oid);
            (task_root, task_oid, result)
        });
        cx.spawn(async move |this, cx| {
            let (root, oid, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_log.epoch != epoch
                    || workbench.git_log.details_request != request
                    || workbench.git_log.selected_oid.as_deref() != Some(oid.as_str())
                    || workbench.project.as_ref().map(|p| p.root.as_path()) != Some(root.as_path())
                {
                    return;
                }
                workbench.git_log.details = match result {
                    Ok(mut details) => {
                        details
                            .changed_files
                            .retain(|f| !is_hidden_log_file(&f.path));
                        GitCommitDetailsView::Ready(Box::new(details))
                    }
                    Err(error) => GitCommitDetailsView::Error(git_error_text(&error)),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn request_commit_branches(&mut self, oid: String, cx: &mut Context<Self>) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        self.git_log.branches_request = self.git_log.branches_request.wrapping_add(1);
        let request = self.git_log.branches_request;
        let epoch = self.git_log.epoch;
        self.git_log.branches = GitCommitBranchesView::Loading;
        let task_root = root.clone();
        let task_oid = oid.clone();
        let task = cx.background_executor().spawn(async move {
            let result = x_idea_git::commit_branches(&task_root, &task_oid);
            (task_root, task_oid, result)
        });
        cx.spawn(async move |this, cx| {
            let (root, oid, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_log.epoch != epoch
                    || workbench.git_log.branches_request != request
                    || workbench.git_log.selected_oid.as_deref() != Some(oid.as_str())
                    || workbench.project.as_ref().map(|p| p.root.as_path()) != Some(root.as_path())
                {
                    return;
                }
                workbench.git_log.branches = match result {
                    Ok(branches) => GitCommitBranchesView::Ready(branches),
                    Err(error) => GitCommitBranchesView::Error(git_error_text(&error)),
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn open_commit_file_diff(
        &mut self,
        file: x_idea_git::CommitFileChange,
        cx: &mut Context<Self>,
    ) {
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        let GitCommitDetailsView::Ready(details) = &self.git_log.details else {
            return;
        };
        self.git_log.selected_changed_path = Some(file.path.clone());
        let commit_oid = details.oid.clone();
        let commit_short = details.short_oid.clone();
        let parent_oid = details.parents.first().cloned();
        let file_name = git_change_short_name(&file.path);
        let left_header = match &parent_oid {
            Some(parent) => {
                let short = &parent[..parent.len().min(8)];
                match &file.orig_path {
                    Some(orig) => format!("{short} ({})", git_change_short_name(orig)),
                    None => short.to_owned(),
                }
            }
            None => "空树 (初始提交)".to_owned(),
        };
        let right_header = format!("{commit_short} ({file_name})");
        let title = format!("Repository Diff: {file_name}");
        let key = RepositoryDiffKey {
            commit_oid: commit_oid.clone(),
            parent_oid: parent_oid.clone(),
            path: file.path.clone(),
            orig_path: file.orig_path.clone(),
        };
        let initial_state = RepositoryDiffState {
            key: key.clone(),
            title,
            left_header,
            right_header,
            content: RepoDiffContent::Loading,
            mode: self
                .repo_diff_tab
                .as_ref()
                .map(|t| t.mode)
                .unwrap_or(GitDiffMode::SideBySide),
            active_diff_index: 0,
            gear_menu_open: false,
        };

        self.repo_diff_request = self.repo_diff_request.wrapping_add(1);
        let request = self.repo_diff_request;
        let generation = self.generation;

        if self.diff_in_separate_window {
            self.show_state_in_diff_window(initial_state, cx);
        } else {
            self.repo_diff_tab = Some(initial_state);
            self.repo_diff_tab_active = true;
            if self.workspace_zoom == WorkspaceZoom::BottomMaximized {
                self.workspace_zoom = WorkspaceZoom::Normal;
            }
        }
        cx.notify();

        let task_path = file.path.clone();
        let task_orig = file.orig_path.clone();
        let task = cx.background_executor().spawn(async move {
            x_idea_git::commit_file_diff(
                &root,
                &commit_oid,
                parent_oid.as_deref(),
                &task_path,
                task_orig.as_deref(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.generation != generation || workbench.repo_diff_request != request {
                    return;
                }
                let content = match result {
                    Ok(snapshot) => RepoDiffContent::Ready(Box::new(snapshot)),
                    Err(error) => RepoDiffContent::Error(git_error_text(&error)),
                };
                if let Some(tab) = workbench.repo_diff_tab.as_mut()
                    && tab.key == key
                {
                    tab.content = content.clone();
                }
                if let Some((handle, entity)) = workbench.diff_window.clone() {
                    let ok = handle
                        .update(cx, |_, _, cx| {
                            entity.update(cx, |win, cx| {
                                let mut updated =
                                    workbench.repo_diff_tab.clone().unwrap_or_else(|| {
                                        RepositoryDiffState {
                                            key: key.clone(),
                                            title: format!(
                                                "Repository Diff: {}",
                                                git_change_short_name(&key.path)
                                            ),
                                            left_header: String::new(),
                                            right_header: String::new(),
                                            content: content.clone(),
                                            mode: GitDiffMode::SideBySide,
                                            active_diff_index: 0,
                                            gear_menu_open: false,
                                        }
                                    });
                                updated.content = content.clone();
                                win.update_state(updated, cx);
                            });
                        })
                        .is_ok();
                    if !ok {
                        workbench.diff_window = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn show_state_in_diff_window(&mut self, state: RepositoryDiffState, cx: &mut Context<Self>) {
        // Keep a copy in `repo_diff_tab`? No, remove from editor tab so it lives only in the window,
        // while keeping `repo_diff_tab` None; when async diff finishes we update `diff_window` directly!
        let title = state.title.clone();
        if let Some((handle, entity)) = self.diff_window.clone() {
            let state_for_win = state.clone();
            let updated = handle
                .update(cx, |_, window, cx| {
                    entity.update(cx, |win, cx| win.update_state(state_for_win, cx));
                    window.activate_window();
                })
                .is_ok();
            if updated {
                self.repo_diff_tab = Some(state);
                self.repo_diff_tab_active = false;
                return;
            }
            self.diff_window = None;
        }
        let theme_kind = self.theme_kind;
        let weak_wb = cx.entity().downgrade();
        let options = diff_window_options(title, cx);
        let state_for_build = state.clone();
        self.repo_diff_tab = Some(state);
        self.repo_diff_tab_active = false;
        let task = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|_| DiffWindow::new(state_for_build, theme_kind, weak_wb, window))
        });
        cx.spawn(async move |this, cx| {
            if let Ok((any_handle, entity)) = task.await {
                let _ = this.update(cx, |workbench, cx| {
                    if let Some(latest) = workbench.repo_diff_tab.clone() {
                        let _ = any_handle.update(cx, |_, _, cx| {
                            entity.update(cx, |win, cx| win.update_state(latest, cx));
                        });
                    }
                    workbench.diff_window = Some((any_handle, entity));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn pop_out_repo_diff_window(&mut self, cx: &mut Context<Self>) {
        let Some(mut state) = self.repo_diff_tab.clone() else {
            return;
        };
        state.gear_menu_open = false;
        self.diff_in_separate_window = true;
        self.show_state_in_diff_window(state, cx);
        cx.notify();
    }

    pub(crate) fn dock_repo_diff_from_window(
        &mut self,
        state: RepositoryDiffState,
        handle: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self
            .diff_window
            .as_ref()
            .is_some_and(|(existing, _)| *existing == handle)
        {
            self.diff_window = None;
        }
        self.diff_in_separate_window = false;
        self.repo_diff_tab = Some(state);
        self.repo_diff_tab_active = true;
        let _ = self.window_handle.update(cx, |_, window, _| {
            window.activate_window();
        });
        cx.notify();
    }

    fn select_git_selection(&mut self, selection: GitSelection, cx: &mut Context<Self>) {
        if self.git_panel.selected.as_ref() == Some(&selection) {
            return;
        }
        self.git_panel.selected = Some(selection.clone());
        self.git_panel.diff_request = self.git_panel.diff_request.wrapping_add(1);
        self.git_panel.diff_in_flight = false;
        self.git_panel.active_diff_index = 0;
        if selection.group == x_idea_git::StatusGroup::Conflict {
            self.git_panel.diff =
                GitDiffView::Unavailable("冲突项暂不显示文本 Diff；请先解决冲突".to_owned());
            cx.notify();
            return;
        }
        self.git_panel.diff = GitDiffView::Loading;
        self.refresh_git_diff(cx);
        cx.notify();
    }

    fn refresh_git_diff(&mut self, cx: &mut Context<Self>) {
        let Some(selection) = self.git_panel.selected.clone() else {
            return;
        };
        if selection.group == x_idea_git::StatusGroup::Conflict {
            return;
        }
        if self.git_panel.diff_in_flight {
            return;
        }
        let Some(root) = self.project.as_ref().map(|project| project.root.clone()) else {
            return;
        };
        self.git_panel.diff_request = self.git_panel.diff_request.wrapping_add(1);
        let request = self.git_panel.diff_request;
        let epoch = self.git_panel.epoch;
        self.git_panel.diff_in_flight = true;
        if !matches!(&self.git_panel.diff, GitDiffView::Ready(diff) if diff.path == selection.path && diff.orig_path == selection.orig_path && diff.base == selection.base)
        {
            self.git_panel.diff = GitDiffView::Loading;
        }
        let task_root = root.clone();
        let task_selection = selection.clone();
        let task = cx.background_executor().spawn(async move {
            let result = match task_selection.orig_path.as_deref() {
                Some(original) => x_idea_git::diff_with_original(
                    task_root.as_path(),
                    task_selection.base,
                    &task_selection.path,
                    original,
                ),
                None => x_idea_git::diff(
                    task_root.as_path(),
                    task_selection.base,
                    &task_selection.path,
                ),
            };
            (task_root, task_selection, result)
        });
        cx.spawn(async move |this, cx| {
            let (root, selection, result) = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if workbench.git_panel.epoch != epoch
                    || workbench
                        .project
                        .as_ref()
                        .map(|project| project.root.as_path())
                        != Some(root.as_path())
                    || workbench.git_panel.diff_request != request
                    || workbench.git_panel.selected.as_ref() != Some(&selection)
                {
                    return;
                }
                workbench.git_panel.diff_in_flight = false;
                match result {
                    Ok(diff) => {
                        let state_matches = match &workbench.git_panel.status {
                            GitStatusView::Ready(status) => same_git_metadata(&status.id, &diff.id),
                            _ => false,
                        };
                        if state_matches {
                            let diff_count = match &diff.result {
                                x_idea_git::Diff::Text { hunks, .. } => count_diff_changes(hunks),
                                _ => 0,
                            };
                            if diff_count == 0 {
                                workbench.git_panel.active_diff_index = 0;
                            } else if workbench.git_panel.active_diff_index >= diff_count {
                                workbench.git_panel.active_diff_index = diff_count - 1;
                            }
                            workbench.git_panel.diff = GitDiffView::Ready(Box::new(diff));
                        } else {
                            workbench.git_panel.diff = GitDiffView::Stale;
                            workbench.refresh_git_status(cx);
                        }
                    }
                    Err(x_idea_git::Error::StaleSnapshot) => {
                        workbench.git_panel.diff = GitDiffView::Stale;
                        workbench.refresh_git_status(cx);
                    }
                    Err(error) => {
                        workbench.git_panel.diff = GitDiffView::Error(git_error_text(&error));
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
        if self.bottom_tool == Some(BottomTool::Git) {
            self.git_panel.refresh_diff_requested = true;
            self.refresh_git_status(cx);
        }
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
        self.tabs.open(path.clone());
        self.repo_diff_tab_active = false;
        self.preview_request += 1;
        let request = self.preview_request;
        let generation = self.generation;
        self.preview = PreviewView::Loading;
        cx.notify();
        let task_path = path.clone();
        let task = cx.background_executor().spawn(async move {
            match load_preview(&task_path) {
                Ok(preview) => PreviewOutcome::Loaded(preview),
                Err(error) if error.is_not_found() => PreviewOutcome::Missing,
                Err(error) => PreviewOutcome::Failed(error.to_string()),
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
                            text: text.into(),
                            details: metadata_details(&preview.metadata),
                        },
                        PreviewContent::Unavailable(reason) => PreviewView::Unavailable {
                            reason: unavailable_reason(reason),
                            details: metadata_details(&preview.metadata),
                        },
                    },
                    PreviewOutcome::Missing => PreviewView::Deleted,
                    PreviewOutcome::Failed(message) => PreviewView::Error { message },
                };
                cx.notify();
            });
        })
        .detach();
    }

    fn activate_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        self.repo_diff_tab_active = false;
        let path = self.tabs.activate(index).map(Path::to_path_buf);
        if let Some(path) = path {
            self.preview_file(path, cx);
        }
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let active_before = self.tabs.active_path().map(Path::to_path_buf);
        let active_after = self.tabs.close(index).map(Path::to_path_buf);
        if active_before == active_after {
            cx.notify();
            return;
        }
        self.preview_request += 1;
        match active_after {
            Some(path) => self.preview_file(path, cx),
            None => {
                self.preview = PreviewView::Empty;
                if self.repo_diff_tab.is_some() {
                    self.repo_diff_tab_active = true;
                }
                cx.notify();
            }
        }
    }

    fn toggle_bottom_tool(&mut self, tool: BottomTool, cx: &mut Context<Self>) {
        self.workspace_zoom
            .toggle_bottom_tool(&mut self.bottom_tool, tool);
        if self.bottom_tool == Some(BottomTool::Git) {
            match self.git_panel.active_tab {
                GitPanelTab::LocalChanges => self.request_git_status(true, cx),
                GitPanelTab::Log => self.refresh_git_log(cx),
            }
        }
        cx.notify();
    }

    fn open_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_open {
            return;
        }
        self.settings_session_id += 1;
        let project_root = self.project.as_ref().map(|project| project.root.clone());
        self.settings_session = Some(SettingsSession::begin(
            self.settings_session_id,
            self.settings.clone(),
            self.project_settings.clone(),
            project_root,
        ));
        self.settings_notes.clear();
        self.settings_confirm_discard = false;
        self.rule_editor = None;
        self.settings_open = true;
        self.menu_open = false;
        self.gear_menu_open = false;
        cx.notify();
    }

    fn settings_dirty(&self) -> bool {
        self.settings_session
            .as_ref()
            .is_some_and(|session| session.is_dirty(&self.settings, &self.project_settings))
    }

    /// Closing means cancelling: drop the draft and restore the last persisted values.
    fn close_settings(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.settings_session.take() {
            let (global, project) = session.restored();
            self.settings = global;
            self.project_settings = project;
            self.theme_kind = resolve_theme(self.settings.ui.theme, self.current_appearance());
            sync_scrollbar_theme(cx, self.theme_kind);
        }
        self.settings_open = false;
        self.settings_confirm_discard = false;
        self.settings_notes.clear();
        self.rule_editor = None;
        self.rebuild_project(cx);
        cx.notify();
    }

    fn request_close_settings(&mut self, cx: &mut Context<Self>) {
        if self.settings_saving {
            return;
        }
        if self.settings_dirty() {
            self.settings_confirm_discard = true;
            cx.notify();
        } else {
            self.close_settings(cx);
        }
    }

    fn apply_settings(&mut self, close: bool, cx: &mut Context<Self>) {
        if self.settings_saving {
            return;
        }
        let Some(session) = self.settings_session.clone() else {
            self.settings_open = false;
            cx.notify();
            return;
        };
        let pending = session.pending(&self.settings, &self.project_settings);
        if pending.is_empty() {
            if close {
                self.close_settings(cx);
            }
            return;
        }

        let global_store = self.settings_store.clone();
        let project_store = self.project_settings_store.clone();
        let global_draft = self.settings.clone();
        let project_draft = self.project_settings.clone();
        let submitted_global = global_draft.clone();
        let submitted_project = project_draft.clone();
        let project_root = session.project_root().cloned();
        self.settings_saving = true;
        self.settings_notes.clear();
        self.settings_confirm_discard = false;

        cx.spawn(async move |this, cx| {
            let outcome = cx
                .background_executor()
                .spawn(async move {
                    let global = if pending.global {
                        Some(match &global_store {
                            Some(store) => {
                                store.save(&global_draft).map_err(|error| error.to_string())
                            }
                            None => Err("设置目录不可用".to_owned()),
                        })
                    } else {
                        None
                    };
                    let project = if pending.project {
                        Some(save_project(
                            &project_store,
                            project_root.as_deref(),
                            &project_draft,
                        ))
                    } else {
                        None
                    };
                    SaveOutcome { global, project }
                })
                .await;
            let _ = this.update(cx, |workbench, cx| {
                workbench.finish_apply(
                    session.id(),
                    outcome,
                    close,
                    submitted_global,
                    submitted_project,
                    cx,
                );
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_apply(
        &mut self,
        session_id: u64,
        outcome: SaveOutcome,
        close: bool,
        submitted_global: WorkspaceSettings,
        submitted_project: ProjectSettings,
        cx: &mut Context<Self>,
    ) {
        self.settings_saving = false;
        // The dialog was cancelled or replaced while the write was in flight.
        if self
            .settings_session
            .as_ref()
            .is_none_or(|session| session.id() != session_id)
        {
            return;
        }
        self.settings_notes = outcome.reports();
        if let Some(session) = self.settings_session.as_mut() {
            if outcome.global_ok() {
                session.commit_global(&submitted_global);
            }
            if outcome.project_ok() {
                session.commit_project(&submitted_project);
            }
        }
        if close && outcome.all_ok() && !self.settings_dirty() {
            self.close_settings(cx);
            return;
        }
        if outcome.project.is_some() {
            self.rebuild_project(cx);
        }
        cx.notify();
    }

    fn toggle_menu(&mut self, cx: &mut Context<Self>) {
        self.menu_open = !self.menu_open;
        #[cfg(target_os = "windows")]
        {
            self.open_menu = if self.menu_open {
                Some(MainMenu::File)
            } else {
                None
            };
        }
        cx.notify();
    }

    fn handle_modifiers(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        let alt_only = event.modifiers.alt && event.modifiers.number_of_modifiers() == 1;
        if cfg!(target_os = "macos") {
            self.alt_pressed = false;
            return;
        }
        if alt_only {
            self.alt_pressed = true;
        } else if self.alt_pressed && !event.modifiers.alt {
            self.alt_pressed = false;
            self.toggle_menu(cx);
        } else if !event.modifiers.alt {
            self.alt_pressed = false;
        }
    }

    fn handle_key_down(&mut self, event: &KeyDownEvent, cx: &mut Context<Self>) {
        if self.mode == WorkbenchMode::Workbench
            && event.keystroke.key.eq_ignore_ascii_case("f12")
            && event.keystroke.modifiers.shift
            && (event.keystroke.modifiers.platform || event.keystroke.modifiers.control)
            && !self.settings_open
        {
            self.toggle_editor_maximize(cx);
            return;
        }
        if event.keystroke.key.eq_ignore_ascii_case("s")
            && event.keystroke.modifiers.control
            && event.keystroke.modifiers.alt
        {
            self.open_settings(cx);
            return;
        }
        if event.keystroke.key == "escape" && self.welcome_opening.is_some() {
            self.cancel_welcome_open(cx);
            return;
        }
        if event.keystroke.key == "escape" && self.welcome_error.is_some() && !self.settings_open {
            self.welcome_error = None;
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && self.git_log.open_filter_menu.is_some() {
            self.git_log.open_filter_menu = None;
            self.git_log.branch_submenu = None;
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && self.gear_menu_open && !self.settings_open {
            self.gear_menu_open = false;
            cx.notify();
            return;
        }
        #[cfg(target_os = "windows")]
        if event.keystroke.key == "escape" && self.open_menu.is_some() {
            self.open_menu = None;
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && (self.menu_open || self.settings_open) {
            if self.settings_open {
                if self.settings_confirm_discard {
                    self.settings_confirm_discard = false;
                    cx.notify();
                } else {
                    self.request_close_settings(cx);
                }
            } else {
                self.menu_open = false;
                cx.notify();
            }
        }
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
        self.tabs.active_path()
    }

    fn begin_rule_edit(
        &mut self,
        scope: RuleScope,
        action: RuleAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if scope == RuleScope::Project && self.project.is_none() {
            return;
        }
        self.rule_editor = Some(RuleEditor { scope, action });
        self.settings_notes.clear();
        self.rule_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
            input.focus(window, cx);
        });
        cx.notify();
    }

    fn cancel_rule_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.rule_editor = None;
        self.rule_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        cx.notify();
    }

    fn set_rule_action(&mut self, action: RuleAction, cx: &mut Context<Self>) {
        if let Some(editor) = self.rule_editor.as_mut() {
            editor.action = action;
            cx.notify();
        }
    }

    fn submit_rule(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.rule_editor else {
            return;
        };
        if editor.scope == RuleScope::Project && self.project.is_none() {
            return;
        }
        let input = self.rule_input.read(cx).value().to_string();
        let existing = match editor.scope {
            RuleScope::Global => &self.settings.global_rules,
            RuleScope::Project => &self.project_settings.rules,
        };
        let Ok(rule) = build_rule(&input, editor.action, existing) else {
            cx.notify();
            return;
        };
        match editor.scope {
            RuleScope::Global => self.settings.global_rules.push(rule),
            RuleScope::Project => self.project_settings.rules.push(rule),
        }
        self.rule_editor = None;
        self.settings_notes.clear();
        self.rule_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.rebuild_project(cx);
        cx.notify();
    }

    fn remove_rule(&mut self, scope: RuleScope, index: usize, cx: &mut Context<Self>) {
        match scope {
            RuleScope::Global => {
                if index < self.settings.global_rules.len() {
                    self.settings.global_rules.remove(index);
                }
            }
            RuleScope::Project => {
                if self.project.is_none() {
                    return;
                }
                if index < self.project_settings.rules.len() {
                    self.project_settings.rules.remove(index);
                }
            }
        }
        self.settings_notes.clear();
        self.rebuild_project(cx);
        cx.notify();
    }

    fn reorder_rule(&mut self, scope: RuleScope, from: usize, to: usize, cx: &mut Context<Self>) {
        let moved = match scope {
            RuleScope::Global => move_rule(&mut self.settings.global_rules, from, to),
            RuleScope::Project if self.project.is_some() => {
                move_rule(&mut self.project_settings.rules, from, to)
            }
            RuleScope::Project => false,
        };
        if moved {
            self.settings_notes.clear();
            self.rebuild_project(cx);
            cx.notify();
        }
    }

    /// Panel sizes are persisted immediately after a drag; they are not part of the dialog draft.
    fn persist_sizes(&mut self, cx: &mut Context<Self>) {
        let Some(store) = self.settings_store.clone() else {
            return;
        };
        let settings = self.settings.clone();
        if !self.settings_open {
            if let Some(session) = self.settings_session.as_mut() {
                session.commit_global(&settings);
            }
        }
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { store.save(&settings).map_err(|error| error.to_string()) })
                .await;
            if let Err(error) = result {
                let _ = this.update(cx, |workbench, cx| {
                    workbench.status = format!("保存面板尺寸失败：{error}");
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Reloads the filter state after rule changes, keeping the current tree expansion.
    fn rebuild_project(&mut self, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else {
            return;
        };
        self.filter_request += 1;
        let filter_request = self.filter_request;
        let root = project.root.clone();
        let global_rules = self.settings.global_rules.clone();
        let project_rules = self.project_settings.rules.clone();
        let generation = self.generation;
        let task = cx.background_executor().spawn(async move {
            Project::with_rules(&root, global_rules, project_rules)
                .map(Arc::new)
                .map_err(|error| error.to_string())
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |workbench, cx| {
                if generation != workbench.generation || filter_request != workbench.filter_request
                {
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
        let project_name = self
            .project
            .as_ref()
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "未打开项目".to_owned());
        let branch = self
            .project
            .as_ref()
            .and_then(|project| project.branch.clone())
            .unwrap_or_else(|| "无分支".to_owned());

        let project_prefix = if self.project.is_some() {
            let initials = welcome_initials(&project_name);
            let tile = recent_tile_color(&project_name);
            div()
                .w(px(20.))
                .h(px(20.))
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(5.))
                .bg(rgb(tile))
                .text_color(rgb(0xffffff))
                .text_size(px(10.))
                .font_weight(FontWeight::BOLD)
                .child(initials)
                .into_any_element()
        } else {
            Icon::new(IconName::FolderOpen)
                .small()
                .text_color(rgb(theme.muted))
                .into_any_element()
        };

        let project_pill = div()
            .id("project-selector")
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .max_w(px(260.))
            .px_2()
            .rounded_sm()
            .hover(move |pill| pill.bg(rgb(theme.hover)))
            .cursor_pointer()
            .child(project_prefix)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::MEDIUM)
                    .whitespace_nowrap()
                    .child(project_name),
            )
            .child(
                Icon::new(IconName::ChevronDown)
                    .xsmall()
                    .text_color(rgb(theme.muted)),
            )
            .on_click(cx.listener(|this, _, _, cx| this.open_project(cx)));

        let branch_pill = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .max_w(px(180.))
            .px_2()
            .rounded_sm()
            .text_color(rgb(if self.project.is_some() {
                theme.text_dim
            } else {
                theme.disabled
            }))
            .child(IconName::GitBranch)
            .child(
                div()
                    .flex_none()
                    .text_size(px(12.5))
                    .whitespace_nowrap()
                    .child(branch),
            );

        let run_configuration = div()
            .flex()
            .items_center()
            .gap_2()
            .h(px(28.))
            .max_w(px(230.))
            .px_2()
            .rounded_sm()
            .text_color(rgb(theme.disabled))
            .child("未配置运行项");

        let normal_header = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(40.))
            .px_1()
            .when(cfg!(target_os = "macos"), |header| header.pl(px(78.)))
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .text_color(rgb(theme.text))
            .when(!cfg!(target_os = "macos"), |header| {
                header.child(
                    icon_button("main-menu", IconName::Menu, theme)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_menu(cx))),
                )
            })
            .child(project_pill)
            .child(branch_pill)
            .child(self.render_titlebar_drag_region("workbench-titlebar-drag", cx))
            .child(run_configuration)
            .child(disabled_icon_button(IconName::Play, theme))
            .child(disabled_icon_button(IconName::Bug, theme))
            .child(disabled_icon_button(IconName::Search, theme))
            .child(disabled_icon_button(IconName::Sparkles, theme))
            .child(
                icon_button("global-settings", IconName::Settings, theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.gear_menu_open = !this.gear_menu_open;
                        cx.notify();
                    },
                )),
            )
            .child(window_buttons(theme));

        #[cfg(target_os = "windows")]
        {
            if self.menu_open {
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(40.))
                    .px_1()
                    .bg(rgb(theme.background))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .text_color(rgb(theme.text))
                    .child(self.render_menu_items(cx))
                    .child(self.render_titlebar_drag_region("windows-menu-titlebar-drag", cx))
                    .child(window_buttons(theme))
            } else {
                normal_header
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            normal_header
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn render_classic_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        if !self.menu_open {
            return div().into_any_element();
        }
        let disabled = [
            "Edit", "View", "Navigate", "Code", "Run", "Tools", "Git", "Window", "Help",
        ];
        let close_item = div()
            .id("menu-close-project")
            .h(px(24.))
            .px_2()
            .flex()
            .items_center()
            .rounded_sm()
            .when(self.project.is_some(), |item| {
                item.hover(move |item| item.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child("File · Close Project")
                    .on_click(cx.listener(|this, _, window, cx| this.close_project(window, cx)))
            })
            .when(self.project.is_none(), |item| {
                item.text_color(rgb(theme.disabled))
                    .child("File · Close Project")
            });
        div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(28.))
            .px_2()
            .flex_none()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .id("menu-open-project")
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .rounded_sm()
                    .hover(move |item| item.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child("File · Open Project…")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.menu_open = false;
                        this.open_project(cx);
                    })),
            )
            .child(close_item)
            .children(disabled.into_iter().map(|label| {
                div()
                    .h(px(24.))
                    .px_2()
                    .flex()
                    .items_center()
                    .text_color(rgb(theme.disabled))
                    .child(label)
            }))
            .into_any_element()
    }

    #[cfg(target_os = "windows")]
    fn render_menu_items(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut items = Vec::new();
        for menu in MainMenu::ALL {
            items.push(self.render_menu_item(menu, cx));
        }
        div()
            .flex()
            .items_center()
            .gap_1()
            .children(items)
            .into_any_element()
    }

    #[cfg(target_os = "windows")]
    fn render_menu_item(&self, menu: MainMenu, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let active = self.open_menu == Some(menu);
        div()
            .id(menu.label())
            .h(px(28.))
            .w(px(MENU_ITEM_W))
            .flex()
            .items_center()
            .justify_center()
            .rounded_sm()
            .text_color(rgb(if active { theme.accent } else { theme.text_dim }))
            .when(active, |item| item.bg(rgb(theme.accent_soft)))
            .hover(move |item| item.bg(rgb(theme.hover)))
            .cursor_pointer()
            .child(menu.label())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_menu = if this.open_menu == Some(menu) {
                    None
                } else {
                    Some(menu)
                };
                cx.notify();
            }))
            .into_any_element()
    }

    #[cfg(target_os = "windows")]
    fn render_menu_dropdown(&self, menu: MainMenu, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let project_open = self.project.is_some();
        let left = px(MENU_BAR_LEFT + menu.index() as f32 * (MENU_ITEM_W + MENU_ITEM_GAP));
        let mut items: Vec<AnyElement> = Vec::new();
        match menu {
            MainMenu::File => {
                items.push(
                    menu_action("menu-open-project", "打开项目…", Some("Ctrl+O"), theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.open_menu = None;
                            this.menu_open = false;
                            this.open_project(cx);
                        }))
                        .into_any_element(),
                );
                items.push(if project_open {
                    menu_action("menu-close-project", "关闭项目", None, theme)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_menu = None;
                            this.menu_open = false;
                            this.close_project(window, cx);
                        }))
                        .into_any_element()
                } else {
                    menu_disabled("关闭项目", theme).into_any_element()
                });
            }
            MainMenu::Edit => {
                for label in ["撤销", "重做"] {
                    items.push(menu_placeholder(label, theme).into_any_element());
                }
                items.push(menu_separator(theme).into_any_element());
                for label in ["剪切", "复制", "粘贴", "全选"] {
                    items.push(menu_placeholder(label, theme).into_any_element());
                }
            }
            MainMenu::View => {
                items.push(
                    menu_action("menu-fullscreen", "进入/退出全屏", None, theme)
                        .on_click(cx.listener(|this, _, window, _cx| {
                            this.open_menu = None;
                            this.menu_open = false;
                            window.toggle_fullscreen();
                        }))
                        .into_any_element(),
                );
            }
            MainMenu::Window => {
                items.push(
                    menu_action("menu-minimize", "最小化", None, theme)
                        .on_click(cx.listener(|this, _, window, _cx| {
                            this.open_menu = None;
                            this.menu_open = false;
                            window.minimize_window();
                        }))
                        .into_any_element(),
                );
            }
            MainMenu::Navigate
            | MainMenu::Code
            | MainMenu::Run
            | MainMenu::Tools
            | MainMenu::Git
            | MainMenu::Help => {
                items.push(
                    div()
                        .flex()
                        .items_center()
                        .h(px(28.))
                        .px_2()
                        .text_color(rgb(theme.disabled))
                        .child("尚未提供")
                        .into_any_element(),
                );
            }
        }
        div()
            .absolute()
            .top(px(40.))
            .left(left)
            .w(px(216.))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .bg(rgb(theme.background))
            .occlude()
            .children(items)
            .into_any_element()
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
                .items_start()
                .min_w_full()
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
            .size_full()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .h(px(36.))
                    .px_2()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(div().font_weight(FontWeight::SEMIBOLD).child("Project"))
                    .child(div().w(px(28.))),
            )
            .child(
                div()
                    .id("project-panel-scroll")
                    .flex_1()
                    .overflow_scrollbar()
                    .child(tree),
            )
    }

    fn render_tree_row(&self, row: TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let path = row.path.clone();
        let icon = classify_file_icon(&row.path, row.kind);
        let directory_marker = match row.kind {
            NodeKind::Directory if !row.loading && row.expanded => Some(IconName::ChevronDown),
            NodeKind::Directory if !row.loading => Some(IconName::ChevronRight),
            _ => None,
        };
        let marker_text = match row.kind {
            NodeKind::Directory if row.loading => "…",
            NodeKind::Symlink => "↗",
            NodeKind::Other => "?",
            NodeKind::Directory | NodeKind::File => "",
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
            .flex_shrink_0()
            .whitespace_nowrap()
            .when(row.selected, |line| {
                line.bg(rgb(theme.selected))
                    .border_1()
                    .border_color(rgb(theme.selected_border))
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(12.))
                    .text_color(rgb(theme.muted_2))
                    .when_some(directory_marker, |marker, icon| {
                        marker.child(Icon::new(icon).xsmall())
                    })
                    .when(directory_marker.is_none(), |marker| {
                        marker.child(marker_text)
                    }),
            )
            .child(file_icon_badge(icon, row.expanded, theme))
            .child(div().flex_none().whitespace_nowrap().child(row.name));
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
            .items_start()
            .min_w_full()
            .flex_shrink_0()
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

    fn settings_query(&self, cx: &Context<Self>) -> String {
        self.settings_search.read(cx).value().to_string()
    }

    fn resize_settings_dialog(
        &mut self,
        event: &DragMoveEvent<SettingsResizeDrag>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let drag = event.drag(cx);
        let Some(start) = drag.start.get() else {
            return;
        };
        let delta_x = f32::from(event.event.position.x - start.x);
        let delta_y = f32::from(event.event.position.y - start.y);
        let resize_width = matches!(
            drag.edge,
            SettingsResizeEdge::Right | SettingsResizeEdge::BottomRight
        );
        let resize_height = matches!(
            drag.edge,
            SettingsResizeEdge::Bottom | SettingsResizeEdge::BottomRight
        );
        let bounds = window.bounds().size;
        let (width, height) = resize_centered_settings_dialog(
            drag.width,
            drag.height,
            delta_x,
            delta_y,
            resize_width,
            resize_height,
            f32::from(bounds.width),
            f32::from(bounds.height),
        );
        if self.settings_dialog_width != width || self.settings_dialog_height != height {
            self.settings_dialog_width = width;
            self.settings_dialog_height = height;
            cx.notify();
        }
    }

    fn render_settings_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let query = self.settings_query(cx);
        let page = self.settings_page;

        let mut nav = div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(238.))
            .flex_none()
            .h_full()
            .min_h(px(0.))
            .overflow_scrollbar()
            .px_2()
            .py_2()
            .bg(rgb(theme.raised))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .h(px(30.))
                    .mb_2()
                    .child(Input::new(&self.settings_search)),
            );

        if search_matches(&query, "外观与行为 外观 theme appearance 主题 浅色 深色") {
            nav = nav.child(nav_group("外观与行为", theme)).child(
                settings_nav_item(
                    "settings-nav-appearance",
                    "外观",
                    page == SettingsPage::Appearance,
                    true,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_page = SettingsPage::Appearance;
                    cx.notify();
                })),
            );
        }
        if search_matches(
            &query,
            "项目与文件 文件可见性 visibility rules 规则 隐藏 显示",
        ) {
            nav = nav.child(nav_group("项目与文件", theme)).child(
                settings_nav_item(
                    "settings-nav-visibility",
                    "文件可见性",
                    page == SettingsPage::FileVisibility,
                    true,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.settings_page = SettingsPage::FileVisibility;
                    cx.notify();
                })),
            );
        }
        for category in UNAVAILABLE_CATEGORIES {
            if search_matches(&query, category) {
                nav = nav
                    .child(nav_group(*category, theme))
                    .child(settings_nav_item(
                        format!("settings-nav-{category}"),
                        format!("{category} · 尚未提供"),
                        false,
                        false,
                        theme,
                    ));
            }
        }
        nav.into_any_element()
    }

    fn render_settings_appearance(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let preference = self.settings.ui.theme;
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(section_title("主题", theme))
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        theme_choice(
                            "theme-system",
                            "跟随系统",
                            "自动适应系统外观",
                            preference == ThemePreference::System,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_theme_preference(ThemePreference::System, window, cx)
                        })),
                    )
                    .child(
                        theme_choice(
                            "theme-light",
                            "浅色",
                            "始终使用浅色主题",
                            preference == ThemePreference::Light,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_theme_preference(ThemePreference::Light, window, cx)
                        })),
                    )
                    .child(
                        theme_choice(
                            "theme-dark",
                            "深色",
                            "始终使用深色主题",
                            preference == ThemePreference::Dark,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.set_theme_preference(ThemePreference::Dark, window, cx)
                        })),
                    ),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.muted))
                    .child("预览在整个工作台立即生效；点击“应用”或“确定”后保存，取消则还原。"),
            )
            .child(div().h(px(1.)).w_full().bg(rgb(theme.border)))
            .child(section_title("工作台布局", theme))
            .child(
                div()
                    .text_size(px(11.5))
                    .line_height(relative(1.55))
                    .text_color(rgb(theme.muted))
                    .child("Project 栏宽度和底部工具区高度可通过拖动边界调整，并在拖动结束后自动保存在本机。打开的项目、标签及目录展开状态不会保存到设置中。"),
            )
            .into_any_element()
    }

    fn render_settings_visibility(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let project_open = self.project.is_some();
        let project_title = self
            .project
            .as_ref()
            .map(|project| format!("当前项目 · {}", project.name))
            .unwrap_or_else(|| "当前项目".to_owned());
        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(rgb(theme.muted))
                    .child(
                        "仅影响 Project 树 · 项目规则覆盖全局规则 · 同组从上到下，最后匹配者生效。",
                    ),
            )
            .child(section_title("规则来源（只读）", theme))
            .child(read_only_row(
                "内置隐藏：target、build、out、.gradle、.idea、node_modules",
                theme,
            ))
            .child(read_only_row(
                "保护项：.git/、.x-idea/ 与 .DS_Store 始终隐藏，显示规则也不能解除保护",
                theme,
            ))
            .child(read_only_row(
                "项目根 .gitignore：作为树的基础判定，不能在此编辑",
                theme,
            ))
            .child(div().h(px(1.)).w_full().bg(rgb(theme.border)))
            .child(self.render_rule_group("全局规则", RuleScope::Global, true, cx))
            .child(div().h(px(1.)).w_full().bg(rgb(theme.border)))
            .child(self.render_rule_group(&project_title, RuleScope::Project, project_open, cx))
            .into_any_element()
    }

    fn render_rule_group(
        &self,
        title: &str,
        scope: RuleScope,
        enabled: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let rules = match scope {
            RuleScope::Global => self.settings.global_rules.clone(),
            RuleScope::Project => self.project_settings.rules.clone(),
        };
        let global_rules = self.settings.global_rules.clone();
        let project_rules = self.project_settings.rules.clone();
        let editing = self.rule_editor.is_some_and(|editor| editor.scope == scope);
        let mut group = div()
            .flex()
            .flex_col()
            .gap_2()
            .when(!enabled, |group| group.opacity(0.55))
            .child(
                div()
                    .flex()
                    .items_center()
                    .child(section_title(title.to_owned(), theme))
                    .child(div().flex_1())
                    .child(div().text_size(px(11.)).text_color(rgb(theme.muted)).child(
                        if enabled {
                            "拖动排序"
                        } else {
                            "不可编辑"
                        },
                    )),
            );
        if !enabled {
            return group
                .child(
                    read_only_row("未打开项目：打开项目后才能添加或修改项目规则。", theme)
                        .text_color(rgb(theme.disabled)),
                )
                .into_any_element();
        }
        if rules.is_empty() && !editing {
            group = group.child(div().text_color(rgb(theme.muted)).child("暂无规则"));
        }
        for (index, rule) in rules.into_iter().enumerate() {
            let effect = rule_effect(scope.settings_scope(), index, &global_rules, &project_rules);
            let action = match rule.action {
                RuleAction::Show => "显示",
                RuleAction::Hide => "隐藏",
            };
            let drag = RuleDrag {
                scope,
                index,
                label: format!("{action}  {}", rule.path),
                background: theme.raised,
                border: theme.border_strong,
                text: theme.text,
            };
            let row = div()
                .id(format!("rule-row-{}-{index}", scope.label()))
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .py_2()
                .rounded_sm()
                .border_1()
                .border_color(rgb(theme.border))
                .bg(rgb(theme.raised))
                .when(effect != RuleEffect::Current, |row| row.opacity(0.58))
                .drag_over::<RuleDrag>(move |style, dragged, _, _| {
                    if dragged.scope == scope {
                        style.bg(rgb(theme.accent_soft))
                    } else {
                        style
                    }
                })
                .on_drop(cx.listener(move |this, dragged: &RuleDrag, _, cx| {
                    if dragged.scope == scope {
                        this.reorder_rule(scope, dragged.index, index, cx);
                    }
                }))
                .child(rule_action_tag(action, rule.action, theme))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(11.5))
                        .child(rule.path.to_string()),
                )
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme.muted))
                        .child(effect.label()),
                )
                .child(
                    div()
                        .id(format!("drag-rule-{}-{index}", scope.label()))
                        .px_1()
                        .cursor_move()
                        .text_color(rgb(theme.muted))
                        .child("≡")
                        .on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone())),
                )
                .child(
                    action_button(
                        format!("remove-rule-{}-{index}", scope.label()),
                        "删除",
                        theme,
                    )
                    .on_click(
                        cx.listener(move |this, _, _, cx| this.remove_rule(scope, index, cx)),
                    ),
                );
            group = group.child(row);
        }
        if editing {
            group
                .child(self.render_rule_editor(scope, cx))
                .into_any_element()
        } else {
            group
                .child(
                    action_button(
                        format!("add-rule-{}", scope.label()),
                        format!("＋ 添加{}规则", scope.label()),
                        theme,
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.begin_rule_edit(scope, RuleAction::Hide, window, cx)
                    })),
                )
                .into_any_element()
        }
    }

    fn render_rule_editor(&self, scope: RuleScope, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let editor = self.rule_editor.expect("rule editor is visible");
        let input = self.rule_input.read(cx).value().to_string();
        let existing = match scope {
            RuleScope::Global => &self.settings.global_rules,
            RuleScope::Project => &self.project_settings.rules,
        };
        let validation =
            (!input.trim().is_empty()).then(|| build_rule(&input, editor.action, existing));
        let can_add = matches!(validation, Some(Ok(_)));
        let error = validation
            .and_then(Result::err)
            .map(|error| error.to_string());
        div()
            .flex()
            .flex_col()
            .gap_2()
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.selected_border))
            .bg(rgb(theme.accent_soft))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        toggle_button(
                            format!("rule-hide-{}", scope.label()),
                            "隐藏",
                            editor.action == RuleAction::Hide,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_rule_action(RuleAction::Hide, cx)
                        })),
                    )
                    .child(
                        toggle_button(
                            format!("rule-show-{}", scope.label()),
                            "显示",
                            editor.action == RuleAction::Show,
                            theme,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_rule_action(RuleAction::Show, cx)
                        })),
                    )
                    .child(div().flex_1().child(Input::new(&self.rule_input)))
                    .child(if can_add {
                        action_button(format!("confirm-rule-{}", scope.label()), "添加", theme)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_rule(window, cx)
                            }))
                            .into_any_element()
                    } else {
                        disabled_action_button("添加", theme).into_any_element()
                    })
                    .child(
                        action_button(format!("cancel-rule-{}", scope.label()), "取消", theme)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_rule_edit(window, cx)
                            })),
                    ),
            )
            .child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(if error.is_some() {
                        theme.error
                    } else {
                        theme.muted
                    }))
                    .child(error.unwrap_or_else(|| {
                        "相对项目根；支持 *、?、**、[]；区分大小写。显示具体后代时只露出可确定的祖先。".to_owned()
                    })),
            )
            .into_any_element()
    }

    fn render_gear_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        div()
            .absolute()
            .top(px(40.))
            .right(px(96.))
            .w(px(216.))
            .p_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .bg(rgb(theme.background))
            .occlude()
            .child(
                div()
                    .id("gear-menu-settings")
                    .flex()
                    .items_center()
                    .h(px(28.))
                    .px_2()
                    .rounded_sm()
                    .hover(move |item| item.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(IconName::Settings)
                    .child(div().ml_2().child("设置…"))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(11.))
                            .text_color(rgb(theme.muted))
                            .child("Ctrl+Alt+S"),
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.gear_menu_open = false;
                        this.open_settings(cx);
                    })),
            )
            .child(menu_placeholder("项目结构", theme))
            .child(menu_placeholder("插件", theme))
            .into_any_element()
    }

    fn welcome_query(&self, cx: &Context<Self>) -> String {
        self.welcome_search.read(cx).value().trim().to_lowercase()
    }

    fn render_welcome(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.background))
            .text_color(rgb(theme.text))
            .on_modifiers_changed(
                cx.listener(|this, event, _, cx| this.handle_modifiers(event, cx)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .justify_center()
                    .h(px(40.))
                    .flex_none()
                    .bg(rgb(theme.background))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(rgb(theme.muted))
                            .child("Welcome to X IDEA"),
                    )
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            // Windows 右上角 3 个窗口按钮 × 46px，macOS 左上角红黄绿灯安全区
                            .when(cfg!(target_os = "windows"), |drag| drag.right(px(138.)))
                            .when(cfg!(target_os = "macos"), |drag| drag.left(px(78.)))
                            .child(self.render_titlebar_drag_region("welcome-titlebar-drag", cx)),
                    )
                    .child(
                        div()
                            .absolute()
                            .right_0()
                            .top_0()
                            .h_full()
                            .flex()
                            .items_center()
                            .child(window_buttons(theme)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(self.render_welcome_nav(cx))
                    .child(self.render_welcome_main(cx)),
            )
            .into_any_element()
    }

    fn render_welcome_nav(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let mut nav = div()
            .flex()
            .flex_col()
            .gap_1()
            .w(px(234.))
            .flex_none()
            .min_h(px(0.))
            .overflow_scrollbar()
            .px_2()
            .py_3()
            .bg(rgb(theme.raised))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .pb_3()
                    .child(
                        img(app_brand_icon(self.theme_kind))
                            .w(px(36.))
                            .h(px(36.))
                            .rounded(px(8.))
                            .flex_none(),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("X IDEA"),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.muted))
                                    .child(env!("CARGO_PKG_VERSION")),
                            ),
                    ),
            )
            .child(welcome_nav_item(
                "▤".into(),
                "项目",
                true,
                true,
                theme,
                None,
            ));
        for (glyph, label) in [
            ("⎇", "从版本控制获取"),
            ("✚", "新建项目"),
            ("◈", "插件"),
            ("☰", "学习"),
        ] {
            nav = nav.child(welcome_nav_item(
                glyph.into(),
                label,
                false,
                false,
                theme,
                Some("尚未提供"),
            ));
        }
        nav.child(div().flex_1())
            .child(
                div()
                    .id("welcome-settings")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(30.))
                    .px_3()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .text_size(px(12.))
                    .hover(move |item| item.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(IconName::Settings)
                    .child("设置…")
                    .on_click(cx.listener(|this, _, _, cx| this.open_settings(cx))),
            )
            .into_any_element()
    }

    fn render_welcome_main(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let query = self.welcome_query(cx);
        let rows = self
            .recent
            .projects
            .iter()
            .filter(|entry| {
                query.is_empty()
                    || entry.name().to_lowercase().contains(&query)
                    || entry.path.to_string_lossy().to_lowercase().contains(&query)
            })
            .cloned()
            .collect::<Vec<_>>();
        let has_history = !self.recent.projects.is_empty();

        let mut main = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .bg(rgb(theme.background))
            .px_4()
            .pt_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .pb_3()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .h(px(30.))
                            .child(Input::new(&self.welcome_search)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .flex_none()
                            .child(welcome_disabled_action_button("新建项目", theme))
                            .child(
                                welcome_primary_action_button("welcome-open", "打开项目", theme)
                                    .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
                            )
                            .child(welcome_disabled_action_button("从 VCS 获取", theme)),
                    ),
            );

        if rows.is_empty() {
            let (title, detail) = if has_history {
                ("没有匹配的项目", "换一个关键词，或清除搜索后重试。")
            } else {
                (
                    "还没有最近项目",
                    "打开一个 Maven 或 Gradle 项目开始。打开过的项目会出现在这里，下次启动可以直接进入。",
                )
            };
            main = main.child(
                div()
                    .flex()
                    .flex_1()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .pb_8()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(title),
                    )
                    .child(
                        div()
                            .max_w(px(340.))
                            .text_size(px(11.5))
                            .line_height(relative(1.6))
                            .text_color(rgb(theme.muted))
                            .child(detail),
                    )
                    .when(!has_history, |empty| {
                        empty.child(
                            primary_action_button("welcome-empty-open", "打开项目…", theme)
                                .on_click(cx.listener(|this, _, _, cx| this.open_project(cx))),
                        )
                    }),
            );
        } else {
            let mut list = div()
                .id("welcome-recent-scroll")
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .pt_2()
                .overflow_scrollbar();
            for entry in rows {
                let unavailable = self.recent_unavailable.contains(&entry.path);
                let menu_open = self
                    .recent_menu
                    .as_ref()
                    .is_some_and(|path| path == &entry.path);
                list = list.child(self.render_recent_row(entry, unavailable, menu_open, cx));
            }
            main = main.child(list);
        }

        main.when_some(self.recent_status.clone(), |main, status| {
            main.child(
                div()
                    .flex_none()
                    .pt_2()
                    .text_size(px(11.))
                    .text_color(rgb(theme.muted))
                    .child(status),
            )
        })
        .into_any_element()
    }

    fn render_recent_row(
        &self,
        entry: RecentProject,
        unavailable: bool,
        menu_open: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let theme = self.theme();
        let path = entry.path.clone();
        let name = entry.name();
        let initials = welcome_initials(&name);
        let tile = recent_tile_color(&name);
        let row = div()
            .flex()
            .flex_col()
            .child(
                div()
                    .id(format!("recent-row-{}", entry.path.display()))
                    .flex()
                    .items_center()
                    .gap_3()
                    .h(px(48.))
                    .px_2()
                    .rounded_md()
                    .when(unavailable, |row| row.opacity(0.55))
                    .hover(move |row| row.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(
                        div()
                            .w(px(32.))
                            .h(px(32.))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded_md()
                            .bg(rgb(tile))
                            .text_color(rgb(0xffffff))
                            .text_size(px(11.))
                            .font_weight(FontWeight::BOLD)
                            .child(initials),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w(px(0.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(12.5))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(name.clone()),
                                    )
                                    .when(unavailable, |line| {
                                        line.child(
                                            div()
                                                .px_1()
                                                .rounded_sm()
                                                .bg(rgb(theme.raised))
                                                .text_size(px(10.5))
                                                .text_color(rgb(theme.muted))
                                                .child("目录不可用"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.muted))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(display_path(&entry.path)),
                            ),
                    )
                    .child(
                        div()
                            .id(format!("recent-menu-{}", entry.path.display()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(26.))
                            .h(px(26.))
                            .rounded_sm()
                            .text_color(rgb(theme.muted))
                            .hover(move |button| button.bg(rgb(theme.raised)))
                            .child("⋮")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.recent_menu = if this.recent_menu.as_ref() == Some(&path) {
                                    None
                                } else {
                                    Some(path.clone())
                                };
                                cx.stop_propagation();
                                cx.notify();
                            })),
                    )
                    .on_click(cx.listener({
                        let path = entry.path.clone();
                        move |this, _, _, cx| this.open_recent_project(path.clone(), cx)
                    })),
            )
            .when(menu_open, |row| {
                row.child(
                    div().flex().justify_end().pb_1().child(
                        div()
                            .flex()
                            .gap_1()
                            .p_1()
                            .rounded_sm()
                            .border_1()
                            .border_color(rgb(theme.border_strong))
                            .bg(rgb(theme.background))
                            .child(
                                action_button(
                                    format!("recent-remove-{}", entry.path.display()),
                                    "从列表移除",
                                    theme,
                                )
                                .on_click(cx.listener({
                                    let path = entry.path.clone();
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.remove_recent_project(path.clone(), cx)
                                    }
                                })),
                            ),
                    ),
                )
            });
        row.into_any_element()
    }

    fn render_settings(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let (group, page_title) = self.settings_page.breadcrumb();
        let project_name = self
            .project
            .as_ref()
            .map(|project| project.name.clone())
            .unwrap_or_else(|| "未打开项目".to_owned());
        let page_body = match self.settings_page {
            SettingsPage::Appearance => self.render_settings_appearance(cx),
            SettingsPage::FileVisibility => self.render_settings_visibility(cx),
        };
        let dirty = self.settings_dirty();
        let saving = self.settings_saving;
        let bounds = window.bounds().size;
        let (dialog_width, dialog_height) = clamp_settings_dialog_size(
            self.settings_dialog_width,
            self.settings_dialog_height,
            f32::from(bounds.width),
            f32::from(bounds.height),
        );

        div()
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(0.42))
            // The dialog is modal: the workbench behind it must not receive mouse input.
            .occlude()
            .child(
                div()
                    .relative()
                    .w(px(dialog_width))
                    .h(px(dialog_height))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .on_drag_move(cx.listener(
                        |this, event: &DragMoveEvent<SettingsResizeDrag>, window, cx| {
                            this.resize_settings_dialog(event, window, cx)
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .h(px(42.))
                            .flex_none()
                            .px_4()
                            .border_b_1()
                            .border_color(rgb(theme.border))
                            .child("设置")
                            .child(
                                div()
                                    .text_color(rgb(theme.muted))
                                    .child(format!(" — {project_name}")),
                            )
                            .child(div().flex_1())
                            .child(if saving {
                                div()
                                    .w(px(28.))
                                    .h(px(28.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(rgb(theme.disabled))
                                    .child(IconName::X)
                                    .into_any_element()
                            } else {
                                icon_button("settings-close", IconName::X, theme)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.request_close_settings(cx)
                                        }),
                                    )
                                    .into_any_element()
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_hidden()
                            .child(self.render_settings_nav(cx))
                            .child(
                                div()
                                    .id("settings-page-scroll")
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .min_h(px(0.))
                                    .p_4()
                                    .gap_2()
                                    .overflow_scrollbar()
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.muted))
                                            .child(format!("{group} › {page_title}")),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(16.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .child(page_title),
                                    )
                                    .child(page_body)
                                    .children(self.settings_notes.iter().map(|note| {
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(if note.contains("失败") {
                                                theme.error
                                            } else {
                                                theme.muted
                                            }))
                                            .child(note.clone())
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .h(px(48.))
                            .flex_none()
                            .px_3()
                            .border_t_1()
                            .border_color(rgb(theme.border))
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.muted))
                                    .child("设置仅保存在本机"),
                            )
                            .child(div().flex_1())
                            .child(self.render_settings_confirm(cx))
                            .child(if saving {
                                disabled_action_button("确定", theme).into_any_element()
                            } else {
                                primary_action_button("settings-ok", "确定", theme)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| this.apply_settings(true, cx)),
                                    )
                                    .into_any_element()
                            })
                            .child(if saving {
                                disabled_action_button("取消", theme).into_any_element()
                            } else {
                                action_button("settings-cancel", "取消", theme)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.request_close_settings(cx)
                                        }),
                                    )
                                    .into_any_element()
                            })
                            .child(if dirty && !saving {
                                action_button("settings-apply", "应用", theme)
                                    .on_click(
                                        cx.listener(|this, _, _, cx| {
                                            this.apply_settings(false, cx)
                                        }),
                                    )
                                    .into_any_element()
                            } else {
                                disabled_action_button("应用", theme).into_any_element()
                            }),
                    )
                    .child(settings_resize_handle(
                        SettingsResizeEdge::Right,
                        dialog_width,
                        dialog_height,
                        theme,
                    ))
                    .child(settings_resize_handle(
                        SettingsResizeEdge::Bottom,
                        dialog_width,
                        dialog_height,
                        theme,
                    ))
                    .child(settings_resize_handle(
                        SettingsResizeEdge::BottomRight,
                        dialog_width,
                        dialog_height,
                        theme,
                    )),
            )
            .into_any_element()
    }
    fn render_settings_confirm(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        if self.settings_saving {
            return div()
                .text_color(rgb(theme.muted))
                .child("正在保存…")
                .into_any_element();
        }
        if !self.settings_confirm_discard {
            return div().into_any_element();
        }
        div()
            .flex()
            .items_center()
            .gap_2()
            .text_color(rgb(theme.warning))
            .child("有未保存的修改。")
            .child(
                action_button("放弃修改", "放弃修改", theme)
                    .on_click(cx.listener(|this, _, _, cx| this.close_settings(cx))),
            )
            .child(
                action_button("继续编辑", "继续编辑", theme).on_click(cx.listener(
                    |this, _, _, cx| {
                        this.settings_confirm_discard = false;
                        cx.notify();
                    },
                )),
            )
            .into_any_element()
    }

    fn render_editor(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = self.theme();
        let active = self.tabs.active_index();
        let tabs = self.tabs.tabs().to_vec();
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
            PreviewView::Loading => preview_message("正在读取只读预览…", theme.muted),
            PreviewView::Text { text, .. } => div()
                .id("preview-scroll")
                .flex_1()
                .overflow_scroll()
                .p_4()
                .font_family("Consolas")
                .text_size(px(13.))
                .child(text.clone())
                .into_any_element(),
            PreviewView::Unavailable {
                reason, details, ..
            } => div()
                .flex()
                .flex_1()
                .flex_col()
                .gap_2()
                .p_5()
                .child(div().child("无法预览"))
                .child(div().text_color(rgb(theme.muted)).child(reason.clone()))
                .child(div().text_color(rgb(theme.muted)).child(details.clone()))
                .into_any_element(),
            PreviewView::Error { message, .. } => {
                preview_message(format!("读取失败：{message}"), theme.error)
            }
            PreviewView::Deleted => preview_message("该文件已在 IDE 外删除。", theme.muted),
        };

        let show_diff_tab = self.repo_diff_tab.is_some() && !self.diff_in_separate_window;
        let diff_tab_active = show_diff_tab && self.repo_diff_tab_active;
        let diff_tab_title = self
            .repo_diff_tab
            .as_ref()
            .map(|tab| tab.title.clone())
            .unwrap_or_default();

        let body_content = if diff_tab_active {
            self.render_editor_repo_diff(theme, cx)
        } else {
            content
        };

        div()
            .flex()
            .flex_1()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(theme.editor))
            .child(
                div()
                    .id("preview-tabs-scroll")
                    .flex()
                    .h(px(36.))
                    .flex_none()
                    .overflow_scroll()
                    .bg(rgb(theme.background))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .children(tabs.into_iter().enumerate().map(|(index, tab)| {
                        let path = tab.path.clone();
                        let icon = classify_file_icon(&path, NodeKind::File);
                        div()
                            .flex()
                            .items_center()
                            .h_full()
                            .border_r_1()
                            .border_color(rgb(theme.border))
                            .when(!diff_tab_active && active == Some(index), |tab| {
                                tab.bg(rgb(theme.editor))
                                    .border_t_2()
                                    .border_color(rgb(theme.accent))
                            })
                            .child(
                                div()
                                    .id(format!("activate-tab-{index}"))
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .h_full()
                                    .pl_3()
                                    .pr_2()
                                    .cursor_pointer()
                                    .child(file_icon_badge(icon, false, theme))
                                    .child(tab.title)
                                    .on_click(cx.listener(
                                        move |this, event: &ClickEvent, _, cx| {
                                            this.activate_tab(index, cx);
                                            if event.click_count() == 2 {
                                                this.toggle_editor_maximize(cx);
                                            }
                                        },
                                    )),
                            )
                            .child(
                                div()
                                    .id(format!("close-tab-{index}"))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(26.))
                                    .h_full()
                                    .text_color(rgb(theme.muted))
                                    .hover(move |button| button.bg(rgb(theme.hover)))
                                    .cursor_pointer()
                                    .child(IconName::X)
                                    .on_click(
                                        cx.listener(move |this, _, _, cx| {
                                            this.close_tab(index, cx)
                                        }),
                                    ),
                            )
                    }))
                    .when(show_diff_tab, |bar| {
                        bar.child(
                            div()
                                .flex()
                                .items_center()
                                .h_full()
                                .border_r_1()
                                .border_color(rgb(theme.border))
                                .when(diff_tab_active, |tab| {
                                    tab.bg(rgb(theme.editor))
                                        .border_t_2()
                                        .border_color(rgb(theme.accent))
                                })
                                .child(
                                    div()
                                        .id("activate-repo-diff-tab")
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .h_full()
                                        .pl_3()
                                        .pr_2()
                                        .cursor_pointer()
                                        .text_size(px(12.5))
                                        .child(
                                            div().text_color(rgb(theme.accent)).child(
                                                Icon::new(IconName::ArrowLeftRight).xsmall(),
                                            ),
                                        )
                                        .child(diff_tab_title)
                                        .on_click(cx.listener(
                                            |this, event: &ClickEvent, _, cx| {
                                                this.repo_diff_tab_active = true;
                                                if event.click_count() == 2 {
                                                    this.toggle_editor_maximize(cx);
                                                } else {
                                                    cx.notify();
                                                }
                                            },
                                        )),
                                )
                                .child(
                                    div()
                                        .id("close-repo-diff-tab")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(26.))
                                        .h_full()
                                        .text_color(rgb(theme.muted))
                                        .hover(move |button| button.bg(rgb(theme.hover)))
                                        .cursor_pointer()
                                        .child(IconName::X)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.repo_diff_tab = None;
                                            this.repo_diff_tab_active = false;
                                            cx.notify();
                                        })),
                                ),
                        )
                    })
                    .child(
                        div()
                            .id("editor-tabs-blank")
                            .flex_1()
                            .h_full()
                            .min_w(px(24.))
                            .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                                if event.click_count() == 2 {
                                    this.toggle_editor_maximize(cx);
                                }
                            })),
                    ),
            )
            .child(body_content)
    }

    fn render_editor_repo_diff(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(state) = self.repo_diff_tab.as_ref() else {
            return div().into_any_element();
        };
        let diff_count = state.diff_count();
        let can_step = diff_count > 1;
        let counter = state.diff_counter_label();
        let mode = state.mode;
        let gear_open = state.gear_menu_open;

        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_none()
            .px_2()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(if can_step {
                git_small_icon_button("editor-diff-prev", IconName::ArrowUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.repo_diff_tab.as_mut() {
                            let c = tab.diff_count();
                            tab.active_diff_index = step_diff_index(tab.active_diff_index, c, -1);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            } else {
                git_disabled_small_icon(IconName::ArrowUp, theme).into_any_element()
            })
            .child(if can_step {
                git_small_icon_button("editor-diff-next", IconName::ArrowDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.repo_diff_tab.as_mut() {
                            let c = tab.diff_count();
                            tab.active_diff_index = step_diff_index(tab.active_diff_index, c, 1);
                            cx.notify();
                        }
                    }))
                    .into_any_element()
            } else {
                git_disabled_small_icon(IconName::ArrowDown, theme).into_any_element()
            })
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(
                div()
                    .id("editor-diff-mode-toggle")
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(22.))
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.raised))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_dim))
                    .hover(move |b| b.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(mode.label())
                    .child(Icon::new(IconName::ChevronDown).xsmall())
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.repo_diff_tab.as_mut() {
                            tab.mode = tab.mode.toggled();
                            cx.notify();
                        }
                    })),
            )
            .child(git_diff_disabled_pill("Do not ignore", theme))
            .child(git_diff_disabled_pill("Highlight words", theme))
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(
                div()
                    .id("editor-diff-popout-btn")
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(22.))
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.raised))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_dim))
                    .hover(move |b| b.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(Icon::new(IconName::SquareArrowOutUpRight).xsmall())
                    .child("独立窗口")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pop_out_repo_diff_window(cx);
                    })),
            )
            .child(
                git_small_icon_button("editor-diff-gear", IconName::Settings, gear_open, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(tab) = this.repo_diff_tab.as_mut() {
                            tab.gear_menu_open = !tab.gear_menu_open;
                            cx.notify();
                        }
                    })),
            )
            .child(git_disabled_small_icon(IconName::CircleQuestionMark, theme))
            .child(div().flex_1())
            .when_some(counter, |bar, text| {
                bar.child(
                    div()
                        .pr_1()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.muted))
                        .child(text),
                )
            });

        let gear_menu = div()
            .id("editor-diff-gear-menu")
            .absolute()
            .top(px(32.))
            .left(px(410.))
            .w(px(230.))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .bg(rgb(theme.background))
            .shadow_md()
            .occlude()
            .child(diff_menu_disabled_row("Annotate with Git Blame", theme))
            .child(diff_menu_disabled_row("✓ Show Line Numbers", theme))
            .child(diff_menu_disabled_row("Show Whitespaces", theme))
            .child(diff_menu_disabled_row("Soft-Wrap", theme))
            .child(div().my_1().h(px(1.)).bg(rgb(theme.border)))
            .child(
                div()
                    .id("editor-diff-menu-popout")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme.text))
                    .hover(move |item| item.bg(rgb(theme.selected)))
                    .cursor_pointer()
                    .child(Icon::new(IconName::SquareArrowOutUpRight).xsmall())
                    .child("Show Diff in Separate Window")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.pop_out_repo_diff_window(cx);
                    })),
            );

        div()
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(toolbar)
            .child(render_repo_diff_body(
                "editor-repo-diff-scroll",
                state,
                theme,
            ))
            .when(gear_open, |pane| {
                pane.child(
                    div()
                        .id("editor-diff-gear-backdrop")
                        .absolute()
                        .inset_0()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(tab) = this.repo_diff_tab.as_mut() {
                                tab.gear_menu_open = false;
                                cx.notify();
                            }
                        })),
                )
                .child(gear_menu)
            })
            .into_any_element()
    }

    fn render_bottom_content(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        if self.bottom_tool == Some(BottomTool::Git) {
            return self.render_git_panel(theme, cx);
        }
        let label = self.bottom_tool.map(BottomTool::label).unwrap_or_default();
        let header = div()
            .flex()
            .items_center()
            .h(px(32.))
            .flex_none()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .id("bottom-tool-header-title")
                    .flex()
                    .items_center()
                    .h_full()
                    .px_3()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(label)
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.toggle_bottom_maximize(cx);
                        }
                    })),
            )
            .child(
                div()
                    .id("bottom-tool-header-zoom")
                    .flex_1()
                    .h_full()
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.toggle_bottom_maximize(cx);
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pr_2()
                    .child(git_disabled_small_icon(IconName::EllipsisVertical, theme))
                    .child(
                        git_small_icon_button("bottom-tool-hide", IconName::Minus, false, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_bottom_tool(cx))),
                    ),
            );
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.background))
            .border_t_1()
            .border_color(rgb(theme.border))
            .child(header)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .p_3()
                    .text_size(px(12.5))
                    .text_color(rgb(theme.muted))
                    .child(format!("{label} 工具窗口尚未实现。")),
            )
            .into_any_element()
    }

    fn render_git_panel(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let active_tab = self.git_panel.active_tab;
        let local_active = active_tab == GitPanelTab::LocalChanges;
        let log_active = active_tab == GitPanelTab::Log;
        let header = div()
            .flex()
            .items_center()
            .h(px(32.))
            .flex_none()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .id("git-header-title")
                    .flex()
                    .items_center()
                    .h_full()
                    .px_3()
                    .text_size(px(12.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Git")
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.toggle_bottom_maximize(cx);
                        }
                    })),
            )
            .child(
                div()
                    .id("git-tab-local-changes")
                    .flex()
                    .items_center()
                    .h_full()
                    .px_3()
                    .text_size(px(12.5))
                    .text_color(rgb(if local_active {
                        theme.text
                    } else {
                        theme.muted
                    }))
                    .when(local_active, |tab| {
                        tab.border_b_2().border_color(rgb(theme.accent))
                    })
                    .hover(move |tab| tab.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child("Local Changes")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.switch_git_tab(GitPanelTab::LocalChanges, cx)
                    })),
            )
            .child(
                div()
                    .id("git-tab-log")
                    .flex()
                    .items_center()
                    .h_full()
                    .px_3()
                    .text_size(px(12.5))
                    .text_color(rgb(if log_active { theme.text } else { theme.muted }))
                    .when(log_active, |tab| {
                        tab.border_b_2().border_color(rgb(theme.accent))
                    })
                    .hover(move |tab| tab.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child("Log")
                    .on_click(
                        cx.listener(|this, _, _, cx| this.switch_git_tab(GitPanelTab::Log, cx)),
                    ),
            )
            .child(
                div()
                    .id("git-header-zoom")
                    .flex_1()
                    .h_full()
                    .on_click(cx.listener(|this, event: &ClickEvent, _, cx| {
                        if event.click_count() == 2 {
                            this.toggle_bottom_maximize(cx);
                        }
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .pr_2()
                    .child(git_disabled_small_icon(IconName::EllipsisVertical, theme))
                    .child(
                        git_small_icon_button("git-panel-hide", IconName::Minus, false, theme)
                            .on_click(cx.listener(|this, _, _, cx| this.close_bottom_tool(cx))),
                    ),
            );
        let body = if log_active {
            self.render_git_log(theme, cx)
        } else {
            let workbench = cx.entity();
            let changes_width = clamp_git_changes_width(self.git_panel.changes_width);
            let main_area: AnyElement = if self.git_panel.show_diff_preview {
                gpui_kit::base::h_resizable("git-local-changes-split")
                    .on_resize(move |state, _, cx| {
                        let Some(width) = state.read(cx).sizes().first().copied() else {
                            return;
                        };
                        let width = clamp_git_changes_width(u32::from(width) as u16);
                        workbench.update(cx, |workbench, _| {
                            workbench.git_panel.changes_width = width;
                        });
                    })
                    .child(
                        gpui_kit::base::resizable_panel()
                            .size(px(changes_width as f32))
                            .size_range(
                                px(GIT_CHANGES_WIDTH_MIN as f32)..px(GIT_CHANGES_WIDTH_MAX as f32),
                            )
                            .fixed()
                            .flex_none()
                            .child(self.render_git_changes(theme, cx)),
                    )
                    .child(gpui_kit::base::resizable_panel().child(self.render_git_diff(theme, cx)))
                    .into_any_element()
            } else {
                self.render_git_changes(theme, cx)
            };
            div()
                .flex()
                .flex_1()
                .min_h(px(0.))
                .overflow_hidden()
                .child(self.render_git_toolbar(theme, cx))
                .child(
                    div()
                        .flex()
                        .flex_1()
                        .min_w(px(0.))
                        .min_h(px(0.))
                        .overflow_hidden()
                        .child(main_area),
                )
                .into_any_element()
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.background))
            .border_t_1()
            .border_color(rgb(theme.border))
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_git_log(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let workbench = cx.entity();
        let show_branches = self.git_log.show_branches_pane;
        let show_details = self.git_log.show_details_pane;
        let refs_width = clamp_log_refs_width(self.git_log.refs_width);
        let details_width = clamp_log_details_width(self.git_log.details_width);

        let left_vbar = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .w(px(30.))
            .flex_none()
            .py_1()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                git_small_icon_button(
                    "log-toggle-branches",
                    if show_branches {
                        IconName::ChevronLeft
                    } else {
                        IconName::ChevronRight
                    },
                    false,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.git_log.show_branches_pane = !this.git_log.show_branches_pane;
                    cx.notify();
                })),
            )
            .child(git_disabled_small_icon(IconName::Plus, theme))
            .child(git_disabled_small_icon(IconName::ArrowDown, theme))
            .child(
                git_small_icon_button("log-expand-refs", IconName::ChevronsUpDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_log.collapsed_ref_groups = [false; 3];
                        cx.notify();
                    })),
            )
            .child(
                git_small_icon_button("log-collapse-refs", IconName::ChevronsDownUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_log.collapsed_ref_groups = [true; 3];
                        cx.notify();
                    })),
            )
            .child(git_disabled_small_icon(IconName::Settings, theme));

        let center_and_right: AnyElement = if show_details {
            let wb_details = workbench.clone();
            gpui_kit::base::h_resizable("git-log-center-details")
                .on_resize(move |state, _, cx| {
                    let Some(width) = state.read(cx).sizes().get(1).copied() else {
                        return;
                    };
                    let width = clamp_log_details_width(u32::from(width) as u16);
                    wb_details.update(cx, |wb, _| {
                        wb.git_log.details_width = width;
                    });
                })
                .child(
                    gpui_kit::base::resizable_panel().child(self.render_git_log_commits(theme, cx)),
                )
                .child(
                    gpui_kit::base::resizable_panel()
                        .size(px(details_width as f32))
                        .size_range(
                            px(LOG_DETAILS_WIDTH_MIN as f32)..px(LOG_DETAILS_WIDTH_MAX as f32),
                        )
                        .fixed()
                        .flex_none()
                        .child(self.render_git_log_details(theme, cx)),
                )
                .into_any_element()
        } else {
            self.render_git_log_commits(theme, cx)
        };

        let main_split: AnyElement = if show_branches {
            let wb_refs = workbench.clone();
            gpui_kit::base::h_resizable("git-log-refs-split")
                .on_resize(move |state, _, cx| {
                    let Some(width) = state.read(cx).sizes().first().copied() else {
                        return;
                    };
                    let width = clamp_log_refs_width(u32::from(width) as u16);
                    wb_refs.update(cx, |wb, _| {
                        wb.git_log.refs_width = width;
                    });
                })
                .child(
                    gpui_kit::base::resizable_panel()
                        .size(px(refs_width as f32))
                        .size_range(px(LOG_REFS_WIDTH_MIN as f32)..px(LOG_REFS_WIDTH_MAX as f32))
                        .fixed()
                        .flex_none()
                        .child(self.render_git_log_refs(theme, cx)),
                )
                .child(gpui_kit::base::resizable_panel().child(center_and_right))
                .into_any_element()
        } else {
            center_and_right
        };

        div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(left_vbar)
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_w(px(0.))
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(main_split),
            )
            .into_any_element()
    }

    fn render_git_log_refs(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let query = self
            .log_ref_search
            .read(cx)
            .value()
            .trim()
            .to_ascii_lowercase();
        let scope = self.git_log.scope.clone();
        let search_bar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_none()
            .px_2()
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                div()
                    .text_color(rgb(theme.muted))
                    .child(Icon::new(IconName::Search).xsmall()),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .child(Input::new(&self.log_ref_search).appearance(false).xsmall()),
            );

        let content = match &self.git_log.refs {
            GitLogRefsView::Idle | GitLogRefsView::Loading => {
                git_panel_message("正在读取分支引用…", theme.muted)
            }
            GitLogRefsView::NotRepository => git_panel_message("非 Git 仓库", theme.muted),
            GitLogRefsView::Error(err) => {
                git_panel_message(format!("读取分支失败：{err}"), theme.error)
            }
            GitLogRefsView::Ready(snapshot) => {
                let mut rows: Vec<AnyElement> = Vec::new();
                let all_selected = scope == x_idea_git::LogRefScope::All;
                let head_selected = scope == x_idea_git::LogRefScope::Head;

                rows.push(
                    div()
                        .id("log-ref-all")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(24.))
                        .px_2()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .when(all_selected, |r| r.bg(rgb(theme.selected)))
                        .hover(move |r| r.bg(rgb(theme.hover)))
                        .text_color(rgb(theme.text))
                        .child("全部提交")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.git_log.scope = x_idea_git::LogRefScope::All;
                            this.request_git_log_page(false, cx);
                            cx.notify();
                        }))
                        .into_any_element(),
                );
                rows.push(
                    div()
                        .id("log-ref-head")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(24.))
                        .px_2()
                        .rounded_sm()
                        .cursor_pointer()
                        .text_size(px(12.))
                        .when(head_selected, |r| r.bg(rgb(theme.selected)))
                        .hover(move |r| r.bg(rgb(theme.hover)))
                        .text_color(rgb(theme.text_dim))
                        .child("HEAD (Current Branch)")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.select_log_scope(x_idea_git::LogRefScope::Head, cx);
                        }))
                        .into_any_element(),
                );

                let groups: [(&str, usize, &[x_idea_git::LogRef]); 3] = [
                    ("Local", 0, &snapshot.local),
                    ("Remote", 1, &snapshot.remote),
                    ("Tags", 2, &snapshot.tags),
                ];
                for (group_name, g_idx, refs) in groups {
                    let filtered: Vec<&x_idea_git::LogRef> = refs
                        .iter()
                        .filter(|r| {
                            query.is_empty() || r.display_name.to_ascii_lowercase().contains(&query)
                        })
                        .collect();
                    if filtered.is_empty() && g_idx == 2 {
                        continue;
                    }
                    let collapsed = self.git_log.collapsed_ref_groups[g_idx];
                    rows.push(
                        div()
                            .id(format!("log-ref-group-{g_idx}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .h(px(24.))
                            .px_2()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .text_size(px(12.))
                            .child(
                                div().w(px(14.)).text_color(rgb(theme.muted)).child(
                                    Icon::new(if collapsed {
                                        IconName::ChevronRight
                                    } else {
                                        IconName::ChevronDown
                                    })
                                    .xsmall(),
                                ),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.text))
                                    .child(group_name),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.git_log.collapsed_ref_groups[g_idx] =
                                    !this.git_log.collapsed_ref_groups[g_idx];
                                cx.notify();
                            }))
                            .into_any_element(),
                    );
                    if collapsed {
                        continue;
                    }
                    for (idx, item) in filtered.into_iter().enumerate() {
                        let ref_scope = x_idea_git::LogRefScope::Ref(item.full_name.clone());
                        let is_selected = scope == ref_scope;
                        let icon_color = if item.is_current {
                            theme.warning
                        } else if item.kind == x_idea_git::LogRefKind::Remote {
                            theme.yaml
                        } else {
                            theme.muted
                        };
                        rows.push(
                            div()
                                .id(format!("log-ref-{g_idx}-{idx}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .h(px(24.))
                                .pl(px(22.))
                                .pr_2()
                                .rounded_sm()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .when(is_selected, |r| r.bg(rgb(theme.selected)))
                                .hover(move |r| r.bg(rgb(theme.hover)))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(rgb(icon_color))
                                        .child(Icon::new(IconName::GitBranch).xsmall()),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(12.))
                                        .when(item.is_current, |t| {
                                            t.font_weight(FontWeight::SEMIBOLD)
                                                .text_color(rgb(theme.text))
                                        })
                                        .when(!item.is_current, |t| {
                                            t.text_color(rgb(theme.text_dim))
                                        })
                                        .child(item.display_name.clone()),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.select_log_scope(ref_scope.clone(), cx);
                                }))
                                .into_any_element(),
                        );
                    }
                }
                div()
                    .id("git-log-refs-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .p_1()
                    .overflow_scroll()
                    .children(rows)
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(search_bar)
            .child(content)
            .into_any_element()
    }

    fn render_git_log_commits(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let open_menu = self.git_log.open_filter_menu;
        let author_val = self.git_log.author_filter.as_deref().unwrap_or("");
        let path_val = self.git_log.path_filter.as_deref().unwrap_or("");
        let text_val = self.log_text_search.read(cx).value().trim().to_owned();
        let has_any_filter = self.git_log.scope != x_idea_git::LogRefScope::All
            || !text_val.is_empty()
            || !author_val.is_empty()
            || !path_val.is_empty()
            || self.git_log.date != x_idea_git::LogDateFilter::All;

        let branch_label = match &self.git_log.scope {
            x_idea_git::LogRefScope::All => "Branch".to_owned(),
            x_idea_git::LogRefScope::Head => "Branch: HEAD".to_owned(),
            x_idea_git::LogRefScope::Ref(r) => {
                let short = r
                    .strip_prefix("refs/heads/")
                    .or_else(|| r.strip_prefix("refs/remotes/"))
                    .or_else(|| r.strip_prefix("refs/tags/"))
                    .unwrap_or(r);
                format!("Branch: {short}")
            }
        };
        let user_label = if author_val.is_empty() {
            "User".to_owned()
        } else {
            format!("User: {author_val}")
        };
        let date_label = if self.git_log.date == x_idea_git::LogDateFilter::All {
            "Date".to_owned()
        } else {
            format!("Date: {}", self.git_log.date.label())
        };
        let path_label = if path_val.is_empty() {
            "Paths".to_owned()
        } else {
            format!("Paths: {path_val}")
        };

        let filter_bar =
            div()
                .flex()
                .items_center()
                .gap_1()
                .h(px(30.))
                .flex_none()
                .px_2()
                .bg(rgb(theme.background))
                .border_b_1()
                .border_color(rgb(theme.border))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .w(px(210.))
                        .h(px(22.))
                        .px_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(rgb(theme.border_strong))
                        .bg(rgb(theme.editor))
                        .child(
                            div()
                                .text_color(rgb(theme.muted))
                                .child(Icon::new(IconName::Search).xsmall()),
                        )
                        .child(
                            div().flex_1().min_w(px(0.)).child(
                                Input::new(&self.log_text_search).appearance(false).xsmall(),
                            ),
                        )
                        .child(
                            div()
                                .id("log-filter-regex")
                                .px(px(3.))
                                .rounded(px(3.))
                                .text_size(px(10.5))
                                .cursor_pointer()
                                .when(self.git_log.regex, |b| {
                                    b.bg(rgb(theme.accent_soft)).text_color(rgb(theme.accent))
                                })
                                .when(!self.git_log.regex, |b| b.text_color(rgb(theme.muted)))
                                .hover(move |b| b.bg(rgb(theme.hover)))
                                .child(".*")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.git_log.regex = !this.git_log.regex;
                                    this.request_git_log_page(false, cx);
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .id("log-filter-case")
                                .px(px(3.))
                                .rounded(px(3.))
                                .text_size(px(10.5))
                                .cursor_pointer()
                                .when(self.git_log.case_sensitive, |b| {
                                    b.bg(rgb(theme.accent_soft)).text_color(rgb(theme.accent))
                                })
                                .when(!self.git_log.case_sensitive, |b| {
                                    b.text_color(rgb(theme.muted))
                                })
                                .hover(move |b| b.bg(rgb(theme.hover)))
                                .child("Cc")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.git_log.case_sensitive = !this.git_log.case_sensitive;
                                    this.request_git_log_page(false, cx);
                                    cx.notify();
                                })),
                        ),
                )
                .child(log_filter_pill(
                    "log-filter-branch",
                    branch_label,
                    self.git_log.scope != x_idea_git::LogRefScope::All
                        || open_menu == Some(LogFilterMenu::Branch),
                    theme,
                    cx.listener(|this, _, window, cx| {
                        let opening = this.git_log.open_filter_menu != Some(LogFilterMenu::Branch);
                        this.git_log.open_filter_menu = opening.then_some(LogFilterMenu::Branch);
                        this.git_log.branch_submenu = None;
                        if opening {
                            this.log_branch_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        cx.notify();
                    }),
                ))
                .child(log_filter_pill(
                    "log-filter-user",
                    user_label,
                    !author_val.is_empty() || open_menu == Some(LogFilterMenu::User),
                    theme,
                    cx.listener(|this, _, window, cx| {
                        let opening = this.git_log.open_filter_menu != Some(LogFilterMenu::User);
                        this.git_log.open_filter_menu = opening.then_some(LogFilterMenu::User);
                        this.git_log.branch_submenu = None;
                        if opening {
                            this.log_author_input
                                .update(cx, |input, cx| input.set_value("", window, cx));
                        }
                        cx.notify();
                    }),
                ))
                .child(log_filter_pill(
                    "log-filter-date",
                    date_label,
                    self.git_log.date != x_idea_git::LogDateFilter::All
                        || open_menu == Some(LogFilterMenu::Date),
                    theme,
                    cx.listener(|this, _, _, cx| {
                        this.git_log.open_filter_menu = (this.git_log.open_filter_menu
                            != Some(LogFilterMenu::Date))
                        .then_some(LogFilterMenu::Date);
                        this.git_log.branch_submenu = None;
                        cx.notify();
                    }),
                ))
                .child(log_filter_pill(
                    "log-filter-paths",
                    path_label,
                    !path_val.is_empty() || open_menu == Some(LogFilterMenu::Paths),
                    theme,
                    cx.listener(|this, _, window, cx| {
                        let opening = this.git_log.open_filter_menu != Some(LogFilterMenu::Paths);
                        this.git_log.open_filter_menu = opening.then_some(LogFilterMenu::Paths);
                        this.git_log.branch_submenu = None;
                        if opening {
                            let existing = this.git_log.path_filter.clone().unwrap_or_default();
                            this.log_path_input
                                .update(cx, |input, cx| input.set_value(existing, window, cx));
                        }
                        cx.notify();
                    }),
                ))
                .when(has_any_filter, |bar| {
                    bar.child(
                        div()
                            .id("log-filter-clear")
                            .flex()
                            .items_center()
                            .h(px(22.))
                            .px_2()
                            .rounded_sm()
                            .text_size(px(11.))
                            .text_color(rgb(theme.muted))
                            .hover(move |b| b.bg(rgb(theme.hover)).text_color(rgb(theme.text)))
                            .cursor_pointer()
                            .child("清除")
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.clear_log_filters(window, cx);
                            })),
                    )
                })
                .child(
                    div()
                        .id("log-filter-bar-blank")
                        .flex_1()
                        .h_full()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if this.git_log.open_filter_menu.is_some() {
                                this.git_log.open_filter_menu = None;
                                this.git_log.branch_submenu = None;
                                cx.notify();
                            }
                        })),
                )
                .child(
                    git_small_icon_button("log-refresh", IconName::RefreshCw, false, theme)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.refresh_git_log(cx);
                        })),
                )
                .child(
                    git_small_icon_button(
                        "log-toggle-details",
                        IconName::PanelRight,
                        self.git_log.show_details_pane,
                        theme,
                    )
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_log.show_details_pane = !this.git_log.show_details_pane;
                        cx.notify();
                    })),
                );

        let list = match &self.git_log.commits_view {
            GitLogCommitsView::Idle | GitLogCommitsView::Loading => {
                git_panel_message("正在读取提交历史…", theme.muted)
            }
            GitLogCommitsView::NotRepository => {
                git_panel_message("此项目不是 Git 仓库", theme.muted)
            }
            GitLogCommitsView::Error(err) => {
                git_panel_message(format!("读取提交历史失败：{err}"), theme.error)
            }
            GitLogCommitsView::Ready if self.git_log.commits.is_empty() => {
                git_panel_message("没有匹配的提交记录", theme.muted)
            }
            GitLogCommitsView::Ready => {
                let commit_count = self.git_log.commits.len();
                let item_count = commit_count + usize::from(self.git_log.has_more);
                let max_lanes = self
                    .git_log
                    .graph_rows
                    .iter()
                    .map(|r| r.max_lanes)
                    .max()
                    .unwrap_or(1)
                    .min(8);
                let is_shallow = self.git_log.is_shallow;

                let virtual_list = uniform_list(
                    "git-log-commits-list",
                    item_count,
                    cx.processor(
                        move |workbench, visible_range: std::ops::Range<usize>, _, cx| {
                            if workbench.git_log.has_more
                                && !workbench.git_log.commits_in_flight
                                && visible_range.end
                                    >= workbench.git_log.commits.len().saturating_sub(15)
                            {
                                let entity = cx.entity().downgrade();
                                cx.defer(move |cx| {
                                    let _ = entity.update(cx, |wb, cx| {
                                        wb.request_git_log_page(true, cx);
                                    });
                                });
                            }

                            let theme = workbench.theme();
                            let theme_kind = workbench.theme_kind;
                            let mut rendered = Vec::with_capacity(
                                visible_range.end.saturating_sub(visible_range.start),
                            );

                            for idx in visible_range {
                                if idx >= workbench.git_log.commits.len() {
                                    let loading_more = workbench.git_log.commits_in_flight;
                                    rendered.push(
                                        div()
                                            .id("git-log-load-more")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w_full()
                                            .h(px(25.))
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.accent))
                                            .hover(move |r| r.bg(rgb(theme.hover)))
                                            .cursor_pointer()
                                            .child(if loading_more {
                                                "正在加载更多提交…"
                                            } else {
                                                "加载更多提交…"
                                            })
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                this.request_git_log_page(true, cx);
                                            }))
                                            .into_any_element(),
                                    );
                                    continue;
                                }

                                let commit = &workbench.git_log.commits[idx];
                                let selected = workbench.git_log.selected_oid.as_deref()
                                    == Some(commit.oid.as_str());
                                let oid = commit.oid.clone();
                                let graph_cell = workbench.git_log.graph_rows.get(idx).map(|row| {
                                    let has_stem = workbench
                                        .git_log
                                        .top_stems
                                        .get(idx)
                                        .copied()
                                        .unwrap_or(false);
                                    render_commit_graph_row(row, has_stem, max_lanes, theme_kind)
                                });
                                let subject_color = if commit.is_merge() {
                                    theme.muted
                                } else {
                                    theme.text
                                };
                                let badges = compact_ref_badges(&commit.refs)
                                    .into_iter()
                                    .take(3)
                                    .map(|badge| render_log_ref_badge(&badge, theme))
                                    .collect::<Vec<_>>();
                                let date_text = format_commit_timestamp(commit.committer_timestamp);

                                rendered.push(
                                    div()
                                        .id(format!("git-log-commit-{idx}"))
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .w_full()
                                        .h(px(25.))
                                        .pr_3()
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .cursor_pointer()
                                        .when(selected, |r| r.bg(rgb(theme.selected)))
                                        .hover(move |r| r.bg(rgb(theme.hover)))
                                        .when_some(graph_cell, |r, cell| r.child(cell))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(12.))
                                                .text_color(rgb(subject_color))
                                                .child(commit.subject.clone()),
                                        )
                                        .when(!badges.is_empty(), |r| {
                                            r.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap_1()
                                                    .flex_none()
                                                    .children(badges),
                                            )
                                        })
                                        .child(
                                            div()
                                                .w(px(92.))
                                                .flex_none()
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(11.5))
                                                .text_color(rgb(theme.text_dim))
                                                .child(commit.author_name.clone()),
                                        )
                                        .child(
                                            div()
                                                .w(px(108.))
                                                .flex_none()
                                                .flex()
                                                .justify_end()
                                                .text_size(px(11.))
                                                .text_color(rgb(theme.muted))
                                                .child(date_text),
                                        )
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.select_log_commit(oid.clone(), cx);
                                        }))
                                        .into_any_element(),
                                );
                            }
                            rendered
                        },
                    ),
                )
                .flex_1()
                .size_full()
                .track_scroll(&self.git_log.scroll_handle);

                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .when(is_shallow, |col| {
                        col.child(
                            div()
                                .flex_none()
                                .px_3()
                                .py_1()
                                .bg(rgb(theme.raised))
                                .border_b_1()
                                .border_color(rgb(theme.border))
                                .text_size(px(11.))
                                .text_color(rgb(theme.warning))
                                .child("浅克隆仓库：仅显示本地已拉取的历史提交"),
                        )
                    })
                    .child(
                        div()
                            .id("git-log-commits-viewport")
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h(px(0.))
                            .overflow_hidden()
                            .child(virtual_list)
                            .vertical_scrollbar(&self.git_log.scroll_handle),
                    )
                    .into_any_element()
            }
        };

        let popover = open_menu.map(|menu| self.render_git_log_filter_popover(menu, theme, cx));

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(theme.editor))
            .child(filter_bar)
            .child(list)
            .when_some(popover, |pane, menu| {
                pane.child(
                    div()
                        .id("log-filter-backdrop")
                        .absolute()
                        .top(px(30.))
                        .left_0()
                        .right_0()
                        .bottom_0()
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.git_log.open_filter_menu = None;
                            this.git_log.branch_submenu = None;
                            cx.notify();
                        })),
                )
                .child(menu)
            })
            .into_any_element()
    }

    fn render_git_log_filter_popover(
        &self,
        menu: LogFilterMenu,
        theme: WorkbenchTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let left_offset = match menu {
            LogFilterMenu::Branch => px(222.),
            LogFilterMenu::User => px(290.),
            LogFilterMenu::Date => px(350.),
            LogFilterMenu::Paths => px(410.),
        };
        let mut container = div()
            .id("log-filter-popover")
            .absolute()
            .top(px(32.))
            .left(left_offset)
            .w(px(230.))
            .max_h(px(260.))
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .bg(rgb(theme.background))
            .shadow_md()
            .occlude()
            .flex()
            .flex_col()
            .gap_1();

        match menu {
            LogFilterMenu::Branch => {
                let search = self.log_branch_input.read(cx).value().trim().to_owned();
                let current_scope = self.git_log.scope.clone();
                let all_selected = current_scope == x_idea_git::LogRefScope::All;
                let head_selected = current_scope == x_idea_git::LogRefScope::Head;
                let star_gold = 0xe5b53b;

                let search_row = div()
                    .flex_none()
                    .h(px(43.))
                    .px_2()
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_1()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(if search.is_empty() {
                                theme.border_strong
                            } else {
                                theme.accent
                            }))
                            .bg(rgb(theme.editor))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.muted))
                                    .child(Icon::new(IconName::Search).xsmall()),
                            )
                            .child(
                                div().flex_1().min_w(px(0.)).child(
                                    Input::new(&self.log_branch_input)
                                        .appearance(false)
                                        .xsmall(),
                                ),
                            )
                            .when(!search.is_empty(), |box_row| {
                                box_row.child(
                                    div()
                                        .id("pop-branch-search-clear")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(16.))
                                        .h(px(16.))
                                        .rounded(px(8.))
                                        .bg(rgb(theme.hover))
                                        .text_color(rgb(theme.muted))
                                        .cursor_pointer()
                                        .child(Icon::new(IconName::X).xsmall())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.log_branch_input.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                            cx.notify();
                                        })),
                                )
                            }),
                    );

                if !search.is_empty() {
                    let matches: Vec<x_idea_git::LogRef> = match &self.git_log.refs {
                        GitLogRefsView::Ready(snapshot) => filter_branch_refs(snapshot, &search),
                        _ => Vec::new(),
                    };
                    let match_count = matches.len();
                    let list_h = ((match_count.min(7) as f32) * 28.).max(28.);
                    let matches_rc = std::rc::Rc::new(matches);
                    let active_scope = current_scope.clone();
                    let list_body: AnyElement = if match_count == 0 {
                        div()
                            .px_3()
                            .py_3()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.muted))
                            .child("没有匹配的分支或标签")
                            .into_any_element()
                    } else {
                        let list = uniform_list(
                            "pop-branch-search-list",
                            match_count,
                            cx.processor(
                                move |_wb, visible_range: std::ops::Range<usize>, _, cx| {
                                    let mut rendered = Vec::with_capacity(visible_range.len());
                                    for ix in visible_range {
                                        let Some(r) = matches_rc.get(ix) else {
                                            continue;
                                        };
                                        let scope =
                                            x_idea_git::LogRefScope::Ref(r.full_name.clone());
                                        let is_sel = active_scope == scope;
                                        let (badge_label, badge_color) = match r.kind {
                                            x_idea_git::LogRefKind::Local => ("Local", 0x2e9b5f),
                                            x_idea_git::LogRefKind::Remote => ("Remote", 0x6a7fd8),
                                            x_idea_git::LogRefKind::Tag => ("Tag", 0xb08a1f),
                                        };
                                        rendered.push(
                                            div()
                                                .id(format!("pop-branch-match-{ix}"))
                                                .w_full()
                                                .flex()
                                                .flex_none()
                                                .items_center()
                                                .gap_2()
                                                .h(px(28.))
                                                .pl_2()
                                                .pr(px(14.))
                                                .rounded(px(5.))
                                                .cursor_pointer()
                                                .when(is_sel, |row| row.bg(rgb(theme.selected)))
                                                .hover(move |row| row.bg(rgb(theme.selected)))
                                                .child(
                                                    div()
                                                        .w(px(14.))
                                                        .flex_none()
                                                        .text_color(rgb(theme.accent))
                                                        .when(is_sel, |c| {
                                                            c.child(
                                                                Icon::new(IconName::Check).xsmall(),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(px(0.))
                                                        .overflow_hidden()
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .text_size(px(12.))
                                                        .text_color(rgb(theme.text))
                                                        .when(is_sel, |t| {
                                                            t.font_weight(FontWeight::MEDIUM)
                                                        })
                                                        .child(r.display_name.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .px(px(5.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(rgb(theme.hover))
                                                        .text_size(px(10.))
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .text_color(rgb(badge_color))
                                                        .child(badge_label),
                                                )
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.apply_log_branch_scope(
                                                            scope.clone(),
                                                            window,
                                                            cx,
                                                        );
                                                    },
                                                ))
                                                .into_any_element(),
                                        );
                                    }
                                    rendered
                                },
                            ),
                        )
                        .size_full()
                        .track_scroll(&self.git_log.branch_search_scroll);

                        div()
                            .px(px(6.))
                            .pb_1()
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(list_h))
                                    .child(list)
                                    .vertical_scrollbar(&self.git_log.branch_search_scroll),
                            )
                            .into_any_element()
                    };

                    return div()
                        .id("log-filter-popover")
                        .absolute()
                        .top(px(32.))
                        .left(left_offset)
                        .w(px(300.))
                        .rounded(px(8.))
                        .border_1()
                        .border_color(rgb(theme.border_strong))
                        .bg(rgb(theme.background))
                        .shadow_md()
                        .occlude()
                        .flex()
                        .flex_col()
                        .child(search_row)
                        .child(
                            div()
                                .flex_none()
                                .px_3()
                                .pt(px(6.))
                                .pb(px(3.))
                                .text_size(px(10.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.muted))
                                .child(format!("匹配结果 · {match_count} 项")),
                        )
                        .child(list_body)
                        .child(
                            div()
                                .flex()
                                .flex_none()
                                .items_center()
                                .justify_between()
                                .h(px(26.))
                                .px_3()
                                .border_t_1()
                                .border_color(rgb(theme.border))
                                .text_size(px(10.5))
                                .text_color(rgb(theme.muted))
                                .child("↵ 选中首项 · Esc 关闭"),
                        )
                        .into_any_element();
                }

                // Default IDEA-style structured view: All + Favorites + Group Submenus
                let (favorite_refs, groups) = match &self.git_log.refs {
                    GitLogRefsView::Ready(snapshot) => (
                        collect_favorite_branch_refs(
                            snapshot,
                            &self.git_log.branch_favorites_added,
                            &self.git_log.branch_favorites_removed,
                        ),
                        collect_branch_menu_groups(snapshot),
                    ),
                    _ => (Vec::new(), Vec::new()),
                };

                let all_row = div()
                    .flex_none()
                    .h(px(35.))
                    .px(px(6.))
                    .flex()
                    .items_center()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .id("pop-branch-all")
                            .w_full()
                            .flex()
                            .flex_1()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(all_selected, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.selected)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .when(all_selected, |c| {
                                        c.child(Icon::new(IconName::Check).xsmall())
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .when(all_selected, |t| t.font_weight(FontWeight::MEDIUM))
                                    .child("全部分支"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply_log_branch_scope(
                                    x_idea_git::LogRefScope::All,
                                    window,
                                    cx,
                                );
                            })),
                    );

                let mut fav_rows: Vec<AnyElement> = Vec::with_capacity(favorite_refs.len() + 1);
                fav_rows.push(
                    div()
                        .id("pop-branch-head")
                        .w_full()
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(26.))
                        .px_2()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(head_selected, |r| r.bg(rgb(theme.selected)))
                        .hover(move |r| r.bg(rgb(theme.selected)))
                        .child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .text_size(px(12.))
                                .text_color(rgb(star_gold))
                                .child("★"),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(12.))
                                .text_color(rgb(theme.text))
                                .when(head_selected, |t| t.font_weight(FontWeight::MEDIUM))
                                .child("HEAD (当前分支)"),
                        )
                        .when(head_selected, |r| {
                            r.child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .child(Icon::new(IconName::Check).xsmall()),
                            )
                        })
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_log_branch_scope(x_idea_git::LogRefScope::Head, window, cx);
                        }))
                        .into_any_element(),
                );

                for (i, r) in favorite_refs.iter().enumerate() {
                    let scope = x_idea_git::LogRefScope::Ref(r.full_name.clone());
                    let is_sel = current_scope == scope;
                    let r_star = r.clone();
                    fav_rows.push(
                        div()
                            .id(format!("pop-branch-fav-{i}"))
                            .w_full()
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(is_sel, |row| row.bg(rgb(theme.selected)))
                            .hover(move |row| row.bg(rgb(theme.selected)))
                            .child(
                                div()
                                    .id(format!("pop-branch-fav-star-{i}"))
                                    .w(px(14.))
                                    .flex_none()
                                    .text_size(px(12.))
                                    .text_color(rgb(star_gold))
                                    .cursor_pointer()
                                    .child("★")
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.toggle_branch_favorite(&r_star, cx);
                                    })),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .when(is_sel, |t| t.font_weight(FontWeight::MEDIUM))
                                    .child(r.display_name.clone()),
                            )
                            .when(is_sel, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_color(rgb(theme.accent))
                                        .child(Icon::new(IconName::Check).xsmall()),
                                )
                            })
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_log_branch_scope(scope.clone(), window, cx);
                            }))
                            .into_any_element(),
                    );
                }

                let fav_count = fav_rows.len();
                let favs_h = ((fav_count as f32) * 26. + (fav_count.saturating_sub(1) as f32) + 4.)
                    .min(110.);
                let favorites_section = div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex()
                            .flex_none()
                            .items_center()
                            .h(px(24.))
                            .pl(px(36.))
                            .pr_3()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.muted))
                            .child("常用 (Favorites)"),
                    )
                    .child(
                        div()
                            .id("pop-branch-favs-scroll")
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .h(px(favs_h))
                            .px(px(6.))
                            .pb_1()
                            .overflow_scroll()
                            .children(fav_rows),
                    );

                let active_submenu = self.git_log.branch_submenu.clone();
                let group_rows = groups
                    .iter()
                    .enumerate()
                    .map(|(gi, (group, refs))| {
                        let is_open = active_submenu.as_ref() == Some(group);
                        let group_click = group.clone();
                        let group_hover = group.clone();
                        div()
                            .id(format!("pop-branch-group-{gi}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .h(px(28.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(is_open, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.selected)))
                            .child(div().w(px(14.)).flex_none())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .when(is_open, |t| t.font_weight(FontWeight::MEDIUM))
                                    .child(group.label()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_size(px(10.5))
                                    .text_color(rgb(theme.muted))
                                    .child(refs.len().to_string()),
                            )
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.muted))
                                    .child(Icon::new(IconName::ChevronRight).xsmall()),
                            )
                            .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
                                if *hovered
                                    && this.git_log.branch_submenu.as_ref() != Some(&group_hover)
                                {
                                    this.git_log.branch_submenu = Some(group_hover.clone());
                                    this.git_log
                                        .branch_submenu_scroll
                                        .scroll_to_item(0, ScrollStrategy::Top);
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.git_log.branch_submenu.as_ref() == Some(&group_click) {
                                    this.git_log.branch_submenu = None;
                                } else {
                                    this.git_log.branch_submenu = Some(group_click.clone());
                                    this.git_log
                                        .branch_submenu_scroll
                                        .scroll_to_item(0, ScrollStrategy::Top);
                                }
                                cx.notify();
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();

                let main_panel = div()
                    .w(px(222.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .shadow_md()
                    .occlude()
                    .flex()
                    .flex_col()
                    .child(search_row)
                    .child(all_row)
                    .child(favorites_section)
                    .child(if group_rows.is_empty() {
                        div()
                            .px_3()
                            .py_2()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.muted))
                            .child("暂无分支或标签")
                            .into_any_element()
                    } else {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(1.))
                            .px(px(6.))
                            .py_1()
                            .children(group_rows)
                            .into_any_element()
                    });

                let submenu_panel = active_submenu.and_then(|open_group| {
                    let (group_index, (_, refs)) = groups
                        .iter()
                        .enumerate()
                        .find(|(_, (g, _))| g == &open_group)?;
                    if refs.is_empty() {
                        return None;
                    }
                    let count = refs.len();
                    let list_h = ((count.min(8) as f32) * 28.).max(28.);
                    // 严格按固定高度累加：main 上边框(1) + search(43) + all(35) + 常用标题(24) + 常用列表(favs_h) + 分隔线(1) + 分组上内边距(4)
                    // 对齐 IDEA 红框规则：二级弹框外框顶边直接与对应一级分组行高亮条顶边 0px 齐平
                    let group_row_y =
                        1. + 43. + 35. + 24. + favs_h + 1. + 4. + (group_index as f32) * 29.;
                    let ideal_top = group_row_y.max(0.);
                    let submenu_total_h = list_h + 10.;
                    let top_offset = if self.workspace_zoom == WorkspaceZoom::BottomMaximized {
                        ideal_top
                    } else {
                        let max_visible_h =
                            (f32::from(clamp_bottom_height(self.settings.ui.bottom_height)) - 72.)
                                .max(120.);
                        ideal_top.min((max_visible_h - submenu_total_h).max(0.))
                    };
                    let refs_rc = std::rc::Rc::new(refs.clone());
                    let active_scope = current_scope.clone();
                    let list = uniform_list(
                        "pop-branch-submenu-list",
                        count,
                        cx.processor(move |wb, visible_range: std::ops::Range<usize>, _, cx| {
                            let mut rendered = Vec::with_capacity(visible_range.len());
                            for ix in visible_range {
                                let Some(r) = refs_rc.get(ix) else {
                                    continue;
                                };
                                let scope = x_idea_git::LogRefScope::Ref(r.full_name.clone());
                                let is_sel = active_scope == scope;
                                let is_fav = match &wb.git_log.refs {
                                    GitLogRefsView::Ready(snapshot) => is_favorite_branch_ref(
                                        snapshot,
                                        r,
                                        &wb.git_log.branch_favorites_added,
                                        &wb.git_log.branch_favorites_removed,
                                    ),
                                    _ => false,
                                };
                                let r_star = r.clone();
                                rendered.push(
                                    div()
                                        .id(format!("pop-branch-sub-{ix}"))
                                        .w_full()
                                        .flex()
                                        .flex_none()
                                        .items_center()
                                        .gap_2()
                                        .h(px(28.))
                                        .pl_2()
                                        .pr(px(14.))
                                        .rounded(px(5.))
                                        .cursor_pointer()
                                        .when(is_sel, |row| row.bg(rgb(theme.selected)))
                                        .hover(move |row| row.bg(rgb(theme.selected)))
                                        .child(
                                            div()
                                                .id(format!("pop-branch-sub-star-{ix}"))
                                                .w(px(14.))
                                                .flex_none()
                                                .text_size(px(12.))
                                                .text_color(rgb(if is_fav {
                                                    star_gold
                                                } else {
                                                    theme.muted
                                                }))
                                                .cursor_pointer()
                                                .child(if is_fav { "★" } else { "☆" })
                                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                    cx.stop_propagation()
                                                })
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.toggle_branch_favorite(&r_star, cx);
                                                })),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(12.))
                                                .text_color(rgb(theme.text))
                                                .when(is_sel, |t| t.font_weight(FontWeight::MEDIUM))
                                                .child(r.display_name.clone()),
                                        )
                                        .when(is_sel, |row| {
                                            row.child(
                                                div()
                                                    .flex_none()
                                                    .text_color(rgb(theme.accent))
                                                    .child(Icon::new(IconName::Check).xsmall()),
                                            )
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.apply_log_branch_scope(scope.clone(), window, cx);
                                        }))
                                        .into_any_element(),
                                );
                            }
                            rendered
                        }),
                    )
                    .size_full()
                    .track_scroll(&self.git_log.branch_submenu_scroll);

                    Some(
                        div()
                            .mt(px(top_offset))
                            .w(px(272.))
                            .py_1()
                            .px(px(6.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(rgb(theme.border_strong))
                            .bg(rgb(theme.background))
                            .shadow_md()
                            .occlude()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .relative()
                                    .w_full()
                                    .h(px(list_h))
                                    .child(list)
                                    .vertical_scrollbar(&self.git_log.branch_submenu_scroll),
                            ),
                    )
                });

                return div()
                    .id("log-filter-popover")
                    .absolute()
                    .top(px(32.))
                    .left(left_offset)
                    .flex()
                    .items_start()
                    .child(main_panel)
                    .when_some(submenu_panel, |wrap, sub| wrap.child(sub))
                    .into_any_element();
            }
            LogFilterMenu::User => {
                let search = self.log_author_input.read(cx).value().trim().to_owned();
                let search_lower = search.to_ascii_lowercase();
                let active_author = self.git_log.author_filter.as_deref();
                let current_user = match &self.git_log.refs {
                    GitLogRefsView::Ready(snapshot) => snapshot.current_user.clone(),
                    _ => None,
                };
                let filtered_authors: Vec<(String, String)> = self
                    .git_log
                    .known_authors
                    .iter()
                    .filter(|(name, email)| {
                        search_lower.is_empty()
                            || name.to_ascii_lowercase().contains(&search_lower)
                            || email.to_ascii_lowercase().contains(&search_lower)
                    })
                    .cloned()
                    .collect();

                let search_row = div()
                    .p_2()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .border_1()
                            .border_color(rgb(if search.is_empty() {
                                theme.border_strong
                            } else {
                                theme.accent
                            }))
                            .bg(rgb(theme.editor))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.muted))
                                    .child(Icon::new(IconName::Search).xsmall()),
                            )
                            .child(
                                div().flex_1().min_w(px(0.)).child(
                                    Input::new(&self.log_author_input)
                                        .appearance(false)
                                        .xsmall(),
                                ),
                            )
                            .when(!search.is_empty(), |box_row| {
                                box_row.child(
                                    div()
                                        .id("pop-user-search-clear")
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .w(px(16.))
                                        .h(px(16.))
                                        .rounded(px(8.))
                                        .bg(rgb(theme.hover))
                                        .text_color(rgb(theme.muted))
                                        .cursor_pointer()
                                        .child(Icon::new(IconName::X).xsmall())
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.log_author_input.update(cx, |input, cx| {
                                                input.set_value("", window, cx)
                                            });
                                            cx.notify();
                                        })),
                                )
                            }),
                    );

                let all_selected = active_author.is_none();
                let mut quick_section = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(6.))
                    .py_1()
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .child(
                        div()
                            .id("pop-user-all")
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(all_selected, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .when(all_selected, |c| {
                                        c.child(Icon::new(IconName::Check).xsmall())
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .when(all_selected, |t| t.font_weight(FontWeight::MEDIUM))
                                    .child("所有作者"),
                            )
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.apply_log_author_filter(None, window, cx);
                            })),
                    );

                if let Some(me) = current_user {
                    let me_selected = active_author == Some(me.as_str());
                    let me_click = me.clone();
                    quick_section = quick_section.child(
                        div()
                            .id("pop-user-me")
                            .flex()
                            .items_center()
                            .gap_2()
                            .h(px(26.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(me_selected, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .when(me_selected, |c| {
                                        c.child(Icon::new(IconName::Check).xsmall())
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .child("我 (me)"),
                            )
                            .child(
                                div()
                                    .max_w(px(110.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.muted))
                                    .child(me),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_log_author_filter(Some(me_click.clone()), window, cx);
                            })),
                    );
                }

                let author_rows = filtered_authors
                    .into_iter()
                    .take(20)
                    .enumerate()
                    .map(|(i, (name, email))| {
                        let is_sel = active_author == Some(name.as_str());
                        let initials = welcome_initials(&name);
                        let avatar_bg = recent_tile_color(&name);
                        let value = name.clone();
                        div()
                            .id(format!("pop-author-{i}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .h(px(34.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(is_sel, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .when(is_sel, |c| c.child(Icon::new(IconName::Check).xsmall())),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(20.))
                                    .h(px(20.))
                                    .rounded(px(10.))
                                    .flex_none()
                                    .bg(rgb(avatar_bg))
                                    .text_size(px(9.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(0xffffff))
                                    .child(initials),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(rgb(theme.text))
                                            .when(is_sel, |t| t.font_weight(FontWeight::MEDIUM))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .child(name),
                                    )
                                    .when(!email.is_empty(), |col| {
                                        col.child(
                                            div()
                                                .text_size(px(10.))
                                                .text_color(rgb(theme.muted))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .child(email),
                                        )
                                    }),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_log_author_filter(Some(value.clone()), window, cx);
                            }))
                            .into_any_element()
                    })
                    .collect::<Vec<_>>();

                let custom_apply_row = (!search.is_empty()).then(|| {
                    let query_apply = search.clone();
                    div()
                        .id("pop-user-apply-custom")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(28.))
                        .mx(px(6.))
                        .mb_1()
                        .px_2()
                        .rounded(px(5.))
                        .bg(rgb(theme.hover))
                        .cursor_pointer()
                        .hover(move |r| r.bg(rgb(theme.selected)))
                        .child(
                            div()
                                .flex_none()
                                .text_color(rgb(theme.accent))
                                .child(Icon::new(IconName::Search).xsmall()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.accent))
                                .child(format!("按 \"{search}\" 筛选")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(rgb(theme.muted))
                                .child("↵"),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_log_author_filter(Some(query_apply.clone()), window, cx);
                        }))
                });

                let footer = div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_3()
                    .border_t_1()
                    .border_color(rgb(theme.border))
                    .text_size(px(10.5))
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(theme.muted))
                            .child("↵ 筛选 · Esc 关闭"),
                    )
                    .when(active_author.is_some() || !search.is_empty(), |bar| {
                        bar.child(
                            div()
                                .id("pop-user-reset")
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.accent))
                                .cursor_pointer()
                                .child("重置")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_log_author_filter(None, window, cx);
                                })),
                        )
                    });

                return div()
                    .id("log-filter-popover")
                    .absolute()
                    .top(px(32.))
                    .left(left_offset)
                    .w(px(276.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .shadow_md()
                    .occlude()
                    .flex()
                    .flex_col()
                    .child(search_row)
                    .child(quick_section)
                    .child(
                        div()
                            .px_3()
                            .pt(px(6.))
                            .pb(px(2.))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.muted))
                            .child("仓库作者"),
                    )
                    .child(if author_rows.is_empty() {
                        div()
                            .px_3()
                            .py_2()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.muted))
                            .child("无匹配作者")
                            .into_any_element()
                    } else {
                        div()
                            .id("pop-user-authors-scroll")
                            .flex()
                            .flex_col()
                            .max_h(px(156.))
                            .px(px(6.))
                            .pb_1()
                            .overflow_scroll()
                            .children(author_rows)
                            .into_any_element()
                    })
                    .when_some(custom_apply_row, |pop, row| pop.child(row))
                    .child(footer)
                    .into_any_element();
            }
            LogFilterMenu::Date => {
                let options = [
                    x_idea_git::LogDateFilter::All,
                    x_idea_git::LogDateFilter::Last24Hours,
                    x_idea_git::LogDateFilter::Last7Days,
                    x_idea_git::LogDateFilter::Last30Days,
                    x_idea_git::LogDateFilter::LastYear,
                ];
                container = container.children(options.into_iter().enumerate().map(|(i, opt)| {
                    let selected = self.git_log.date == opt;
                    div()
                        .id(format!("pop-date-{i}"))
                        .px_2()
                        .py_1()
                        .rounded_sm()
                        .text_size(px(12.))
                        .when(selected, |r| r.bg(rgb(theme.selected)))
                        .hover(move |r| r.bg(rgb(theme.hover)))
                        .cursor_pointer()
                        .child(opt.label())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.set_log_date_filter(opt, cx);
                        }))
                }));
            }
            LogFilterMenu::Paths => {
                let search = self.log_path_input.read(cx).value().trim().to_owned();
                let active_path = self.git_log.path_filter.as_deref();
                let root_dirs: Vec<String> = self
                    .project
                    .as_ref()
                    .and_then(|p| p.children.get(&p.root))
                    .map(|entries| {
                        entries
                            .iter()
                            .filter(|e| e.kind == NodeKind::Directory)
                            .map(|e| format!("{}/", e.name.to_string_lossy()))
                            .take(8)
                            .collect()
                    })
                    .unwrap_or_default();

                let input_row =
                    div()
                        .p_2()
                        .border_b_1()
                        .border_color(rgb(theme.border))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .h(px(26.))
                                .px_2()
                                .rounded(px(5.))
                                .border_1()
                                .border_color(rgb(if search.is_empty() {
                                    theme.border_strong
                                } else {
                                    theme.accent
                                }))
                                .bg(rgb(theme.editor))
                                .child(
                                    div()
                                        .flex_none()
                                        .text_color(rgb(theme.muted))
                                        .child(Icon::new(IconName::Folder).xsmall()),
                                )
                                .child(div().flex_1().min_w(px(0.)).child(
                                    Input::new(&self.log_path_input).appearance(false).xsmall(),
                                ))
                                .when(!search.is_empty(), |box_row| {
                                    box_row.child(
                                        div()
                                            .id("pop-path-search-clear")
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .w(px(16.))
                                            .h(px(16.))
                                            .rounded(px(8.))
                                            .bg(rgb(theme.hover))
                                            .text_color(rgb(theme.muted))
                                            .cursor_pointer()
                                            .child(Icon::new(IconName::X).xsmall())
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.log_path_input.update(cx, |input, cx| {
                                                    input.set_value("", window, cx)
                                                });
                                                cx.notify();
                                            })),
                                    )
                                }),
                        );

                let all_selected = active_path.is_none();
                let mut quick_rows: Vec<AnyElement> = vec![
                    div()
                        .id("pop-path-all")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(24.))
                        .px_2()
                        .rounded(px(5.))
                        .cursor_pointer()
                        .when(all_selected, |r| r.bg(rgb(theme.selected)))
                        .hover(move |r| r.bg(rgb(theme.hover)))
                        .child(
                            div()
                                .w(px(14.))
                                .flex_none()
                                .text_color(rgb(theme.accent))
                                .when(all_selected, |c| {
                                    c.child(Icon::new(IconName::Check).xsmall())
                                }),
                        )
                        .child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme.text))
                                .child("全部路径"),
                        )
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.apply_log_path_filter(None, window, cx);
                        }))
                        .into_any_element(),
                ];
                for (i, dir_name) in root_dirs.into_iter().enumerate() {
                    let trimmed = dir_name.trim_end_matches('/').to_owned();
                    let is_sel = active_path == Some(trimmed.as_str())
                        || active_path == Some(dir_name.as_str());
                    let click_val = trimmed.clone();
                    quick_rows.push(
                        div()
                            .id(format!("pop-path-dir-{i}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .h(px(24.))
                            .px_2()
                            .rounded(px(5.))
                            .cursor_pointer()
                            .when(is_sel, |r| r.bg(rgb(theme.selected)))
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.accent))
                                    .when(is_sel, |c| c.child(Icon::new(IconName::Check).xsmall())),
                            )
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text_dim))
                                    .child(dir_name),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.apply_log_path_filter(Some(click_val.clone()), window, cx);
                            }))
                            .into_any_element(),
                    );
                }

                let custom_apply = (!search.is_empty()).then(|| {
                    let apply_val = search.clone();
                    div()
                        .id("pop-path-apply-custom")
                        .flex()
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .h(px(28.))
                        .mx(px(6.))
                        .mb_1()
                        .px_2()
                        .rounded(px(5.))
                        .bg(rgb(theme.hover))
                        .cursor_pointer()
                        .hover(move |r| r.bg(rgb(theme.selected)))
                        .child(
                            div()
                                .flex_1()
                                .min_w(px(0.))
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .text_ellipsis()
                                .text_size(px(11.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.accent))
                                .child(format!("按 \"{search}\" 筛选")),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_size(px(11.))
                                .text_color(rgb(theme.muted))
                                .child("↵"),
                        )
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_log_path_filter(Some(apply_val.clone()), window, cx);
                        }))
                });

                let footer = div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .px_3()
                    .border_t_1()
                    .border_color(rgb(theme.border))
                    .text_size(px(10.5))
                    .child(
                        div()
                            .flex_1()
                            .text_color(rgb(theme.muted))
                            .child("↵ 应用路径 · Esc 关闭"),
                    )
                    .when(active_path.is_some() || !search.is_empty(), |bar| {
                        bar.child(
                            div()
                                .id("pop-path-reset")
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(rgb(theme.accent))
                                .cursor_pointer()
                                .child("重置")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.apply_log_path_filter(None, window, cx);
                                })),
                        )
                    });

                return div()
                    .id("log-filter-popover")
                    .absolute()
                    .top(px(32.))
                    .left(left_offset)
                    .w(px(276.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .shadow_md()
                    .occlude()
                    .flex()
                    .flex_col()
                    .child(input_row)
                    .child(
                        div()
                            .px_3()
                            .pt(px(6.))
                            .pb(px(2.))
                            .text_size(px(10.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(rgb(theme.muted))
                            .child("快捷路径"),
                    )
                    .child(
                        div()
                            .id("pop-paths-scroll")
                            .flex()
                            .flex_col()
                            .max_h(px(148.))
                            .px(px(6.))
                            .pb_1()
                            .overflow_scroll()
                            .children(quick_rows),
                    )
                    .when_some(custom_apply, |pop, row| pop.child(row))
                    .child(footer)
                    .into_any_element();
            }
        }
        container.into_any_element()
    }

    fn render_git_log_details(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let workbench = cx.entity();
        let top_height = clamp_log_details_top_height(self.git_log.details_top_height);
        let root_name = self
            .project
            .as_ref()
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "repository".to_owned());

        let changed_files_toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_none()
            .px_2()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(
                git_small_icon_button("log-cf-show-diff", IconName::FileDiff, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let chosen = match &this.git_log.details {
                            GitCommitDetailsView::Ready(details) => this
                                .git_log
                                .selected_changed_path
                                .as_ref()
                                .and_then(|sel| {
                                    details.changed_files.iter().find(|f| &f.path == sel)
                                })
                                .or_else(|| details.changed_files.first())
                                .cloned(),
                            _ => None,
                        };
                        if let Some(file) = chosen {
                            this.open_commit_file_diff(file, cx);
                        }
                    })),
            )
            .child(
                git_small_icon_button(
                    "log-cf-group-dir",
                    IconName::FolderTree,
                    self.git_log.group_changed_files_by_dir,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| {
                    this.git_log.group_changed_files_by_dir =
                        !this.git_log.group_changed_files_by_dir;
                    cx.notify();
                })),
            )
            .child(div().flex_1())
            .child(
                git_small_icon_button("log-cf-expand", IconName::ChevronsUpDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.git_log.collapsed_changed_dirs.clear();
                        cx.notify();
                    })),
            )
            .child(
                git_small_icon_button("log-cf-collapse", IconName::ChevronsDownUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let GitCommitDetailsView::Ready(details) = &this.git_log.details {
                            this.git_log.collapsed_changed_dirs =
                                collect_changed_file_dir_keys(&details.changed_files);
                            cx.notify();
                        }
                    })),
            )
            .child(
                git_small_icon_button("log-cf-close", IconName::X, false, theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.git_log.show_details_pane = false;
                        cx.notify();
                    }),
                ),
            );

        let changed_files_list = match &self.git_log.details {
            GitCommitDetailsView::Empty => git_panel_message("选择提交以查看变更文件", theme.muted),
            GitCommitDetailsView::Loading => git_panel_message("正在读取变更文件…", theme.muted),
            GitCommitDetailsView::Error(err) => {
                git_panel_message(format!("读取失败：{err}"), theme.error)
            }
            GitCommitDetailsView::Ready(details) if details.changed_files.is_empty() => {
                git_panel_message("此提交无文件变更", theme.muted)
            }
            GitCommitDetailsView::Ready(details) => {
                let rows = build_changed_files_tree(
                    &root_name,
                    &details.changed_files,
                    &self.git_log.collapsed_changed_dirs,
                    self.git_log.group_changed_files_by_dir,
                );
                let items = rows
                    .into_iter()
                    .enumerate()
                    .map(|(idx, row)| match row {
                        ChangedFileRow::Directory {
                            key,
                            label,
                            depth,
                            file_count,
                            collapsed,
                        } => div()
                            .id(format!("log-cf-dir-{idx}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .h(px(24.))
                            .pl(px(8. + (depth as f32) * 14.))
                            .pr_2()
                            .rounded_sm()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .cursor_pointer()
                            .hover(move |r| r.bg(rgb(theme.hover)))
                            .child(
                                div()
                                    .w(px(14.))
                                    .flex_none()
                                    .text_color(rgb(theme.muted))
                                    .child(
                                        Icon::new(if collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .xsmall(),
                                    ),
                            )
                            .child(file_icon_badge(FileIconKind::Directory, !collapsed, theme))
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(rgb(theme.text))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(label),
                            )
                            .child(
                                div()
                                    .ml_1()
                                    .flex_none()
                                    .text_size(px(11.))
                                    .text_color(rgb(theme.muted))
                                    .child(format!("{file_count} 项")),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if !this.git_log.collapsed_changed_dirs.remove(&key) {
                                    this.git_log.collapsed_changed_dirs.insert(key.clone());
                                }
                                cx.notify();
                            }))
                            .into_any_element(),
                        ChangedFileRow::File {
                            change,
                            name,
                            directory_hint,
                            depth,
                        } => {
                            let selected =
                                self.git_log.selected_changed_path.as_ref() == Some(&change.path);
                            let icon_kind = classify_file_icon(&change.path, NodeKind::File);
                            let name_color = change_kind_color(change.change, theme);
                            div()
                                .id(format!("log-cf-file-{idx}"))
                                .flex()
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .h(px(24.))
                                .pl(px(16. + (depth as f32) * 14.))
                                .pr_2()
                                .rounded_sm()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .cursor_pointer()
                                .when(selected, |r| r.bg(rgb(theme.selected)))
                                .hover(move |r| r.bg(rgb(theme.hover)))
                                .child(file_icon_badge(icon_kind, false, theme))
                                .child(
                                    div()
                                        .text_size(px(12.))
                                        .text_color(rgb(name_color))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(name),
                                )
                                .when(!directory_hint.is_empty(), |r| {
                                    r.child(
                                        div()
                                            .flex_1()
                                            .min_w(px(0.))
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.muted))
                                            .child(directory_hint),
                                    )
                                })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_commit_file_diff(change.clone(), cx);
                                }))
                                .into_any_element()
                        }
                    })
                    .collect::<Vec<_>>();
                div()
                    .id("git-log-cf-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .py_1()
                    .overflow_scroll()
                    .children(items)
                    .into_any_element()
            }
        };

        let top_pane = div()
            .flex()
            .flex_col()
            .size_full()
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(changed_files_toolbar)
            .child(changed_files_list);

        let bottom_pane = match &self.git_log.details {
            GitCommitDetailsView::Empty => git_panel_message("未选择提交", theme.muted),
            GitCommitDetailsView::Loading => git_panel_message("正在加载提交详情…", theme.muted),
            GitCommitDetailsView::Error(err) => {
                git_panel_message(format!("详情读取失败：{err}"), theme.error)
            }
            GitCommitDetailsView::Ready(details) => {
                let timestamp = format_commit_timestamp(details.committer_timestamp);
                let branches_line: AnyElement = match &self.git_log.branches {
                    GitCommitBranchesView::Idle | GitCommitBranchesView::Loading => div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.muted))
                        .child("正在查询所属分支…")
                        .into_any_element(),
                    GitCommitBranchesView::Error(err) => div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.muted))
                        .child(format!("无法读取所属分支：{err}"))
                        .into_any_element(),
                    GitCommitBranchesView::Ready(branches) if branches.is_empty() => div()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.muted))
                        .child("不在任何本地或远端分支上")
                        .into_any_element(),
                    GitCommitBranchesView::Ready(branches) => {
                        let expand = self.git_log.expand_branches;
                        let limit = if expand { branches.len() } else { 3 };
                        let shown = branches
                            .iter()
                            .take(limit)
                            .cloned()
                            .collect::<Vec<_>>()
                            .join(", ");
                        let has_more_branches = !expand && branches.len() > 3;
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.muted))
                            .child(format!("In {} branches: {shown}", branches.len()))
                            .when(has_more_branches, |row| {
                                row.child(
                                    div()
                                        .id("log-branches-show-all")
                                        .text_color(rgb(theme.accent))
                                        .cursor_pointer()
                                        .child("Show all")
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.git_log.expand_branches = true;
                                            cx.notify();
                                        })),
                                )
                            })
                            .into_any_element()
                    }
                };
                div()
                    .id("git-log-detail-meta-scroll")
                    .flex()
                    .flex_col()
                    .gap_2()
                    .size_full()
                    .min_h(px(0.))
                    .p_3()
                    .overflow_scroll()
                    .bg(rgb(theme.background))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(rgb(theme.text))
                            .child(details.subject.clone()),
                    )
                    .when(!details.body.is_empty(), |col| {
                        col.child(
                            div()
                                .text_size(px(12.))
                                .text_color(rgb(theme.text_dim))
                                .child(details.body.clone()),
                        )
                    })
                    .child(
                        div()
                            .text_size(px(11.5))
                            .text_color(rgb(theme.text_dim))
                            .child(format!(
                                "{} {} <{}> on {timestamp}",
                                details.short_oid, details.author_name, details.author_email
                            )),
                    )
                    .child(branches_line)
                    .into_any_element()
            }
        };

        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .border_l_1()
            .border_color(rgb(theme.border))
            .child(
                gpui_kit::base::v_resizable("git-log-details-vertical")
                    .on_resize(move |state, _, cx| {
                        let Some(height) = state.read(cx).sizes().first().copied() else {
                            return;
                        };
                        let height = clamp_log_details_top_height(u32::from(height) as u16);
                        workbench.update(cx, |wb, _| {
                            wb.git_log.details_top_height = height;
                        });
                    })
                    .child(
                        gpui_kit::base::resizable_panel()
                            .size(px(top_height as f32))
                            .size_range(
                                px(LOG_DETAILS_TOP_HEIGHT_MIN as f32)
                                    ..px(LOG_DETAILS_TOP_HEIGHT_MAX as f32),
                            )
                            .fixed()
                            .flex_none()
                            .child(top_pane),
                    )
                    .child(gpui_kit::base::resizable_panel().child(bottom_pane)),
            )
            .into_any_element()
    }

    fn render_git_toolbar(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .w(px(32.))
            .flex_none()
            .py_1()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(
                git_small_icon_button("git-refresh", IconName::RefreshCw, false, theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.request_git_status(true, cx);
                        cx.notify();
                    }),
                ),
            )
            .child(git_disabled_small_icon(
                IconName::GitCommitHorizontal,
                theme,
            ))
            .child(git_disabled_small_icon(IconName::Undo2, theme))
            .child(git_disabled_small_icon(IconName::Archive, theme))
            .child(git_disabled_small_icon(IconName::Eye, theme))
            .child(git_disabled_small_icon(IconName::Layers, theme))
            .child(
                git_small_icon_button("git-expand-all", IconName::ChevronsUpDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.expand_all_git_groups(cx))),
            )
            .child(
                git_small_icon_button("git-collapse-all", IconName::ChevronsDownUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.collapse_all_git_groups(cx))),
            )
            .child(
                git_small_icon_button(
                    "git-toggle-diff-preview",
                    IconName::PanelRight,
                    self.git_panel.show_diff_preview,
                    theme,
                )
                .on_click(cx.listener(|this, _, _, cx| this.toggle_git_diff_preview(cx))),
            )
            .into_any_element()
    }

    fn render_git_changes(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let list = match &self.git_panel.status {
            GitStatusView::Idle | GitStatusView::Loading => {
                git_panel_message("正在读取 Git 改动…", theme.muted)
            }
            GitStatusView::NotRepository => git_panel_message("此项目不是 Git 仓库", theme.muted),
            GitStatusView::Stale => {
                git_panel_message("仓库状态已变化，快照已过期，正在重新读取…", theme.muted)
            }
            GitStatusView::Error(error) => {
                git_panel_message(format!("读取 Git 改动失败：{error}"), theme.error)
            }
            GitStatusView::Ready(snapshot) if snapshot.entries.is_empty() => {
                git_panel_message("没有本地改动", theme.muted)
            }
            GitStatusView::Ready(snapshot) => {
                let mut rows = Vec::new();
                for group in git_group_order() {
                    let group_entries = snapshot
                        .entries
                        .iter()
                        .enumerate()
                        .filter(|(_, entry)| entry.group == group)
                        .collect::<Vec<_>>();
                    if group_entries.is_empty() {
                        continue;
                    }
                    let collapsed = self.git_panel.collapsed_groups[git_group_index(group)];
                    rows.push(
                        div()
                            .id(format!("git-group-{}", git_group_index(group)))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_1()
                            .h(px(26.))
                            .px_2()
                            .rounded_sm()
                            .cursor_pointer()
                            .hover(move |row| row.bg(rgb(theme.hover)))
                            .text_size(px(12.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .w(px(14.))
                                    .text_color(rgb(theme.muted))
                                    .child(
                                        Icon::new(if collapsed {
                                            IconName::ChevronRight
                                        } else {
                                            IconName::ChevronDown
                                        })
                                        .xsmall(),
                                    ),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(rgb(theme.text))
                                    .child(git_group_label(group)),
                            )
                            .child(
                                div()
                                    .ml_1()
                                    .text_size(px(11.5))
                                    .text_color(rgb(theme.muted))
                                    .child(format!("{} 项", group_entries.len())),
                            )
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_git_group(group, cx);
                            }))
                            .into_any_element(),
                    );
                    if collapsed {
                        continue;
                    }
                    for (index, entry) in group_entries {
                        let selection = git_selection_for(entry);
                        let selected = self.git_panel.selected.as_ref() == Some(&selection);
                        let name_color = git_entry_text_color(entry, theme);
                        let (name, location) = git_entry_display(entry);
                        let rename_from = entry.orig_path.as_deref().map(git_relative_label);
                        let submodule = entry.is_submodule;
                        let icon_kind = classify_file_icon(
                            &entry.path,
                            if submodule {
                                NodeKind::Directory
                            } else {
                                NodeKind::File
                            },
                        );
                        let row = div()
                            .id(format!("git-change-{index}"))
                            .flex()
                            .flex_none()
                            .items_center()
                            .gap_2()
                            .h(px(24.))
                            .pl(px(22.))
                            .pr_2()
                            .rounded_sm()
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .cursor_pointer()
                            .when(selected, |row| row.bg(rgb(theme.selected)))
                            .hover(move |row| row.bg(rgb(theme.hover)))
                            .child(file_icon_badge(icon_kind, false, theme))
                            .child(
                                div()
                                    .flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .max_w(px(190.))
                                            .min_w(px(0.))
                                            .flex_none()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .text_ellipsis()
                                            .text_size(px(12.5))
                                            .text_color(rgb(name_color))
                                            .child(name),
                                    )
                                    .when(!location.is_empty(), |inner| {
                                        inner.child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .overflow_hidden()
                                                .whitespace_nowrap()
                                                .text_ellipsis()
                                                .text_size(px(11.))
                                                .text_color(rgb(theme.muted))
                                                .child(location),
                                        )
                                    }),
                            )
                            .when_some(rename_from, |row, original| {
                                row.child(
                                    div()
                                        .max_w(px(80.))
                                        .min_w(px(0.))
                                        .overflow_hidden()
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .text_size(px(11.))
                                        .text_color(rgb(theme.muted))
                                        .child(format!("← {original}")),
                                )
                            })
                            .when(submodule, |row| {
                                row.child(
                                    div()
                                        .flex_none()
                                        .text_size(px(10.5))
                                        .text_color(rgb(theme.muted))
                                        .child("子模块"),
                                )
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.select_git_selection(selection.clone(), cx);
                            }));
                        rows.push(row.into_any_element());
                    }
                }
                div()
                    .id("git-changes-scroll")
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.))
                    .py_1()
                    .overflow_scroll()
                    .children(rows)
                    .into_any_element()
            }
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(theme.background))
            .border_r_1()
            .border_color(rgb(theme.border))
            .child(list)
            .into_any_element()
    }

    fn render_git_diff(&self, theme: WorkbenchTheme, cx: &mut Context<Self>) -> AnyElement {
        let selection = self.git_panel.selected.clone();
        let diff_mode = self.git_panel.diff_mode;
        let active_diff_index = self.git_panel.active_diff_index;
        let diff_count = match &self.git_panel.diff {
            GitDiffView::Ready(diff) => match &diff.result {
                x_idea_git::Diff::Text { hunks, .. } => count_diff_changes(hunks),
                _ => 0,
            },
            _ => 0,
        };
        let can_step = diff_count > 1;
        let diff_counter = match &self.git_panel.diff {
            GitDiffView::Ready(diff) if matches!(diff.result, x_idea_git::Diff::Text { .. }) => {
                if diff_count == 0 {
                    Some("无差异".to_owned())
                } else if diff_count == 1 {
                    Some("1 处差异".to_owned())
                } else {
                    Some(format!(
                        "{}/{} 处差异",
                        active_diff_index.min(diff_count - 1) + 1,
                        diff_count
                    ))
                }
            }
            _ => None,
        };

        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(30.))
            .flex_none()
            .px_2()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(if can_step {
                git_small_icon_button("git-diff-prev", IconName::ArrowUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.step_git_diff(-1, cx)))
                    .into_any_element()
            } else {
                git_disabled_small_icon(IconName::ArrowUp, theme).into_any_element()
            })
            .child(if can_step {
                git_small_icon_button("git-diff-next", IconName::ArrowDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| this.step_git_diff(1, cx)))
                    .into_any_element()
            } else {
                git_disabled_small_icon(IconName::ArrowDown, theme).into_any_element()
            })
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(
                div()
                    .id("git-diff-mode-toggle")
                    .flex()
                    .items_center()
                    .gap_1()
                    .h(px(22.))
                    .px_2()
                    .rounded_sm()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.raised))
                    .text_size(px(11.5))
                    .text_color(rgb(theme.text_dim))
                    .hover(move |btn| btn.bg(rgb(theme.hover)))
                    .cursor_pointer()
                    .child(diff_mode.label())
                    .child(Icon::new(IconName::ChevronDown).xsmall())
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_git_diff_mode(cx))),
            )
            .child(git_diff_disabled_pill("Do not ignore", theme))
            .child(git_diff_disabled_pill("Highlight words", theme))
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(git_disabled_small_icon(IconName::Settings, theme))
            .child(git_disabled_small_icon(IconName::CircleQuestionMark, theme))
            .child(div().flex_1())
            .when_some(diff_counter, |bar, text| {
                bar.child(
                    div()
                        .pr_1()
                        .text_size(px(11.5))
                        .text_color(rgb(theme.muted))
                        .child(text),
                )
            });

        let head = match &self.git_panel.diff {
            GitDiffView::Ready(diff) => Some(&diff.id.head),
            _ => match &self.git_panel.status {
                GitStatusView::Ready(status) => Some(&status.id.head),
                _ => None,
            },
        };
        let revision_header = selection.as_ref().map(|selection| match diff_mode {
            GitDiffMode::SideBySide => {
                let (left_title, right_title) = git_side_by_side_headers(selection, head);
                div()
                    .flex()
                    .items_center()
                    .h(px(26.))
                    .flex_none()
                    .bg(rgb(theme.background))
                    .border_b_1()
                    .border_color(rgb(theme.border))
                    .text_size(px(11.5))
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .gap_1()
                            .px_2()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(rgb(theme.text_dim))
                            .child(
                                div()
                                    .flex_none()
                                    .text_color(rgb(theme.muted))
                                    .child(Icon::new(IconName::Lock).xsmall()),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(left_title),
                            ),
                    )
                    .child(
                        div()
                            .w(px(77.))
                            .h_full()
                            .flex_none()
                            .border_l_1()
                            .border_r_1()
                            .border_color(rgb(theme.border)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_w(px(0.))
                            .items_center()
                            .px_2()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_color(rgb(theme.text_dim))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(right_title),
                            ),
                    )
                    .into_any_element()
            }
            GitDiffMode::Unified => div()
                .flex()
                .items_center()
                .gap_2()
                .h(px(26.))
                .flex_none()
                .px_3()
                .bg(rgb(theme.background))
                .border_b_1()
                .border_color(rgb(theme.border))
                .text_size(px(11.5))
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(rgb(theme.text))
                        .child(git_relative_label(&selection.path)),
                )
                .child(div().text_color(rgb(theme.muted)).child(format!(
                    "{} · {}",
                    git_group_label(selection.group),
                    git_diff_base_label(selection.base)
                )))
                .into_any_element(),
        });

        let content = match &self.git_panel.diff {
            GitDiffView::Empty => git_panel_message("选择左侧改动以查看 Diff", theme.muted),
            GitDiffView::Loading => git_panel_message("正在读取 Diff…", theme.muted),
            GitDiffView::Stale => git_panel_message("快照已过期，正在重新读取 Diff…", theme.muted),
            GitDiffView::Unavailable(reason) => git_panel_message(reason.clone(), theme.muted),
            GitDiffView::Error(error) => {
                git_panel_message(format!("读取 Diff 失败：{error}"), theme.error)
            }
            GitDiffView::Ready(diff) => match &diff.result {
                x_idea_git::Diff::Empty => git_panel_message("无文本差异", theme.muted),
                x_idea_git::Diff::Binary => {
                    git_panel_message("二进制文件，无法以文本显示", theme.muted)
                }
                x_idea_git::Diff::Submodule => {
                    git_panel_message("子模块变更，当前不支持文本 Diff", theme.muted)
                }
                x_idea_git::Diff::Unavailable { reason } => {
                    git_panel_message(reason.clone(), theme.muted)
                }
                x_idea_git::Diff::Text { hunks, truncated } => match diff_mode {
                    GitDiffMode::SideBySide => render_git_side_by_side_diff(
                        "git-diff-side-by-side-scroll",
                        hunks,
                        *truncated,
                        active_diff_index,
                        theme,
                    ),
                    GitDiffMode::Unified => render_git_text_diff(
                        "git-diff-scroll",
                        hunks,
                        *truncated,
                        active_diff_index,
                        theme,
                    ),
                },
            },
        };
        div()
            .flex()
            .flex_col()
            .size_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .bg(rgb(theme.editor))
            .child(toolbar)
            .when_some(revision_header, |pane, header| pane.child(header))
            .child(content)
            .into_any_element()
    }

    fn render_status_bar(&self) -> impl IntoElement {
        let theme = self.theme();
        let preview_status = match &self.preview {
            PreviewView::Empty => String::new(),
            PreviewView::Loading => "正在读取 · 只读".to_owned(),
            PreviewView::Text { details, .. } => format!("只读 · {details}"),
            PreviewView::Unavailable { details, .. } => format!("只读 · 不可预览 · {details}"),
            PreviewView::Error { .. } => "只读 · 读取失败".to_owned(),
            PreviewView::Deleted => "只读 · 文件已删除".to_owned(),
        };
        let active_file = self.tabs.active_path();
        let primary_status = active_file
            .and_then(|path| {
                self.project
                    .as_ref()
                    .map(|project| file_breadcrumb(&project.root, path))
            })
            .unwrap_or_else(|| self.status.clone());
        let status_notice = active_file.and_then(|_| {
            (self.status.contains("失败")
                || self.status.contains("警告")
                || self.status.contains("无法"))
            .then(|| self.status.clone())
        });
        div()
            .flex()
            .items_center()
            .gap_3()
            .h(px(26.))
            .px_3()
            .bg(rgb(theme.background))
            .border_t_1()
            .border_color(rgb(theme.border))
            .text_color(rgb(theme.muted))
            .text_size(px(11.5))
            .child(primary_status)
            .child(div().flex_1())
            .when_some(status_notice, |bar, notice| {
                let color = if notice.contains("失败") || notice.contains("无法") {
                    theme.error
                } else {
                    theme.warning
                };
                bar.child(
                    div()
                        .max_w(px(420.))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_color(rgb(color))
                        .child(notice),
                )
            })
            .child(div().w(px(52.)).child(""))
            .child(div().w(px(1.)).h(px(12.)).bg(rgb(theme.border_strong)))
            .child(preview_status)
            .child(div().w(px(52.)).child(""))
    }
    fn render_welcome_loading_overlay(
        &self,
        opening: &WelcomeOpening,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        const TRACK_WIDTH: f32 = 320.;
        const BAR_WIDTH: f32 = 116.;

        let theme = self.theme();
        let dark = self.theme_kind == ThemeKind::Dark;
        let initials = welcome_initials(&opening.name);
        let tile = recent_tile_color(&opening.name);
        let track_bg = if dark { 0x3d4047 } else { 0xe6e9f0 };

        div()
            .id("welcome-loading-overlay")
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(black().opacity(if dark { 0.50 } else { 0.32 }))
            .occlude()
            .child(
                div()
                    .w(px(360.))
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap_4()
                    .rounded_lg()
                    .border_1()
                    .border_color(rgb(theme.border_strong))
                    .bg(rgb(theme.background))
                    .shadow_lg()
                    .text_color(rgb(theme.text))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .w(px(34.))
                                    .h(px(34.))
                                    .flex_none()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(rgb(tile))
                                    .text_color(rgb(0xffffff))
                                    .text_size(px(12.))
                                    .font_weight(FontWeight::BOLD)
                                    .child(initials),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap(px(2.))
                                    .child(
                                        div()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(format!("正在打开项目 {}", opening.name)),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(11.))
                                            .text_color(rgb(theme.muted))
                                            .truncate()
                                            .child(opening.path.clone()),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .relative()
                            .w(px(TRACK_WIDTH))
                            .h(px(5.))
                            .rounded(px(2.5))
                            .overflow_hidden()
                            .bg(rgb(track_bg))
                            .child(
                                div()
                                    .id("welcome-opening-progress")
                                    .absolute()
                                    .top_0()
                                    .h_full()
                                    .w(px(BAR_WIDTH))
                                    .rounded(px(2.5))
                                    .bg(rgb(theme.accent))
                                    .with_animation(
                                        "welcome-opening-progress-anim",
                                        Animation::new(Duration::from_millis(1200))
                                            .repeat()
                                            .with_easing(ease_in_out),
                                        |bar, delta| {
                                            let travel = TRACK_WIDTH + BAR_WIDTH;
                                            let offset = -BAR_WIDTH + travel * delta;
                                            bar.left(px(offset))
                                        },
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .min_w(px(0.))
                                    .child(Spinner::new().xsmall().color(rgb(theme.accent).into()))
                                    .child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(rgb(theme.muted))
                                            .truncate()
                                            .child("正在读取项目结构与 Git 状态…"),
                                    ),
                            )
                            .child(
                                action_button("welcome-opening-cancel", "取消", theme).on_click(
                                    cx.listener(|this, _, _, cx| this.cancel_welcome_open(cx)),
                                ),
                            ),
                    ),
            )
            .into_any_element()
    }

    fn render_welcome_error_toast(&self, message: &str, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        div()
            .absolute()
            .bottom(px(16.))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .px_6()
            .child(
                div()
                    .id("welcome-error-toast")
                    .max_w(px(560.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(rgb(theme.error))
                    .bg(rgb(theme.background))
                    .shadow_md()
                    .text_color(rgb(theme.error))
                    .child(Icon::new(IconName::TriangleAlert).small())
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .text_size(px(11.5))
                            .child(message.to_owned()),
                    )
                    .child(
                        div()
                            .id("welcome-error-dismiss")
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(20.))
                            .h(px(20.))
                            .rounded_sm()
                            .cursor_pointer()
                            .text_color(rgb(theme.muted))
                            .hover(move |btn| btn.bg(rgb(theme.hover)))
                            .child(Icon::new(IconName::X).xsmall())
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.welcome_error = None;
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

impl Render for Workbench {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode == WorkbenchMode::Welcome {
            return div()
                .relative()
                .flex()
                .flex_col()
                .size_full()
                .on_key_down(cx.listener(|this, event, _, cx| this.handle_key_down(event, cx)))
                .child(self.render_welcome(cx))
                .when_some(self.welcome_error.as_deref(), |root, error| {
                    root.child(self.render_welcome_error_toast(error, cx))
                })
                .when_some(self.welcome_opening.as_ref(), |root, opening| {
                    root.child(self.render_welcome_loading_overlay(opening, cx))
                })
                .when(self.settings_open, |root| {
                    root.child(self.render_settings(window, cx))
                })
                .into_any_element();
        }
        self.render_workbench(window, cx)
    }
}

/// A command issued from the native menu bar.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum MenuCommand {
    OpenProject,
    CloseProject,
    OpenSettings,
    ToggleFullscreen,
    Minimize,
    Hide,
    Quit,
}

/// Top-level entries of the in-window menu bar (Windows only), mirroring the macOS menu.
#[cfg(target_os = "windows")]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum MainMenu {
    File,
    Edit,
    View,
    Navigate,
    Code,
    Run,
    Tools,
    Git,
    Window,
    Help,
}

#[cfg(target_os = "windows")]
impl MainMenu {
    const ALL: [Self; 10] = [
        Self::File,
        Self::Edit,
        Self::View,
        Self::Navigate,
        Self::Code,
        Self::Run,
        Self::Tools,
        Self::Git,
        Self::Window,
        Self::Help,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::File => "文件",
            Self::Edit => "编辑",
            Self::View => "视图",
            Self::Navigate => "导航",
            Self::Code => "代码",
            Self::Run => "运行",
            Self::Tools => "工具",
            Self::Git => "Git",
            Self::Window => "窗口",
            Self::Help => "帮助",
        }
    }

    const fn index(self) -> usize {
        match self {
            Self::File => 0,
            Self::Edit => 1,
            Self::View => 2,
            Self::Navigate => 3,
            Self::Code => 4,
            Self::Run => 5,
            Self::Tools => 6,
            Self::Git => 7,
            Self::Window => 8,
            Self::Help => 9,
        }
    }
}

/// Width of one menu-bar entry and the gap between entries; the dropdown aligns under these.
#[cfg(target_os = "windows")]
const MENU_ITEM_W: f32 = 52.0;
#[cfg(target_os = "windows")]
const MENU_ITEM_GAP: f32 = 4.0;
/// Left padding of the header row (`.px_1()` = 4 px).
#[cfg(target_os = "windows")]
const MENU_BAR_LEFT: f32 = 4.0;

impl Workbench {
    /// Runs a native menu command. Menu actions are delivered while the active window is already
    /// borrowed, so anything that needs the window is deferred to the end of the effect flush.
    pub(crate) fn dispatch_menu(cx: &mut App, command: MenuCommand) {
        match command {
            MenuCommand::Quit => {
                cx.quit();
                return;
            }
            MenuCommand::Hide => {
                cx.hide();
                return;
            }
            _ => {}
        }
        cx.defer(move |cx| Self::run_menu_command(cx, command));
    }

    fn run_menu_command(cx: &mut App, command: MenuCommand) {
        let Some(handle) = cx.active_window() else {
            return;
        };
        let workbench = handle
            .update(cx, |any_view, _, cx| {
                let view = match any_view.downcast::<gpui_kit::base::Root>() {
                    Ok(root) => root.read(cx).view().clone(),
                    Err(any_view) => any_view,
                };
                view.downcast::<Workbench>().ok()
            })
            .ok()
            .flatten();
        let Some(workbench) = workbench else {
            return;
        };
        let _ = handle.update(cx, |_, window, cx| match command {
            MenuCommand::OpenProject => {
                workbench.update(cx, |workbench, cx| workbench.open_project(cx));
            }
            MenuCommand::CloseProject => {
                workbench.update(cx, |workbench, cx| workbench.close_project(window, cx));
            }
            MenuCommand::OpenSettings => {
                workbench.update(cx, |workbench, cx| workbench.open_settings(cx));
            }
            MenuCommand::ToggleFullscreen => window.toggle_fullscreen(),
            MenuCommand::Minimize => window.minimize_window(),
            MenuCommand::Hide | MenuCommand::Quit => {}
        });
    }

    fn render_titlebar_drag_region(&self, id: &'static str, cx: &mut Context<Self>) -> AnyElement {
        #[cfg(target_os = "windows")]
        {
            let _ = (id, cx);
            div()
                .flex_1()
                .h_full()
                .window_control_area(WindowControlArea::Drag)
                .into_any_element()
        }
        #[cfg(target_os = "macos")]
        {
            div()
                .id(id)
                .flex_1()
                .h_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, _| {
                        this.titlebar_dragging = event.click_count == 1;
                    }),
                )
                .on_mouse_down_out(cx.listener(|this, _, _, _| {
                    this.titlebar_dragging = false;
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _, _, _| {
                        this.titlebar_dragging = false;
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                    if event.pressed_button != Some(MouseButton::Left) {
                        this.titlebar_dragging = false;
                        return;
                    }
                    if this.titlebar_dragging {
                        this.titlebar_dragging = false;
                        cx.stop_active_drag(window);
                        window.start_window_move();
                    }
                }))
                .on_click(|event, window, _| {
                    if event.click_count() == 2 {
                        window.titlebar_double_click();
                    }
                })
                .into_any_element()
        }
        #[cfg(not(any(target_os = "windows", target_os = "macos")))]
        {
            let _ = cx;
            div()
                .id(id)
                .flex_1()
                .h_full()
                .on_click(|event, window, _| {
                    if event.click_count() == 2 {
                        window.zoom_window();
                    }
                })
                .into_any_element()
        }
    }

    fn render_workbench(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let theme = self.theme();
        let project_width = clamp_project_width(self.settings.ui.project_width);
        let bottom_height = clamp_bottom_height(self.settings.ui.bottom_height);
        let project_visible = self.project_visible;
        let bottom_visible = self.bottom_tool.is_some();
        let bottom_maximized =
            bottom_visible && self.workspace_zoom == WorkspaceZoom::BottomMaximized;
        let workbench = cx.entity();
        let center_content: AnyElement = if bottom_maximized {
            self.render_bottom_content(cx)
        } else {
            let horizontal = gpui_kit::base::h_resizable("workbench-horizontal")
                .on_resize({
                    let workbench = workbench.clone();
                    move |state, _, cx| {
                        if !project_visible {
                            return;
                        }
                        let Some(width) = state.read(cx).sizes().first().copied() else {
                            return;
                        };
                        let width = clamp_project_width(u32::from(width) as u16);
                        workbench.update(cx, |workbench, cx| {
                            if workbench.project_visible
                                && workbench.settings.ui.project_width != width
                            {
                                workbench.settings.ui.project_width = width;
                                workbench.persist_sizes(cx);
                            }
                        });
                    }
                })
                .child(
                    gpui_kit::base::resizable_panel()
                        .visible(project_visible)
                        .size(px(project_width as f32))
                        .size_range(px(PROJECT_WIDTH_MIN as f32)..px(PROJECT_WIDTH_MAX as f32))
                        .fixed()
                        .flex_none()
                        .child(self.render_project_panel(cx)),
                )
                .child(gpui_kit::base::resizable_panel().child(self.render_editor(cx)));
            gpui_kit::base::v_resizable("workbench-vertical")
                .on_resize({
                    let workbench = workbench.clone();
                    move |state, _, cx| {
                        if !bottom_visible {
                            return;
                        }
                        let Some(height) = state.read(cx).sizes().get(1).copied() else {
                            return;
                        };
                        let height = clamp_bottom_height(u32::from(height) as u16);
                        workbench.update(cx, |workbench, cx| {
                            if workbench.bottom_tool.is_some()
                                && workbench.workspace_zoom != WorkspaceZoom::BottomMaximized
                                && workbench.settings.ui.bottom_height != height
                            {
                                workbench.settings.ui.bottom_height = height;
                                workbench.persist_sizes(cx);
                            }
                        });
                    }
                })
                .child(gpui_kit::base::resizable_panel().child(horizontal))
                .child(
                    gpui_kit::base::resizable_panel()
                        .visible(bottom_visible)
                        .size(px(bottom_height as f32))
                        .size_range(px(BOTTOM_HEIGHT_MIN as f32)..px(BOTTOM_HEIGHT_MAX as f32))
                        .fixed()
                        .flex_none()
                        .child(self.render_bottom_content(cx)),
                )
                .into_any_element()
        };
        let workbench_body = div()
            .flex()
            .flex_1()
            .min_h(px(0.))
            .overflow_hidden()
            .child(left_tool_stripe(
                theme,
                project_visible && !bottom_maximized,
                self.bottom_tool,
                cx,
            ))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .h_full()
                    .overflow_hidden()
                    .child(center_content),
            )
            .child(right_tool_stripe(theme));

        let root = div()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.editor))
            .text_color(rgb(theme.text))
            .on_modifiers_changed(
                cx.listener(|this, event, _, cx| this.handle_modifiers(event, cx)),
            )
            .on_key_down(cx.listener(|this, event, _, cx| this.handle_key_down(event, cx)))
            .child(self.render_header(cx));

        #[cfg(not(target_os = "windows"))]
        let root = root.child(self.render_classic_menu(cx));

        let root = root
            .child(workbench_body)
            .child(self.render_status_bar())
            .when(self.gear_menu_open, |root| {
                root.child(self.render_gear_menu(cx))
            })
            .when(self.settings_open, |root| {
                root.child(self.render_settings(window, cx))
            });

        #[cfg(target_os = "windows")]
        let root = root
            .when(self.menu_open, |root| {
                root.child(
                    div()
                        .id("menu-backdrop")
                        .absolute()
                        .top(px(40.))
                        .right_0()
                        .bottom_0()
                        .left(px(0.))
                        .occlude()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.menu_open = false;
                            this.open_menu = None;
                            cx.notify();
                        })),
                )
            })
            .when_some(self.open_menu, |root, menu| {
                root.child(self.render_menu_dropdown(menu, cx))
            });

        root.into_any_element()
    }
}

#[cfg(target_os = "windows")]
fn window_buttons(theme: WorkbenchTheme) -> AnyElement {
    div()
        .flex()
        .h_full()
        .child(
            window_button("window-minimize", IconName::Minus, theme, false)
                .window_control_area(WindowControlArea::Min)
                .on_click(|_, window, _| window.minimize_window()),
        )
        .child(
            window_button("window-maximize", IconName::Square, theme, false)
                .window_control_area(WindowControlArea::Max)
                .on_click(|_, window, _| window.zoom_window()),
        )
        .child(
            window_button("window-close", IconName::X, theme, true)
                .window_control_area(WindowControlArea::Close)
                .on_click(|_, window, _| window.remove_window()),
        )
        .into_any_element()
}

#[cfg(not(target_os = "windows"))]
fn window_buttons(_: WorkbenchTheme) -> AnyElement {
    div().into_any_element()
}

#[cfg(target_os = "windows")]
fn window_button(
    id: &'static str,
    icon: IconName,
    theme: WorkbenchTheme,
    close: bool,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(46.))
        .h(px(40.))
        .text_color(rgb(theme.text_dim))
        .hover(move |button| {
            button
                .bg(rgb(if close { 0xe81123 } else { theme.hover }))
                .text_color(rgb(if close { 0xffffff } else { theme.text_dim }))
        })
        .child(icon)
}

fn icon_button(id: impl Into<ElementId>, icon: IconName, theme: WorkbenchTheme) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.))
        .h(px(28.))
        .rounded_sm()
        .text_color(rgb(theme.muted))
        .hover(move |button| button.bg(rgb(theme.hover)).text_color(rgb(theme.text)))
        .cursor_pointer()
        .child(icon)
}

fn disabled_icon_button(icon: IconName, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(30.))
        .h(px(28.))
        .text_color(rgb(theme.disabled))
        .child(icon)
}

fn stripe_icon(icon: IconName, active: bool, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(32.))
        .h(px(32.))
        .rounded(px(6.))
        .text_color(rgb(if active { theme.text } else { theme.disabled }))
        .when(active, |button| {
            button
                .bg(rgb(theme.hover))
                .border_l_2()
                .border_color(rgb(theme.accent))
        })
        .child(icon)
}

fn git_small_icon_button(
    id: impl Into<ElementId>,
    icon: IconName,
    active: bool,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.))
        .h(px(24.))
        .rounded(px(4.))
        .cursor_pointer()
        .text_color(rgb(if active { theme.accent } else { theme.text_dim }))
        .when(active, |button| {
            button
                .bg(rgb(theme.accent_soft))
                .border_1()
                .border_color(rgb(theme.selected_border))
        })
        .hover(move |button| button.bg(rgb(theme.hover)))
        .child(Icon::new(icon).small())
}

fn git_disabled_small_icon(icon: IconName, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(24.))
        .h(px(24.))
        .rounded(px(4.))
        .text_color(rgb(theme.disabled))
        .child(Icon::new(icon).small())
}

fn git_diff_disabled_pill(label: &'static str, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .gap_1()
        .h(px(22.))
        .px_2()
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.border))
        .text_size(px(11.5))
        .text_color(rgb(theme.disabled))
        .child(label)
        .child(Icon::new(IconName::ChevronDown).xsmall())
}

fn left_bottom_tool_button(
    id: &'static str,
    tool: BottomTool,
    icon: IconName,
    active: bool,
    theme: WorkbenchTheme,
    cx: &mut Context<Workbench>,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .w(px(32.))
        .h(px(32.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_color(rgb(if active { theme.text } else { theme.muted }))
        .hover(move |button| button.bg(rgb(theme.hover)))
        .when(active, |button| {
            button
                .bg(rgb(theme.hover))
                .border_l_2()
                .border_color(rgb(theme.accent))
        })
        .child(icon)
        .on_click(cx.listener(move |this, _, _, cx| this.toggle_bottom_tool(tool, cx)))
}

fn left_tool_stripe(
    theme: WorkbenchTheme,
    project_active: bool,
    active_bottom: Option<BottomTool>,
    cx: &mut Context<Workbench>,
) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .w(px(44.))
        .h_full()
        .flex_none()
        .pt_1()
        .pb_2()
        .bg(rgb(theme.background))
        .border_r_1()
        .border_color(rgb(theme.border))
        .child(
            div()
                .id("left-tool-project")
                .flex()
                .items_center()
                .justify_center()
                .w(px(32.))
                .h(px(32.))
                .rounded(px(6.))
                .cursor_pointer()
                .text_color(rgb(if project_active {
                    theme.text
                } else {
                    theme.muted
                }))
                .hover(move |button| button.bg(rgb(theme.hover)))
                .when(project_active, |button| {
                    button
                        .bg(rgb(theme.hover))
                        .border_l_2()
                        .border_color(rgb(theme.accent))
                })
                .child(IconName::Folder)
                .on_click(cx.listener(|this, _, _, cx| this.toggle_project_panel(cx))),
        )
        .child(stripe_icon(IconName::ListTree, false, theme))
        .child(stripe_icon(IconName::Ellipsis, false, theme))
        .child(div().flex_1())
        .child(left_bottom_tool_button(
            "left-tool-build",
            BottomTool::Build,
            IconName::Hammer,
            active_bottom == Some(BottomTool::Build),
            theme,
            cx,
        ))
        .child(left_bottom_tool_button(
            "left-tool-terminal",
            BottomTool::Terminal,
            IconName::Terminal,
            active_bottom == Some(BottomTool::Terminal),
            theme,
            cx,
        ))
        .child(left_bottom_tool_button(
            "left-tool-problems",
            BottomTool::Problems,
            IconName::TriangleAlert,
            active_bottom == Some(BottomTool::Problems),
            theme,
            cx,
        ))
        .child(left_bottom_tool_button(
            "left-tool-git",
            BottomTool::Git,
            IconName::GitBranch,
            active_bottom == Some(BottomTool::Git),
            theme,
            cx,
        ))
}

fn right_tool_stripe(theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap_1()
        .w(px(44.))
        .h_full()
        .flex_none()
        .pt_1()
        .bg(rgb(theme.background))
        .border_l_1()
        .border_color(rgb(theme.border))
        .child(stripe_icon(IconName::Bell, false, theme))
        .child(stripe_icon(IconName::Database, false, theme))
        .child(stripe_icon(IconName::Package, false, theme))
}

fn preview_message(message: impl Into<SharedString>, color: u32) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .text_color(rgb(color))
        .child(message.into())
        .into_any_element()
}

/// Keeps the shared scrollbar theme aligned with the workbench palette, and keeps the bars
/// visible whenever a panel's content overflows instead of fading them out after a scroll.
fn sync_scrollbar_theme(cx: &mut Context<Workbench>, kind: ThemeKind) {
    let palette = WorkbenchTheme::for_kind(kind);
    cx.update_default_global::<ScrollbarTheme, _>(|theme, _| {
        theme.scrollbar = theme
            .scrollbar
            .clone()
            .with_mode(ScrollbarMode::Always)
            .with_styles(
                ScrollbarStyles::default()
                    .thumb(|thumb| thumb.bg(rgb(palette.muted_2)))
                    .thumb_hover(|thumb| thumb.bg(rgb(palette.muted)))
                    .thumb_active(|thumb| thumb.bg(rgb(palette.accent))),
            );
    });
}

fn settings_resize_handle(
    edge: SettingsResizeEdge,
    width: f32,
    height: f32,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    let start = Rc::new(Cell::new(None));
    let drag = SettingsResizeDrag {
        edge,
        start: start.clone(),
        width,
        height,
    };
    div()
        .id(format!("settings-resize-{edge:?}"))
        .absolute()
        .occlude()
        .when(edge == SettingsResizeEdge::Right, |handle| {
            handle
                .top(px(8.))
                .right_0()
                .bottom(px(20.))
                .w(px(7.))
                .cursor_ew_resize()
        })
        .when(edge == SettingsResizeEdge::Bottom, |handle| {
            handle
                .left(px(8.))
                .right(px(20.))
                .bottom_0()
                .h(px(7.))
                .cursor_ns_resize()
        })
        .when(edge == SettingsResizeEdge::BottomRight, |handle| {
            handle
                .right_0()
                .bottom_0()
                .w(px(20.))
                .h(px(20.))
                .flex()
                .items_end()
                .justify_end()
                .pr(px(3.))
                .pb(px(2.))
                .text_size(px(12.))
                .text_color(rgb(theme.muted))
                .cursor_nwse_resize()
                .child("⌟")
        })
        .on_drag(drag, move |drag, _, window, cx| {
            drag.start.set(Some(window.mouse_position()));
            cx.new(|_| SettingsResizePreview)
        })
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
        .border_1()
        .border_color(rgb(theme.border_strong))
        .bg(rgb(theme.raised))
        .hover(move |button| button.bg(rgb(theme.hover)))
        .active(|button| button.opacity(0.8))
        .cursor_pointer()
        .child(label.into())
}

fn welcome_primary_action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(10.))
        .text_size(px(12.))
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.accent))
        .bg(rgb(theme.accent))
        .text_color(rgb(0xffffff))
        .hover(|button| button.opacity(0.9))
        .active(|button| button.opacity(0.8))
        .cursor_pointer()
        .child(label.into())
}

fn welcome_disabled_action_button(label: impl Into<SharedString>, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(30.))
        .px(px(10.))
        .text_size(px(12.))
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.raised))
        .text_color(rgb(theme.disabled))
        .opacity(0.62)
        .child(label.into())
}

fn primary_action_button(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .px_3()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.accent))
        .bg(rgb(theme.accent))
        .text_color(rgb(0xffffff))
        .hover(|button| button.opacity(0.9))
        .active(|button| button.opacity(0.8))
        .cursor_pointer()
        .child(label.into())
}

fn disabled_action_button(label: impl Into<SharedString>, theme: WorkbenchTheme) -> Div {
    div()
        .px_2()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.raised))
        .text_color(rgb(theme.disabled))
        .opacity(0.62)
        .child(label.into())
}

fn toggle_button(
    id: impl Into<ElementId>,
    label: &'static str,
    selected: bool,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    action_button(id, label, theme).when(selected, |button| {
        button
            .border_color(rgb(theme.accent))
            .bg(rgb(theme.accent_soft))
            .text_color(rgb(theme.accent))
    })
}

fn theme_choice(
    id: impl Into<ElementId>,
    label: &'static str,
    description: &'static str,
    selected: bool,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .flex_1()
        .h(px(82.))
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(rgb(if selected {
            theme.accent
        } else {
            theme.border_strong
        }))
        .bg(rgb(if selected {
            theme.accent_soft
        } else {
            theme.raised
        }))
        .hover(move |choice| choice.bg(rgb(theme.hover)))
        .cursor_pointer()
        .child(
            div()
                .mt(px(1.))
                .w(px(14.))
                .h(px(14.))
                .rounded_full()
                .border_1()
                .border_color(rgb(if selected { theme.accent } else { theme.muted }))
                .flex()
                .items_center()
                .justify_center()
                .when(selected, |radio| {
                    radio.child(
                        div()
                            .w(px(6.))
                            .h(px(6.))
                            .rounded_full()
                            .bg(rgb(theme.accent)),
                    )
                }),
        )
        .child(
            div()
                .ml_2()
                .flex()
                .flex_col()
                .gap_2()
                .child(div().font_weight(FontWeight::MEDIUM).child(label))
                .child(
                    div()
                        .text_size(px(10.5))
                        .text_color(rgb(theme.muted))
                        .child(description),
                ),
        )
}

fn rule_action_tag(action: &'static str, value: RuleAction, theme: WorkbenchTheme) -> Div {
    let (background, color) = match value {
        RuleAction::Show => (theme.accent_soft, theme.accent),
        RuleAction::Hide => (theme.hover, theme.error),
    };
    div()
        .px_2()
        .py(px(2.))
        .rounded_sm()
        .bg(rgb(background))
        .text_size(px(10.5))
        .text_color(rgb(color))
        .child(action)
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

/// Git projects must confirm `.x-idea/` is excluded before the project TOML is written.
fn save_project(
    store: &Option<ProjectSettingsStore>,
    project_root: Option<&Path>,
    settings: &ProjectSettings,
) -> Result<(), String> {
    let Some(store) = store else {
        return Err("当前项目配置位置不可用".to_owned());
    };
    let Some(root) = project_root else {
        return Err("未打开项目".to_owned());
    };
    match x_idea_git::ensure_project_settings_excluded(root) {
        Ok(_) => store.save(settings).map_err(|error| error.to_string()),
        Err(error) => Err(format!("无法确保 .x-idea/ 不被提交：{error}")),
    }
}

fn file_breadcrumb(root: &Path, path: &Path) -> String {
    let root_name = root
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| display_path(root));
    let mut parts = vec![format!("▣ {root_name}")];
    if let Ok(relative) = path.strip_prefix(root) {
        parts.extend(
            relative
                .components()
                .map(|component| component.as_os_str().to_string_lossy().into_owned()),
        );
    } else {
        parts.push(display_path(path));
    }
    parts.join("  ›  ")
}

fn git_panel_message(message: impl Into<SharedString>, color: u32) -> AnyElement {
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p_4()
        .text_size(px(12.))
        .text_color(rgb(color))
        .child(message.into())
        .into_any_element()
}

fn git_group_order() -> [x_idea_git::StatusGroup; 4] {
    [
        x_idea_git::StatusGroup::Worktree,
        x_idea_git::StatusGroup::ExternallyStaged,
        x_idea_git::StatusGroup::Untracked,
        x_idea_git::StatusGroup::Conflict,
    ]
}

fn git_group_index(group: x_idea_git::StatusGroup) -> usize {
    match group {
        x_idea_git::StatusGroup::Worktree => 0,
        x_idea_git::StatusGroup::ExternallyStaged => 1,
        x_idea_git::StatusGroup::Untracked => 2,
        x_idea_git::StatusGroup::Conflict => 3,
    }
}

fn git_group_label(group: x_idea_git::StatusGroup) -> &'static str {
    match group {
        x_idea_git::StatusGroup::Worktree => "工作树改动",
        x_idea_git::StatusGroup::ExternallyStaged => "外部已暂存",
        x_idea_git::StatusGroup::Untracked => "未跟踪",
        x_idea_git::StatusGroup::Conflict => "冲突",
    }
}

fn git_diff_base_label(base: x_idea_git::DiffBase) -> &'static str {
    match base {
        x_idea_git::DiffBase::HeadToIndex => "HEAD ↔ index",
        x_idea_git::DiffBase::IndexToWorktree => "index ↔ 工作树",
        x_idea_git::DiffBase::HeadToWorktree => "HEAD ↔ 工作树",
    }
}

fn git_selection_for(entry: &x_idea_git::StatusEntry) -> GitSelection {
    let base = match entry.group {
        x_idea_git::StatusGroup::Worktree => x_idea_git::DiffBase::IndexToWorktree,
        x_idea_git::StatusGroup::ExternallyStaged => x_idea_git::DiffBase::HeadToIndex,
        x_idea_git::StatusGroup::Untracked | x_idea_git::StatusGroup::Conflict => {
            x_idea_git::DiffBase::HeadToWorktree
        }
    };
    GitSelection {
        path: entry.path.clone(),
        orig_path: entry.orig_path.clone(),
        group: entry.group,
        base,
    }
}

fn is_hidden_system_file(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| x_idea_workspace::DEFAULT_HIDDEN_FILES.contains(&name))
}

fn filter_visible_git_entries(entries: &mut Vec<x_idea_git::StatusEntry>) {
    entries.retain(|entry| !is_hidden_system_file(&entry.path));
}

fn git_relative_label(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

fn git_entry_display(entry: &x_idea_git::StatusEntry) -> (String, String) {
    let full = git_relative_label(&entry.path);
    match full.rsplit_once('/') {
        Some((directory, name)) => (name.to_owned(), directory.to_owned()),
        None => (full, String::new()),
    }
}

fn same_git_metadata(
    left: &x_idea_git::RepositorySnapshotId,
    right: &x_idea_git::RepositorySnapshotId,
) -> bool {
    left.identity == right.identity
        && left.head == right.head
        && left.index_fingerprint == right.index_fingerprint
        && left.refs == right.refs
}

fn git_error_text(error: &x_idea_git::Error) -> String {
    match error {
        x_idea_git::Error::NotRepository => "非 Git 仓库".to_owned(),
        x_idea_git::Error::StaleSnapshot => "仓库状态已变化".to_owned(),
        x_idea_git::Error::Timeout => "Git 命令超时".to_owned(),
        x_idea_git::Error::OutputLimit => "Git 输出超过上限".to_owned(),
        x_idea_git::Error::ContentLimit => "文件过大，无法校验内容版本".to_owned(),
        x_idea_git::Error::Io(error) => format!("文件系统错误：{error}"),
        x_idea_git::Error::Git(message) => format!("Git 命令失败：{message}"),
    }
}

fn git_entry_text_color(entry: &x_idea_git::StatusEntry, theme: WorkbenchTheme) -> u32 {
    if entry.group == x_idea_git::StatusGroup::Untracked {
        return theme.git_untracked;
    }
    if entry.group == x_idea_git::StatusGroup::Conflict {
        return theme.error;
    }
    match &entry.change {
        x_idea_git::ChangeKind::Added => theme.diff_added_text,
        x_idea_git::ChangeKind::Deleted => theme.muted,
        x_idea_git::ChangeKind::Conflict => theme.error,
        _ => theme.accent,
    }
}

fn git_head_revision_label(head: Option<&x_idea_git::Head>) -> String {
    match head {
        Some(x_idea_git::Head::Attached { object, .. })
        | Some(x_idea_git::Head::Detached { object }) => object.clone(),
        Some(x_idea_git::Head::Unborn { .. }) => "HEAD (空仓库)".to_owned(),
        None => "HEAD".to_owned(),
    }
}

fn git_side_by_side_headers(
    selection: &GitSelection,
    head: Option<&x_idea_git::Head>,
) -> (String, String) {
    let current_path = git_relative_label(&selection.path);
    let orig_path = selection
        .orig_path
        .as_deref()
        .map(git_relative_label)
        .unwrap_or_else(|| current_path.clone());
    match selection.base {
        x_idea_git::DiffBase::HeadToIndex => (
            format!("{} · {orig_path}", git_head_revision_label(head)),
            format!("Index (已暂存) · {current_path}"),
        ),
        x_idea_git::DiffBase::IndexToWorktree => (
            format!("Index (暂存区) · {orig_path}"),
            format!("Your version · {current_path}"),
        ),
        x_idea_git::DiffBase::HeadToWorktree => {
            let left = if selection.group == x_idea_git::StatusGroup::Untracked {
                "空基线 (未跟踪)".to_owned()
            } else {
                format!("{} · {orig_path}", git_head_revision_label(head))
            };
            (left, format!("Your version · {current_path}"))
        }
    }
}

fn diff_menu_disabled_row(label: &'static str, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(26.))
        .px_3()
        .text_size(px(12.))
        .text_color(rgb(theme.disabled))
        .child(label)
}

fn log_filter_pill(
    id: &'static str,
    label: String,
    active: bool,
    theme: WorkbenchTheme,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_1()
        .h(px(22.))
        .px_2()
        .rounded_sm()
        .text_size(px(11.5))
        .cursor_pointer()
        .when(active, |pill| {
            pill.bg(rgb(theme.accent_soft))
                .border_1()
                .border_color(rgb(theme.selected_border))
                .text_color(rgb(theme.accent))
        })
        .when(!active, |pill| pill.text_color(rgb(theme.text_dim)))
        .hover(move |pill| pill.bg(rgb(theme.hover)))
        .child(label)
        .child(Icon::new(IconName::ChevronDown).xsmall())
        .on_click(on_click)
}

fn render_log_ref_badge(badge: &DisplayRefBadge, theme: WorkbenchTheme) -> AnyElement {
    let (bg, fg) = if badge.is_head {
        (theme.accent_soft, theme.accent)
    } else if badge.combined_remote {
        (theme.diff_added_bg, theme.diff_added_text)
    } else {
        match badge.kind {
            x_idea_git::LogRefKind::Local => (theme.diff_added_bg, theme.diff_added_text),
            x_idea_git::LogRefKind::Remote => (theme.raised, theme.yaml),
            x_idea_git::LogRefKind::Tag => (theme.raised, theme.warning),
        }
    };
    div()
        .flex()
        .items_center()
        .gap_1()
        .h(px(18.))
        .px(px(6.))
        .rounded(px(4.))
        .bg(rgb(bg))
        .text_size(px(10.5))
        .text_color(rgb(fg))
        .child(badge.label.clone())
        .into_any_element()
}

fn branch_label(result: Result<x_idea_git::Head, x_idea_git::Error>) -> Option<String> {
    match result {
        Ok(head) => match head {
            x_idea_git::Head::Attached { reference, .. }
            | x_idea_git::Head::Unborn { reference } => {
                reference.strip_prefix("refs/heads/").map(str::to_owned)
            }
            x_idea_git::Head::Detached { object } => {
                Some(format!("游离 HEAD · {}", &object[..object.len().min(7)]))
            }
        },
        Err(x_idea_git::Error::NotRepository) => None,
        Err(_) => Some("Git 状态不可用".to_owned()),
    }
}

#[cfg(test)]
mod git_panel_tests {
    use super::{
        GitDiffView, GitPanelState, GitSelection, file_breadcrumb, filter_visible_git_entries,
        git_diff_base_label, git_group_label, git_group_order, git_selection_for,
        git_side_by_side_headers, same_git_metadata,
    };
    use crate::diff_window::{
        GitDiffMode, SideBySideRow, build_side_by_side_rows, count_diff_changes, step_diff_index,
    };
    use std::path::{Path, PathBuf};

    fn entry(
        path: &str,
        group: x_idea_git::StatusGroup,
        change: x_idea_git::ChangeKind,
    ) -> x_idea_git::StatusEntry {
        x_idea_git::StatusEntry {
            path: PathBuf::from(path),
            orig_path: None,
            group,
            change,
            is_submodule: false,
        }
    }

    #[test]
    fn readonly_groups_show_real_git_state_without_fake_changelist() {
        assert_eq!(git_group_label(git_group_order()[0]), "工作树改动");
        assert_eq!(git_group_label(git_group_order()[1]), "外部已暂存");
        assert_eq!(git_group_label(git_group_order()[2]), "未跟踪");
        assert_eq!(git_group_label(git_group_order()[3]), "冲突");
        let staged = entry(
            "pom.xml",
            x_idea_git::StatusGroup::ExternallyStaged,
            x_idea_git::ChangeKind::Modified,
        );
        let unstaged = entry(
            "pom.xml",
            x_idea_git::StatusGroup::Worktree,
            x_idea_git::ChangeKind::Modified,
        );
        assert_eq!(
            git_selection_for(&staged).base,
            x_idea_git::DiffBase::HeadToIndex
        );
        assert_eq!(
            git_selection_for(&unstaged).base,
            x_idea_git::DiffBase::IndexToWorktree
        );
        assert_eq!(
            git_diff_base_label(x_idea_git::DiffBase::HeadToWorktree),
            "HEAD ↔ 工作树"
        );
        let renamed = x_idea_git::StatusEntry {
            path: PathBuf::from("after.txt"),
            orig_path: Some(PathBuf::from("before.txt")),
            group: x_idea_git::StatusGroup::ExternallyStaged,
            change: x_idea_git::ChangeKind::Renamed,
            is_submodule: false,
        };
        let selection = git_selection_for(&renamed);
        assert_eq!(selection.base, x_idea_git::DiffBase::HeadToIndex);
        assert_eq!(selection.orig_path, Some(PathBuf::from("before.txt")));
    }

    #[test]
    fn diff_must_match_status_metadata_but_not_request_epoch() {
        let identity = x_idea_git::RepositoryIdentity {
            common_dir: PathBuf::from("/repo/.git"),
            git_dir: PathBuf::from("/repo/.git"),
            worktree: PathBuf::from("/repo"),
        };
        let make = |epoch, fingerprint| x_idea_git::RepositorySnapshotId {
            identity: identity.clone(),
            head: x_idea_git::Head::Unborn {
                reference: "refs/heads/main".to_owned(),
            },
            index_fingerprint: Some(fingerprint),
            refs: Vec::new(),
            read_epoch: epoch,
        };
        assert!(same_git_metadata(&make(1, [1; 32]), &make(2, [1; 32])));
        assert!(!same_git_metadata(&make(1, [1; 32]), &make(2, [2; 32])));
    }

    #[test]
    fn project_release_invalidates_git_requests_and_clears_selection() {
        let mut panel = GitPanelState {
            selected: Some(GitSelection {
                path: PathBuf::from("file.txt"),
                orig_path: None,
                group: x_idea_git::StatusGroup::Worktree,
                base: x_idea_git::DiffBase::IndexToWorktree,
            }),
            status_in_flight: true,
            diff_in_flight: true,
            diff_request: 3,
            ..GitPanelState::default()
        };
        let previous_epoch = panel.epoch;
        panel.reset();
        assert_ne!(panel.epoch, previous_epoch);
        assert!(!panel.status_in_flight);
        assert!(!panel.diff_in_flight);
        assert!(panel.selected.is_none());
        assert!(matches!(panel.diff, GitDiffView::Empty));
    }

    #[test]
    fn status_bar_breadcrumb_contains_no_branch_or_change_count() {
        let root = Path::new("work").join("project");
        let file = root.join("src").join("main.rs");
        let breadcrumb = file_breadcrumb(&root, &file);
        assert!(breadcrumb.contains("project"));
        assert!(breadcrumb.contains("src"));
        assert!(breadcrumb.contains("main.rs"));
        assert!(!breadcrumb.contains("master"));
        assert!(!breadcrumb.contains("files"));
    }

    #[test]
    fn side_by_side_diff_pairs_removed_and_added_lines_and_counts_blocks() {
        let hunks = vec![x_idea_git::DiffHunk {
            id: "h1".to_owned(),
            old_start: 10,
            new_start: 10,
            old_lines: 3,
            new_lines: 4,
            lines: vec![
                x_idea_git::DiffLine {
                    kind: x_idea_git::DiffLineKind::Context,
                    old_line: Some(10),
                    new_line: Some(10),
                    text: "unchanged".to_owned(),
                },
                x_idea_git::DiffLine {
                    kind: x_idea_git::DiffLineKind::Removed,
                    old_line: Some(11),
                    new_line: None,
                    text: "old".to_owned(),
                },
                x_idea_git::DiffLine {
                    kind: x_idea_git::DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(11),
                    text: "new1".to_owned(),
                },
                x_idea_git::DiffLine {
                    kind: x_idea_git::DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(12),
                    text: "new2".to_owned(),
                },
                x_idea_git::DiffLine {
                    kind: x_idea_git::DiffLineKind::Context,
                    old_line: Some(12),
                    new_line: Some(13),
                    text: "tail".to_owned(),
                },
            ],
        }];
        assert_eq!(count_diff_changes(&hunks), 1);
        let rows = build_side_by_side_rows(&hunks);
        assert_eq!(rows.len(), 5); // header + 1 ctx + 2 paired change rows + 1 ctx
        match &rows[2] {
            SideBySideRow::Line {
                left: Some(left),
                right: Some(right),
                change_block: Some(0),
            } => {
                assert_eq!(left.text, "old");
                assert_eq!(right.text, "new1");
            }
            other => panic!("unexpected paired row: {other:?}"),
        }
        match &rows[3] {
            SideBySideRow::Line {
                left: None,
                right: Some(right),
                change_block: Some(0),
            } => {
                assert_eq!(right.text, "new2");
            }
            other => panic!("unexpected trailing added row: {other:?}"),
        }
        assert_eq!(step_diff_index(0, 3, -1), 2);
        assert_eq!(step_diff_index(2, 3, 1), 0);
        assert_eq!(GitDiffMode::default(), GitDiffMode::SideBySide);
        assert_eq!(GitDiffMode::SideBySide.toggled(), GitDiffMode::Unified);
    }

    #[test]
    fn side_by_side_headers_describe_baseline_and_working_version() {
        let head = x_idea_git::Head::Attached {
            reference: "refs/heads/main".to_owned(),
            object: "6675539f7c75d793b8801de1a730d3822dde6ae9".to_owned(),
        };
        let worktree_selection = GitSelection {
            path: PathBuf::from(".gitignore"),
            orig_path: None,
            group: x_idea_git::StatusGroup::Worktree,
            base: x_idea_git::DiffBase::IndexToWorktree,
        };
        let (left, right) = git_side_by_side_headers(&worktree_selection, Some(&head));
        assert!(left.contains("Index"));
        assert!(right.contains("Your version"));

        let staged_selection = GitSelection {
            path: PathBuf::from("new.rs"),
            orig_path: Some(PathBuf::from("old.rs")),
            group: x_idea_git::StatusGroup::ExternallyStaged,
            base: x_idea_git::DiffBase::HeadToIndex,
        };
        let (left, right) = git_side_by_side_headers(&staged_selection, Some(&head));
        assert!(left.contains("6675539f7c75d793"));
        assert!(left.contains("old.rs"));
        assert!(right.contains("new.rs"));
    }

    #[test]
    fn hidden_system_files_are_excluded_from_local_changes_view() {
        let mut entries = vec![
            entry(
                ".DS_Store",
                x_idea_git::StatusGroup::Untracked,
                x_idea_git::ChangeKind::Added,
            ),
            entry(
                "defaults/.DS_Store",
                x_idea_git::StatusGroup::Untracked,
                x_idea_git::ChangeKind::Added,
            ),
            entry(
                "src/Main.java",
                x_idea_git::StatusGroup::Worktree,
                x_idea_git::ChangeKind::Modified,
            ),
        ];
        filter_visible_git_entries(&mut entries);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].path, PathBuf::from("src/Main.java"));
    }
}

#[cfg(test)]
mod branch_refresh_tests {
    use super::{BranchRefreshState, branch_label};
    use std::process::Command;

    #[test]
    fn existing_project_refresh_stays_active_until_release() {
        let mut refresh = BranchRefreshState::default();
        let active_query = refresh.start().unwrap();
        assert!(refresh.is_current(active_query));
        assert!(refresh.complete(active_query));
        assert!(refresh.start().is_some());
    }

    #[test]
    fn old_project_result_cannot_clear_new_project_in_flight_request() {
        let mut refresh = BranchRefreshState::default();
        let old_query = refresh.start().unwrap();
        refresh.release();
        let new_query = refresh.start().unwrap();
        assert!(!refresh.complete(old_query));
        assert!(refresh.start().is_none());
        assert!(refresh.complete(new_query));
        assert!(refresh.start().is_some());
    }

    #[test]
    fn external_branch_switch_and_detach_change_the_display_value() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path();
        let git = |args: &[&str]| {
            let result = Command::new("git")
                .arg("-C")
                .arg(repo)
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
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
        };
        git(&["init", "-b", "primary"]);
        assert_eq!(
            branch_label(x_idea_git::current_head(repo)),
            Some("primary".into())
        );
        std::fs::write(repo.join("file"), "contents").unwrap();
        git(&["add", "file"]);
        git(&["commit", "-m", "initial"]);
        git(&["switch", "-c", "other"]);
        assert_eq!(
            branch_label(x_idea_git::current_head(repo)),
            Some("other".into())
        );
        git(&["checkout", "--detach"]);
        assert!(
            branch_label(x_idea_git::current_head(repo))
                .unwrap()
                .starts_with("游离 HEAD · ")
        );
        assert_eq!(
            branch_label(x_idea_git::current_head(
                tempfile::tempdir().unwrap().path()
            )),
            None
        );
    }
}

#[cfg(test)]
mod git_settings_save_tests {
    use super::save_project;
    use x_idea_workspace::{ProjectSettings, ProjectSettingsStore};

    #[test]
    fn damaged_repository_does_not_write_project_settings() {
        let temp = tempfile::tempdir().unwrap();
        std::fs::write(temp.path().join(".git"), "gitdir: /does-not-exist\n").unwrap();
        let store = ProjectSettingsStore::for_project(temp.path());
        let error = save_project(
            &Some(store.clone()),
            Some(temp.path()),
            &ProjectSettings::default(),
        )
        .unwrap_err();
        assert!(error.contains("无法确保 .x-idea/ 不被提交"));
        assert!(!store.path().exists());
    }
}

fn welcome_nav_item(
    glyph: SharedString,
    label: &'static str,
    selected: bool,
    enabled: bool,
    theme: WorkbenchTheme,
    tag: Option<&'static str>,
) -> Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .h(px(30.))
        .px_3()
        .rounded_sm()
        .text_size(px(12.5))
        .when(selected, |item| {
            item.bg(rgb(theme.accent_soft))
                .text_color(rgb(theme.accent))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected && enabled, |item| {
            item.text_color(rgb(theme.text_dim))
        })
        .when(!enabled, |item| item.text_color(rgb(theme.disabled)))
        .when(enabled, |item| {
            item.cursor_pointer()
                .hover(move |item| item.bg(rgb(theme.hover)))
        })
        .child(glyph)
        .child(label)
        .when_some(tag, |item, tag| {
            item.child(div().flex_1()).child(
                div()
                    .text_size(px(10.5))
                    .text_color(rgb(theme.disabled))
                    .child(tag),
            )
        })
}

/// Two-character badge for a project tile: initials of separated words, otherwise the first runes.
fn welcome_initials(name: &str) -> String {
    let words = name
        .split(['-', '_', ' ', '.'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>();
    let initials = if words.len() >= 2 {
        words
            .iter()
            .take(2)
            .filter_map(|word| word.chars().next())
            .collect::<String>()
    } else {
        words
            .first()
            .map(|word| word.chars().take(2).collect::<String>())
            .unwrap_or_default()
    };
    if initials.is_empty() {
        return "?".to_owned();
    }
    initials.to_uppercase()
}

/// Deterministic tile colour so a project keeps the same badge across restarts.
fn recent_tile_color(name: &str) -> u32 {
    const PALETTE: [u32; 6] = [0x6a7fd8, 0x3aa76d, 0xc4733a, 0x8a5fc0, 0x3b82c4, 0xb08a1f];
    let hash = name.bytes().fold(0u32, |accumulated, byte| {
        accumulated.wrapping_mul(31).wrapping_add(byte as u32)
    });
    PALETTE[(hash as usize) % PALETTE.len()]
}

fn section_title(label: impl Into<SharedString>, theme: WorkbenchTheme) -> Div {
    div()
        .text_size(px(12.5))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(rgb(theme.text_dim))
        .child(label.into())
}

fn nav_group(label: impl Into<SharedString>, theme: WorkbenchTheme) -> Div {
    div()
        .mt_2()
        .px_2()
        .py_1()
        .text_size(px(11.5))
        .text_color(rgb(theme.muted))
        .child(label.into())
}

fn settings_nav_item(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    enabled: bool,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    let item = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(26.))
        .pl(px(14.))
        .pr_2()
        .rounded_sm()
        .text_size(px(12.))
        .when(selected, |item| {
            item.bg(rgb(theme.accent_soft))
                .text_color(rgb(theme.accent))
                .font_weight(FontWeight::SEMIBOLD)
        })
        .when(!selected && enabled, |item| {
            item.text_color(rgb(theme.text_dim))
        })
        .when(!enabled, |item| item.text_color(rgb(theme.disabled)))
        .when(enabled, |item| {
            item.cursor_pointer()
                .hover(move |item| item.bg(rgb(theme.hover)))
        })
        .child(label.into());
    item
}

fn read_only_row(text: impl Into<SharedString>, theme: WorkbenchTheme) -> Div {
    div()
        .w_full()
        .px_2()
        .py_1()
        .rounded_sm()
        .border_1()
        .border_color(rgb(theme.border))
        .bg(rgb(theme.raised))
        .text_size(px(11.5))
        .text_color(rgb(theme.muted))
        .child(text.into())
}

#[cfg(target_os = "windows")]
fn menu_action(
    id: impl Into<ElementId>,
    label: &'static str,
    shortcut: Option<&'static str>,
    theme: WorkbenchTheme,
) -> Stateful<Div> {
    let item = div()
        .id(id)
        .flex()
        .items_center()
        .h(px(28.))
        .px_2()
        .rounded_sm()
        .text_color(rgb(theme.text_dim))
        .hover(move |item| item.bg(rgb(theme.hover)))
        .cursor_pointer()
        .child(label);
    match shortcut {
        Some(key) => item.child(
            div()
                .flex_1()
                .text_size(px(11.))
                .text_color(rgb(theme.muted))
                .child(key),
        ),
        None => item,
    }
}

#[cfg(target_os = "windows")]
fn menu_disabled(label: &'static str, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(28.))
        .px_2()
        .text_color(rgb(theme.disabled))
        .child(label)
}

#[cfg(target_os = "windows")]
fn menu_separator(theme: WorkbenchTheme) -> Div {
    div()
        .px_2()
        .py_1()
        .child(div().h(px(1.)).bg(rgb(theme.border)))
}

fn menu_placeholder(label: &'static str, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(28.))
        .px_2()
        .text_color(rgb(theme.disabled))
        .child(label)
        .child(div().flex_1().text_size(px(11.)).child("尚未提供"))
}

#[cfg(test)]
mod welcome_tests {
    use super::{BottomTool, WelcomeOpening, WorkspaceZoom, recent_tile_color, welcome_initials};
    use std::path::Path;

    #[test]
    fn project_badges_use_word_initials_or_the_first_two_characters() {
        assert_eq!(welcome_initials("chain-kit"), "CK");
        assert_eq!(welcome_initials("gpui_kit"), "GK");
        assert_eq!(welcome_initials("zed"), "ZE");
        assert_eq!(welcome_initials("x"), "X");
        assert_eq!(welcome_initials(""), "?");
    }

    #[test]
    fn tile_colour_is_stable_per_project_name() {
        assert_eq!(
            recent_tile_color("chain-kit"),
            recent_tile_color("chain-kit")
        );
        assert_ne!(recent_tile_color("chain-kit"), recent_tile_color("zed"));
    }

    #[test]
    fn welcome_opening_extracts_project_name_and_path() {
        let opening = WelcomeOpening::from_path(Path::new("/tmp/simple-tomcat"));
        assert_eq!(opening.name, "simple-tomcat");
        assert!(opening.path.ends_with("simple-tomcat"));
    }

    #[test]
    fn double_click_editor_hides_and_restores_all_tool_windows() {
        let mut project_visible = true;
        let mut bottom_tool = Some(BottomTool::Git);
        let mut zoom = WorkspaceZoom::Normal;

        zoom.toggle_editor_maximize(&mut project_visible, &mut bottom_tool);
        assert!(!project_visible);
        assert_eq!(bottom_tool, None);
        assert!(matches!(zoom, WorkspaceZoom::EditorMaximized { .. }));

        zoom.toggle_editor_maximize(&mut project_visible, &mut bottom_tool);
        assert!(project_visible);
        assert_eq!(bottom_tool, Some(BottomTool::Git));
        assert_eq!(zoom, WorkspaceZoom::Normal);
    }

    #[test]
    fn double_click_bottom_tool_maximizes_and_resets_cleanly() {
        let mut project_visible = true;
        let mut bottom_tool = Some(BottomTool::Git);
        let mut zoom = WorkspaceZoom::Normal;

        zoom.toggle_bottom_maximize(bottom_tool);
        assert_eq!(zoom, WorkspaceZoom::BottomMaximized);

        zoom.toggle_bottom_maximize(bottom_tool);
        assert_eq!(zoom, WorkspaceZoom::Normal);

        zoom.toggle_bottom_maximize(bottom_tool);
        zoom.toggle_project_panel(&mut project_visible);
        assert_eq!(zoom, WorkspaceZoom::Normal);
        assert!(project_visible);

        zoom.toggle_bottom_maximize(bottom_tool);
        zoom.toggle_bottom_tool(&mut bottom_tool, BottomTool::Git);
        assert_eq!(bottom_tool, None);
        assert_eq!(zoom, WorkspaceZoom::Normal);
    }
}
