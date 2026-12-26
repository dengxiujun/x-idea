use crate::theme::{ThemeKind, WorkbenchTheme};
use crate::workbench::Workbench;
use gpui_kit::assets::IconName;
use gpui_kit::component::{Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::path::PathBuf;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum GitDiffMode {
    #[default]
    SideBySide,
    Unified,
}

impl GitDiffMode {
    pub const fn label(self) -> &'static str {
        match self {
            Self::SideBySide => "Side-by-side viewer",
            Self::Unified => "Unified viewer",
        }
    }

    pub const fn toggled(self) -> Self {
        match self {
            Self::SideBySide => Self::Unified,
            Self::Unified => Self::SideBySide,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryDiffKey {
    pub commit_oid: String,
    pub parent_oid: Option<String>,
    pub path: PathBuf,
    pub orig_path: Option<PathBuf>,
}

#[derive(Clone)]
pub enum RepoDiffContent {
    Loading,
    Ready(Box<x_idea_git::DiffSnapshot>),
    Error(String),
}

#[derive(Clone)]
pub struct RepositoryDiffState {
    pub key: RepositoryDiffKey,
    pub title: String,
    pub left_header: String,
    pub right_header: String,
    pub content: RepoDiffContent,
    pub mode: GitDiffMode,
    pub active_diff_index: usize,
    pub gear_menu_open: bool,
}

impl RepositoryDiffState {
    pub fn diff_count(&self) -> usize {
        match &self.content {
            RepoDiffContent::Ready(diff) => match &diff.result {
                x_idea_git::Diff::Text { hunks, .. } => count_diff_changes(hunks),
                _ => 0,
            },
            _ => 0,
        }
    }

    pub fn diff_counter_label(&self) -> Option<String> {
        let count = self.diff_count();
        match &self.content {
            RepoDiffContent::Ready(diff)
                if matches!(diff.result, x_idea_git::Diff::Text { .. }) =>
            {
                if count == 0 {
                    Some("无差异".to_owned())
                } else if count == 1 {
                    Some("1 处差异".to_owned())
                } else {
                    Some(format!(
                        "{}/{} 处差异",
                        self.active_diff_index.min(count - 1) + 1,
                        count
                    ))
                }
            }
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SideBySideCell {
    pub line: Option<u32>,
    pub text: String,
    pub kind: x_idea_git::DiffLineKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SideBySideRow {
    HunkHeader(String),
    Line {
        left: Option<SideBySideCell>,
        right: Option<SideBySideCell>,
        change_block: Option<usize>,
    },
    Meta(String),
}

pub fn count_diff_changes(hunks: &[x_idea_git::DiffHunk]) -> usize {
    let mut blocks = 0usize;
    for hunk in hunks {
        let mut in_change = false;
        for line in &hunk.lines {
            match line.kind {
                x_idea_git::DiffLineKind::Added | x_idea_git::DiffLineKind::Removed => {
                    if !in_change {
                        blocks += 1;
                        in_change = true;
                    }
                }
                x_idea_git::DiffLineKind::Context | x_idea_git::DiffLineKind::Meta => {
                    in_change = false;
                }
            }
        }
    }
    blocks
}

pub fn step_diff_index(current: usize, total: usize, delta: isize) -> usize {
    if total == 0 {
        return 0;
    }
    let current = (current % total) as isize;
    let total_i = total as isize;
    (((current + delta) % total_i) + total_i) as usize % total
}

pub fn build_side_by_side_rows(hunks: &[x_idea_git::DiffHunk]) -> Vec<SideBySideRow> {
    let mut rows = Vec::new();
    let mut change_block_index = 0usize;
    for hunk in hunks {
        rows.push(SideBySideRow::HunkHeader(format!(
            "@@ -{},{} +{},{} @@",
            hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
        )));
        let lines = &hunk.lines;
        let mut i = 0;
        while i < lines.len() {
            match lines[i].kind {
                x_idea_git::DiffLineKind::Context => {
                    let line = &lines[i];
                    rows.push(SideBySideRow::Line {
                        left: Some(SideBySideCell {
                            line: line.old_line,
                            text: line.text.clone(),
                            kind: x_idea_git::DiffLineKind::Context,
                        }),
                        right: Some(SideBySideCell {
                            line: line.new_line,
                            text: line.text.clone(),
                            kind: x_idea_git::DiffLineKind::Context,
                        }),
                        change_block: None,
                    });
                    i += 1;
                }
                x_idea_git::DiffLineKind::Meta => {
                    rows.push(SideBySideRow::Meta(lines[i].text.clone()));
                    i += 1;
                }
                x_idea_git::DiffLineKind::Removed | x_idea_git::DiffLineKind::Added => {
                    let block_id = change_block_index;
                    change_block_index += 1;
                    let mut removed = Vec::new();
                    let mut added = Vec::new();
                    while i < lines.len()
                        && matches!(
                            lines[i].kind,
                            x_idea_git::DiffLineKind::Removed | x_idea_git::DiffLineKind::Added
                        )
                    {
                        match lines[i].kind {
                            x_idea_git::DiffLineKind::Removed => {
                                removed.push(SideBySideCell {
                                    line: lines[i].old_line,
                                    text: lines[i].text.clone(),
                                    kind: x_idea_git::DiffLineKind::Removed,
                                });
                            }
                            x_idea_git::DiffLineKind::Added => {
                                added.push(SideBySideCell {
                                    line: lines[i].new_line,
                                    text: lines[i].text.clone(),
                                    kind: x_idea_git::DiffLineKind::Added,
                                });
                            }
                            _ => {}
                        }
                        i += 1;
                    }
                    let count = removed.len().max(added.len());
                    for idx in 0..count {
                        rows.push(SideBySideRow::Line {
                            left: removed.get(idx).cloned(),
                            right: added.get(idx).cloned(),
                            change_block: Some(block_id),
                        });
                    }
                }
            }
        }
    }
    rows
}

pub fn diff_message(message: impl Into<SharedString>, color: u32) -> AnyElement {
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

pub fn render_git_side_by_side_diff(
    scroll_id: &'static str,
    hunks: &[x_idea_git::DiffHunk],
    truncated: bool,
    active_diff_index: usize,
    theme: WorkbenchTheme,
) -> AnyElement {
    let mut elements = Vec::new();
    if truncated {
        elements.push(
            div()
                .flex_none()
                .px_3()
                .py_1()
                .bg(rgb(theme.raised))
                .text_color(rgb(theme.warning))
                .child("Diff 过大，已截断显示")
                .into_any_element(),
        );
    }
    for row in build_side_by_side_rows(hunks) {
        match row {
            SideBySideRow::HunkHeader(header) => {
                elements.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(22.))
                        .px_2()
                        .bg(rgb(theme.raised))
                        .border_t_1()
                        .border_b_1()
                        .border_color(rgb(theme.border))
                        .text_size(px(11.))
                        .text_color(rgb(theme.muted))
                        .child(header)
                        .into_any_element(),
                );
            }
            SideBySideRow::Meta(text) => {
                elements.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_center()
                        .h(px(20.))
                        .px_3()
                        .bg(rgb(theme.raised))
                        .text_size(px(11.))
                        .text_color(rgb(theme.muted))
                        .child(text)
                        .into_any_element(),
                );
            }
            SideBySideRow::Line {
                left,
                right,
                change_block,
            } => {
                let is_active = change_block == Some(active_diff_index);
                let (left_bg, left_fg, left_num, left_text) = match left {
                    Some(cell) => {
                        let (bg, fg) = match cell.kind {
                            x_idea_git::DiffLineKind::Removed => {
                                (Some(theme.diff_removed_bg), theme.diff_removed_text)
                            }
                            _ => (None, theme.text),
                        };
                        (
                            bg,
                            fg,
                            cell.line.map(|n| n.to_string()).unwrap_or_default(),
                            cell.text,
                        )
                    }
                    None => (
                        Some(theme.raised),
                        theme.muted,
                        String::new(),
                        String::new(),
                    ),
                };
                let (right_bg, right_fg, right_num, right_text) = match right {
                    Some(cell) => {
                        let (bg, fg) = match cell.kind {
                            x_idea_git::DiffLineKind::Added => {
                                (Some(theme.diff_added_bg), theme.diff_added_text)
                            }
                            _ => (None, theme.text),
                        };
                        (
                            bg,
                            fg,
                            cell.line.map(|n| n.to_string()).unwrap_or_default(),
                            cell.text,
                        )
                    }
                    None => (
                        Some(theme.raised),
                        theme.muted,
                        String::new(),
                        String::new(),
                    ),
                };
                elements.push(
                    div()
                        .flex()
                        .flex_none()
                        .items_stretch()
                        .h(px(21.))
                        .child(
                            div()
                                .flex()
                                .flex_1()
                                .min_w(px(0.))
                                .items_center()
                                .px_2()
                                .overflow_hidden()
                                .whitespace_nowrap()
                                .when_some(left_bg, |pane, bg| pane.bg(rgb(bg)))
                                .text_color(rgb(left_fg))
                                .child(left_text),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .w(px(77.))
                                .flex_none()
                                .bg(rgb(if is_active {
                                    theme.accent_soft
                                } else {
                                    theme.background
                                }))
                                .border_l_1()
                                .border_r_1()
                                .border_color(rgb(if is_active {
                                    theme.accent
                                } else {
                                    theme.border
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .w(px(38.))
                                        .pr_2()
                                        .text_size(px(11.))
                                        .text_color(rgb(if is_active {
                                            theme.accent
                                        } else {
                                            theme.muted
                                        }))
                                        .child(left_num),
                                )
                                .child(div().w(px(1.)).h_full().bg(rgb(theme.border)))
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .w(px(38.))
                                        .pr_2()
                                        .text_size(px(11.))
                                        .text_color(rgb(if is_active {
                                            theme.accent
                                        } else {
                                            theme.muted
                                        }))
                                        .child(right_num),
                                ),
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
                                .when_some(right_bg, |pane, bg| pane.bg(rgb(bg)))
                                .text_color(rgb(right_fg))
                                .child(right_text),
                        )
                        .into_any_element(),
                );
            }
        }
    }
    div()
        .id(scroll_id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .overflow_scroll()
        .font_family("Menlo")
        .text_size(px(12.))
        .children(elements)
        .into_any_element()
}

pub fn render_git_text_diff(
    scroll_id: &'static str,
    hunks: &[x_idea_git::DiffHunk],
    truncated: bool,
    active_diff_index: usize,
    theme: WorkbenchTheme,
) -> AnyElement {
    let mut rows = Vec::new();
    let mut block_index = 0usize;
    if truncated {
        rows.push(
            div()
                .flex_none()
                .px_3()
                .py_1()
                .bg(rgb(theme.raised))
                .text_color(rgb(theme.warning))
                .child("Diff 过大，已截断显示")
                .into_any_element(),
        );
    }
    for hunk in hunks {
        rows.push(
            div()
                .flex()
                .flex_none()
                .items_center()
                .h(px(24.))
                .px_2()
                .bg(rgb(theme.raised))
                .text_color(rgb(theme.accent))
                .child(format!(
                    "@@ -{},{} +{},{} @@",
                    hunk.old_start, hunk.old_lines, hunk.new_start, hunk.new_lines
                ))
                .into_any_element(),
        );
        let mut in_change = false;
        let mut current_block = None;
        for line in &hunk.lines {
            match line.kind {
                x_idea_git::DiffLineKind::Added | x_idea_git::DiffLineKind::Removed => {
                    if !in_change {
                        current_block = Some(block_index);
                        block_index += 1;
                        in_change = true;
                    }
                }
                _ => {
                    in_change = false;
                    current_block = None;
                }
            }
            let is_active = current_block == Some(active_diff_index);
            let (background, foreground, marker) = match &line.kind {
                x_idea_git::DiffLineKind::Context => (None, theme.text, " "),
                x_idea_git::DiffLineKind::Added => {
                    (Some(theme.diff_added_bg), theme.diff_added_text, "+")
                }
                x_idea_git::DiffLineKind::Removed => {
                    (Some(theme.diff_removed_bg), theme.diff_removed_text, "-")
                }
                x_idea_git::DiffLineKind::Meta => (None, theme.muted, ""),
            };
            let old_line = line
                .old_line
                .map(|number| number.to_string())
                .unwrap_or_default();
            let new_line = line
                .new_line
                .map(|number| number.to_string())
                .unwrap_or_default();
            rows.push(
                div()
                    .flex()
                    .flex_none()
                    .items_start()
                    .h(px(22.))
                    .when(is_active, |row| {
                        row.border_l_2().border_color(rgb(theme.accent))
                    })
                    .when_some(background, |row, background| row.bg(rgb(background)))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .w(px(44.))
                            .flex_none()
                            .pr_2()
                            .text_color(rgb(theme.muted))
                            .child(old_line),
                    )
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .w(px(44.))
                            .flex_none()
                            .pr_2()
                            .text_color(rgb(theme.muted))
                            .child(new_line),
                    )
                    .child(
                        div()
                            .w(px(18.))
                            .flex_none()
                            .text_color(rgb(foreground))
                            .child(marker),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .whitespace_nowrap()
                            .text_color(rgb(foreground))
                            .child(line.text.clone()),
                    )
                    .into_any_element(),
            );
        }
    }
    div()
        .id(scroll_id)
        .flex()
        .flex_col()
        .flex_1()
        .min_h(px(0.))
        .overflow_scroll()
        .font_family("Menlo")
        .text_size(px(12.))
        .children(rows)
        .into_any_element()
}

pub fn render_repo_diff_body(
    scroll_id: &'static str,
    state: &RepositoryDiffState,
    theme: WorkbenchTheme,
) -> AnyElement {
    let revision_header = match state.mode {
        GitDiffMode::SideBySide => div()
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
                            .child(state.left_header.clone()),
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
                            .child(state.right_header.clone()),
                    ),
            )
            .into_any_element(),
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
                    .child(state.title.clone()),
            )
            .child(
                div()
                    .text_color(rgb(theme.muted))
                    .child(format!("{} ↔ {}", state.left_header, state.right_header)),
            )
            .into_any_element(),
    };

    let content = match &state.content {
        RepoDiffContent::Loading => diff_message("正在读取历史 Diff…", theme.muted),
        RepoDiffContent::Error(err) => diff_message(format!("读取 Diff 失败：{err}"), theme.error),
        RepoDiffContent::Ready(diff) => match &diff.result {
            x_idea_git::Diff::Empty => diff_message("无文本差异", theme.muted),
            x_idea_git::Diff::Binary => diff_message("二进制文件，无法以文本显示", theme.muted),
            x_idea_git::Diff::Submodule => {
                diff_message("子模块变更，当前不支持文本 Diff", theme.muted)
            }
            x_idea_git::Diff::Unavailable { reason } => diff_message(reason.clone(), theme.muted),
            x_idea_git::Diff::Text { hunks, truncated } => match state.mode {
                GitDiffMode::SideBySide => render_git_side_by_side_diff(
                    scroll_id,
                    hunks,
                    *truncated,
                    state.active_diff_index,
                    theme,
                ),
                GitDiffMode::Unified => render_git_text_diff(
                    scroll_id,
                    hunks,
                    *truncated,
                    state.active_diff_index,
                    theme,
                ),
            },
        },
    };

    div()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(0.))
        .min_h(px(0.))
        .overflow_hidden()
        .bg(rgb(theme.editor))
        .child(revision_header)
        .child(content)
        .into_any_element()
}

pub fn diff_window_options(title: String, cx: &mut App) -> WindowOptions {
    WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1180.), px(720.)),
            cx,
        ))),
        window_min_size: Some(size(px(680.), px(420.))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..TitlebarOptions::default()
        }),
        ..WindowOptions::default()
    }
}

/// Native separate window displaying a historical Repository Diff, with a toggle back to Editor Tab.
pub struct DiffWindow {
    state: RepositoryDiffState,
    theme_kind: ThemeKind,
    workbench: WeakEntity<Workbench>,
    window_handle: AnyWindowHandle,
}

impl DiffWindow {
    pub fn new(
        state: RepositoryDiffState,
        theme_kind: ThemeKind,
        workbench: WeakEntity<Workbench>,
        window: &mut Window,
    ) -> Self {
        Self {
            state,
            theme_kind,
            workbench,
            window_handle: window.window_handle(),
        }
    }

    pub fn update_state(&mut self, state: RepositoryDiffState, cx: &mut Context<Self>) {
        self.state = state;
        cx.notify();
    }

    pub fn set_theme(&mut self, theme_kind: ThemeKind, cx: &mut Context<Self>) {
        if self.theme_kind != theme_kind {
            self.theme_kind = theme_kind;
            cx.notify();
        }
    }

    fn dock_to_editor_tab(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut docked = self.state.clone();
        docked.gear_menu_open = false;
        let wb = self.workbench.clone();
        let handle = self.window_handle;
        let _ = wb.update(cx, |workbench, cx| {
            workbench.dock_repo_diff_from_window(docked, handle, cx);
        });
        window.remove_window();
    }
}

impl Render for DiffWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = WorkbenchTheme::for_kind(self.theme_kind);
        let diff_count = self.state.diff_count();
        let can_step = diff_count > 1;
        let counter = self.state.diff_counter_label();
        let mode = self.state.mode;
        let gear_open = self.state.gear_menu_open;
        let handle = window.window_handle();
        let _ = handle;

        let toolbar = div()
            .flex()
            .items_center()
            .gap_1()
            .h(px(32.))
            .flex_none()
            .px_2()
            .bg(rgb(theme.background))
            .border_b_1()
            .border_color(rgb(theme.border))
            .child(if can_step {
                small_icon_btn("diff-win-prev", IconName::ArrowUp, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let c = this.state.diff_count();
                        this.state.active_diff_index =
                            step_diff_index(this.state.active_diff_index, c, -1);
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                small_icon_disabled(IconName::ArrowUp, theme).into_any_element()
            })
            .child(if can_step {
                small_icon_btn("diff-win-next", IconName::ArrowDown, false, theme)
                    .on_click(cx.listener(|this, _, _, cx| {
                        let c = this.state.diff_count();
                        this.state.active_diff_index =
                            step_diff_index(this.state.active_diff_index, c, 1);
                        cx.notify();
                    }))
                    .into_any_element()
            } else {
                small_icon_disabled(IconName::ArrowDown, theme).into_any_element()
            })
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(
                div()
                    .id("diff-win-mode")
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
                        this.state.mode = this.state.mode.toggled();
                        cx.notify();
                    })),
            )
            .child(disabled_pill("Do not ignore", theme))
            .child(disabled_pill("Highlight words", theme))
            .child(div().w(px(1.)).h(px(14.)).mx_1().bg(rgb(theme.border)))
            .child(
                div()
                    .id("diff-win-dock-btn")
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
                    .child(Icon::new(IconName::PanelTop).xsmall())
                    .child("切回编辑器标签页")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dock_to_editor_tab(window, cx);
                    })),
            )
            .child(
                small_icon_btn("diff-win-gear", IconName::Settings, gear_open, theme).on_click(
                    cx.listener(|this, _, _, cx| {
                        this.state.gear_menu_open = !this.state.gear_menu_open;
                        cx.notify();
                    }),
                ),
            )
            .child(small_icon_disabled(IconName::CircleQuestionMark, theme))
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
            .id("diff-win-gear-menu")
            .absolute()
            .top(px(34.))
            .left(px(420.))
            .w(px(230.))
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgb(theme.border_strong))
            .bg(rgb(theme.background))
            .shadow_md()
            .occlude()
            .child(disabled_menu_item("Annotate with Git Blame", theme))
            .child(disabled_menu_item("✓ Show Line Numbers", theme))
            .child(disabled_menu_item("Show Whitespaces", theme))
            .child(disabled_menu_item("Soft-Wrap", theme))
            .child(div().my_1().h(px(1.)).bg(rgb(theme.border)))
            .child(
                div()
                    .id("diff-win-menu-dock")
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(28.))
                    .px_3()
                    .text_size(px(12.))
                    .text_color(rgb(theme.text))
                    .hover(move |item| item.bg(rgb(theme.selected)))
                    .cursor_pointer()
                    .child(Icon::new(IconName::PanelTop).xsmall())
                    .child("Show Diff in Editor Tab")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.dock_to_editor_tab(window, cx);
                    })),
            );

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(theme.editor))
            .text_color(rgb(theme.text))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    if this.state.gear_menu_open {
                        this.state.gear_menu_open = false;
                        cx.notify();
                    } else {
                        window.remove_window();
                    }
                }
            }))
            .child(toolbar)
            .child(render_repo_diff_body(
                "diff-window-scroll",
                &self.state,
                theme,
            ))
            .when(gear_open, |root| {
                root.child(
                    div()
                        .id("diff-win-gear-backdrop")
                        .absolute()
                        .inset_0()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.state.gear_menu_open = false;
                            cx.notify();
                        })),
                )
                .child(gear_menu)
            })
    }
}

fn small_icon_btn(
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

fn small_icon_disabled(icon: IconName, theme: WorkbenchTheme) -> Div {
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

fn disabled_pill(label: &'static str, theme: WorkbenchTheme) -> Div {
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

fn disabled_menu_item(label: &'static str, theme: WorkbenchTheme) -> Div {
    div()
        .flex()
        .items_center()
        .h(px(26.))
        .px_3()
        .text_size(px(12.))
        .text_color(rgb(theme.disabled))
        .child(label)
}
