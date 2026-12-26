use crate::theme::{ThemeKind, WorkbenchTheme};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use x_idea_git::{ChangeKind, CommitFileChange, GraphRow, LogRef, LogRefKind, LogRefsSnapshot};

pub const LOG_REFS_WIDTH_DEFAULT: u16 = 220;
pub const LOG_REFS_WIDTH_MIN: u16 = 160;
pub const LOG_REFS_WIDTH_MAX: u16 = 420;
pub const LOG_DETAILS_WIDTH_DEFAULT: u16 = 340;
pub const LOG_DETAILS_WIDTH_MIN: u16 = 220;
pub const LOG_DETAILS_WIDTH_MAX: u16 = 600;
pub const LOG_DETAILS_TOP_HEIGHT_DEFAULT: u16 = 200;
pub const LOG_DETAILS_TOP_HEIGHT_MIN: u16 = 90;
pub const LOG_DETAILS_TOP_HEIGHT_MAX: u16 = 420;

pub fn clamp_log_refs_width(value: u16) -> u16 {
    value.clamp(LOG_REFS_WIDTH_MIN, LOG_REFS_WIDTH_MAX)
}

pub fn clamp_log_details_width(value: u16) -> u16 {
    value.clamp(LOG_DETAILS_WIDTH_MIN, LOG_DETAILS_WIDTH_MAX)
}

pub fn clamp_log_details_top_height(value: u16) -> u16 {
    value.clamp(LOG_DETAILS_TOP_HEIGHT_MIN, LOG_DETAILS_TOP_HEIGHT_MAX)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChangedFileRow {
    Directory {
        key: String,
        label: String,
        depth: usize,
        file_count: usize,
        collapsed: bool,
    },
    File {
        change: CommitFileChange,
        name: String,
        directory_hint: String,
        depth: usize,
    },
}

#[derive(Default)]
struct DirNode {
    dirs: BTreeMap<String, DirNode>,
    files: Vec<CommitFileChange>,
}

impl DirNode {
    fn insert(&mut self, segments: &[&str], file: CommitFileChange) {
        if segments.len() <= 1 {
            self.files.push(file);
            return;
        }
        let child = self.dirs.entry(segments[0].to_owned()).or_default();
        child.insert(&segments[1..], file);
    }

    fn total_files(&self) -> usize {
        self.files.len() + self.dirs.values().map(DirNode::total_files).sum::<usize>()
    }

    fn collect_directory_keys(&self, prefix: &str, out: &mut BTreeSet<String>) {
        for (name, child) in &self.dirs {
            let (label, target) = compress_chain(name, child);
            let key = if prefix.is_empty() {
                label
            } else {
                format!("{prefix}/{label}")
            };
            out.insert(key.clone());
            target.collect_directory_keys(&key, out);
        }
    }

    fn flatten(
        &self,
        prefix: &str,
        depth: usize,
        collapsed: &BTreeSet<String>,
        out: &mut Vec<ChangedFileRow>,
    ) {
        for (name, child) in &self.dirs {
            let (label, target) = compress_chain(name, child);
            let key = if prefix.is_empty() {
                label.clone()
            } else {
                format!("{prefix}/{label}")
            };
            let is_collapsed = collapsed.contains(&key);
            out.push(ChangedFileRow::Directory {
                key: key.clone(),
                label,
                depth,
                file_count: target.total_files(),
                collapsed: is_collapsed,
            });
            if !is_collapsed {
                target.flatten(&key, depth + 1, collapsed, out);
            }
        }
        let mut sorted_files = self.files.clone();
        sorted_files.sort_by(|a, b| a.path.cmp(&b.path));
        for file in sorted_files {
            let full = normalize_rel(&file.path);
            let name = full
                .rsplit_once('/')
                .map(|(_, n)| n.to_owned())
                .unwrap_or(full);
            out.push(ChangedFileRow::File {
                change: file,
                name,
                directory_hint: String::new(),
                depth,
            });
        }
    }
}

/// Compresses chains of directories that contain no direct files and only one child directory,
/// e.g. `java` -> `com` -> `example` becomes `java/com/example` (IDEA compact middle packages).
fn compress_chain<'a>(initial_name: &str, mut node: &'a DirNode) -> (String, &'a DirNode) {
    let mut parts = vec![initial_name.to_owned()];
    while node.files.is_empty() && node.dirs.len() == 1 {
        let (next_name, next_node) = node.dirs.iter().next().expect("single child");
        parts.push(next_name.clone());
        node = next_node;
    }
    (parts.join("/"), node)
}

fn normalize_rel(path: &std::path::Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_owned()
}

/// Builds rows for the Changed Files pane (either compressed directory tree or flat list).
pub fn build_changed_files_tree(
    root_name: &str,
    files: &[CommitFileChange],
    collapsed: &BTreeSet<String>,
    group_by_dir: bool,
) -> Vec<ChangedFileRow> {
    if files.is_empty() {
        return Vec::new();
    }
    if !group_by_dir {
        let mut sorted = files.to_vec();
        sorted.sort_by(|a, b| a.path.cmp(&b.path));
        return sorted
            .into_iter()
            .map(|change| {
                let full = normalize_rel(&change.path);
                let (name, dir) = match full.rsplit_once('/') {
                    Some((d, n)) => (n.to_owned(), d.to_owned()),
                    None => (full, String::new()),
                };
                ChangedFileRow::File {
                    change,
                    name,
                    directory_hint: dir,
                    depth: 0,
                }
            })
            .collect();
    }

    let mut root = DirNode::default();
    for file in files {
        let rel = normalize_rel(&file.path);
        let segments: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        root.insert(&segments, file.clone());
    }
    let root_key = "__root__".to_owned();
    let root_collapsed = collapsed.contains(&root_key);
    let mut rows = vec![ChangedFileRow::Directory {
        key: root_key,
        label: root_name.to_owned(),
        depth: 0,
        file_count: files.len(),
        collapsed: root_collapsed,
    }];
    if !root_collapsed {
        root.flatten("", 1, collapsed, &mut rows);
    }
    rows
}

/// Collects every directory key present in the compressed tree so Collapse All works cleanly.
pub fn collect_changed_file_dir_keys(files: &[CommitFileChange]) -> BTreeSet<String> {
    let mut root = DirNode::default();
    for file in files {
        let rel = normalize_rel(&file.path);
        let segments: Vec<&str> = rel.split('/').filter(|s| !s.is_empty()).collect();
        root.insert(&segments, file.clone());
    }
    let mut keys = BTreeSet::new();
    keys.insert("__root__".to_owned());
    root.collect_directory_keys("", &mut keys);
    keys
}

pub fn change_kind_color(change: ChangeKind, theme: WorkbenchTheme) -> u32 {
    match change {
        ChangeKind::Added => theme.diff_added_text,
        ChangeKind::Deleted => theme.muted,
        ChangeKind::Conflict => theme.error,
        _ => theme.accent,
    }
}

pub fn graph_palette_color(color_idx: usize, kind: ThemeKind) -> u32 {
    const DARK: [u32; 6] = [0x56a8f5, 0xa985e8, 0x6aab73, 0xe0a84c, 0xe06c75, 0x4db6ac];
    const LIGHT: [u32; 6] = [0x2f6feb, 0x8250df, 0x1a7f37, 0xbf8700, 0xcf222e, 0x0e8a8a];
    match kind {
        ThemeKind::Dark => DARK[color_idx % DARK.len()],
        ThemeKind::Light => LIGHT[color_idx % LIGHT.len()],
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayRefBadge {
    pub label: String,
    pub kind: x_idea_git::LogRefKind,
    pub is_head: bool,
    pub combined_remote: bool,
}

/// Merges matching local + remote branch pairs pointing at the same commit (e.g. `master` +
/// `origin/master` -> `origin & master`), matching IntelliJ IDEA's Git Log badge compaction.
pub fn compact_ref_badges(refs: &[x_idea_git::RefDecoration]) -> Vec<DisplayRefBadge> {
    let mut consumed = vec![false; refs.len()];
    let mut result = Vec::new();
    for (i, item) in refs.iter().enumerate() {
        if consumed[i] {
            continue;
        }
        if item.kind == x_idea_git::LogRefKind::Local {
            let matching_remote = refs.iter().enumerate().find(|(j, other)| {
                !consumed[*j]
                    && other.kind == x_idea_git::LogRefKind::Remote
                    && other
                        .name
                        .split_once('/')
                        .is_some_and(|(_, branch)| branch == item.name)
            });
            if let Some((j, remote)) = matching_remote {
                let remote_name = remote
                    .name
                    .split_once('/')
                    .map(|(r, _)| r)
                    .unwrap_or("origin");
                consumed[i] = true;
                consumed[j] = true;
                result.push(DisplayRefBadge {
                    label: format!("{remote_name} & {}", item.name),
                    kind: x_idea_git::LogRefKind::Local,
                    is_head: item.is_head,
                    combined_remote: true,
                });
                continue;
            }
        }
        consumed[i] = true;
        result.push(DisplayRefBadge {
            label: item.name.clone(),
            kind: item.kind,
            is_head: item.is_head,
            combined_remote: false,
        });
    }
    result
}

/// Renders one row of the topological commit graph using GPUI `canvas` + smooth Bézier curves.
pub fn render_commit_graph_cell(
    row: &GraphRow,
    column_lanes: usize,
    theme_kind: ThemeKind,
) -> AnyElement {
    let lane_spacing: f32 = 13.0;
    let left_pad: f32 = 10.0;
    let width = (left_pad * 2.0 + (column_lanes.saturating_sub(1) as f32) * lane_spacing).max(28.0);
    let row_data = row.clone();
    let stroke_options = StrokeOptions {
        line_width: 2.0,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    canvas(
        |_, _, _| {},
        move |bounds, _, window, _| {
            let x_of = |lane: usize| bounds.origin.x + px(left_pad + (lane as f32) * lane_spacing);
            // Extend 0.5px past row bounds so adjacent virtualized rows join without hairline gaps.
            let top_y = bounds.origin.y - px(0.5);
            let mid_y = bounds.origin.y + bounds.size.height * 0.5;
            let bot_y = bounds.origin.y + bounds.size.height + px(0.5);

            // 1. Passing straight vertical lanes
            for &(lane, color_idx) in &row_data.passing_lanes {
                let x = x_of(lane);
                let mut builder =
                    PathBuilder::default().with_style(PathStyle::Stroke(stroke_options));
                builder.move_to(point(x, top_y));
                builder.line_to(point(x, bot_y));
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(graph_palette_color(color_idx, theme_kind)));
                }
            }

            // 2. Incoming merge / continuation curves (upper half)
            for edge in &row_data.incoming_merges {
                let from_x = x_of(edge.from_lane);
                let to_x = x_of(edge.to_lane);
                let mut builder =
                    PathBuilder::default().with_style(PathStyle::Stroke(stroke_options));
                builder.move_to(point(from_x, top_y));
                if edge.from_lane == edge.to_lane {
                    builder.line_to(point(to_x, mid_y));
                } else {
                    builder.cubic_bezier_to(
                        point(to_x, mid_y),
                        point(from_x, top_y + (mid_y - top_y) * 0.65),
                        point(to_x, top_y + (mid_y - top_y) * 0.35),
                    );
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(graph_palette_color(edge.color, theme_kind)));
                }
            }

            // 3. Outgoing edges to parents (lower half)
            for edge in &row_data.outgoing_edges {
                let from_x = x_of(edge.from_lane);
                let to_x = x_of(edge.to_lane);
                let mut builder =
                    PathBuilder::default().with_style(PathStyle::Stroke(stroke_options));
                builder.move_to(point(from_x, mid_y));
                if edge.from_lane == edge.to_lane {
                    builder.line_to(point(to_x, bot_y));
                } else {
                    builder.cubic_bezier_to(
                        point(to_x, bot_y),
                        point(from_x, mid_y + (bot_y - mid_y) * 0.65),
                        point(to_x, mid_y + (bot_y - mid_y) * 0.35),
                    );
                }
                if let Ok(path) = builder.build() {
                    window.paint_path(path, rgb(graph_palette_color(edge.color, theme_kind)));
                }
            }

            // 4. Commit dot on top of lines
            let cx = x_of(row_data.lane);
            let r = px(3.8);
            let dot_bounds = Bounds::new(point(cx - r, mid_y - r), size(r * 2.0, r * 2.0));
            window.paint_quad(
                fill(
                    dot_bounds,
                    rgb(graph_palette_color(row_data.color, theme_kind)),
                )
                .corner_radii(r),
            );
        },
    )
    .w(px(width))
    .h_full()
    .flex_none()
    .into_any_element()
}

/// Renders one graph row knowing whether its own lane had an incoming line from the previous row.
pub fn render_commit_graph_row(
    row: &GraphRow,
    has_top_stem: bool,
    column_lanes: usize,
    theme_kind: ThemeKind,
) -> AnyElement {
    let mut enriched = row.clone();
    if has_top_stem
        && !enriched
            .incoming_merges
            .iter()
            .any(|e| e.from_lane == row.lane && e.to_lane == row.lane)
    {
        enriched.incoming_merges.insert(
            0,
            x_idea_git::GraphEdge {
                from_lane: row.lane,
                to_lane: row.lane,
                color: row.color,
            },
        );
    }
    render_commit_graph_cell(&enriched, column_lanes, theme_kind)
}

/// Computes for each graph row whether its commit lane connects upward to the previous row.
pub fn compute_top_stems(rows: &[GraphRow]) -> Vec<bool> {
    let mut stems = Vec::with_capacity(rows.len());
    for (idx, row) in rows.iter().enumerate() {
        if idx == 0 {
            stems.push(false);
            continue;
        }
        let prev = &rows[idx - 1];
        let connected = prev.passing_lanes.iter().any(|&(l, _)| l == row.lane)
            || prev.outgoing_edges.iter().any(|e| e.to_lane == row.lane);
        stems.push(connected);
    }
    stems
}

/// Formats a Unix epoch timestamp as `YYYY/M/D HH:MM` (UTC).
pub fn format_commit_timestamp(epoch_secs: i64) -> String {
    if epoch_secs <= 0 {
        return "未知时间".to_owned();
    }
    let days = epoch_secs.div_euclid(86_400);
    let secs = epoch_secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year}/{month}/{day} {:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60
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

pub fn git_change_short_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| normalize_rel(path))
}

pub fn is_hidden_log_file(path: &PathBuf) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| x_idea_workspace::DEFAULT_HIDDEN_FILES.contains(&name))
}

#[derive(Clone, Debug, Eq, PartialEq, Hash)]
pub(crate) enum BranchMenuGroup {
    Local,
    Remote(String),
    Tags,
}

impl BranchMenuGroup {
    pub(crate) fn label(&self) -> String {
        match self {
            Self::Local => "Local".to_owned(),
            Self::Remote(remote) => format!("{remote}/..."),
            Self::Tags => "Tags".to_owned(),
        }
    }
}

/// Groups repository refs for the IDEA-style Branch filter popover:
/// `Local`, each remote (`origin/...`, etc. with `origin` first), and `Tags`.
pub(crate) fn collect_branch_menu_groups(
    snapshot: &LogRefsSnapshot,
) -> Vec<(BranchMenuGroup, Vec<LogRef>)> {
    let mut groups = Vec::new();
    if !snapshot.local.is_empty() {
        groups.push((BranchMenuGroup::Local, snapshot.local.clone()));
    }

    let mut remotes: BTreeMap<String, Vec<LogRef>> = BTreeMap::new();
    for r in &snapshot.remote {
        let remote_name = r
            .display_name
            .split_once('/')
            .map(|(remote, _)| remote.to_owned())
            .unwrap_or_else(|| "remote".to_owned());
        remotes.entry(remote_name).or_default().push(r.clone());
    }
    if let Some(origin_refs) = remotes.remove("origin") {
        groups.push((BranchMenuGroup::Remote("origin".to_owned()), origin_refs));
    }
    for (remote_name, refs) in remotes {
        groups.push((BranchMenuGroup::Remote(remote_name), refs));
    }

    if !snapshot.tags.is_empty() {
        groups.push((BranchMenuGroup::Tags, snapshot.tags.clone()));
    }
    groups
}

/// Default IDEA-like favorites: the checked-out local branch and its matching `origin/<branch>`.
pub(crate) fn is_default_favorite_ref(snapshot: &LogRefsSnapshot, reference: &LogRef) -> bool {
    if reference.kind == LogRefKind::Local && reference.is_current {
        return true;
    }
    if reference.kind == LogRefKind::Remote {
        if let Some(current) = snapshot.local.iter().find(|r| r.is_current) {
            return reference.display_name == format!("origin/{}", current.display_name);
        }
    }
    false
}

pub(crate) fn is_favorite_branch_ref(
    snapshot: &LogRefsSnapshot,
    reference: &LogRef,
    added: &BTreeSet<String>,
    removed: &BTreeSet<String>,
) -> bool {
    added.contains(&reference.full_name)
        || (is_default_favorite_ref(snapshot, reference) && !removed.contains(&reference.full_name))
}

pub(crate) fn collect_favorite_branch_refs(
    snapshot: &LogRefsSnapshot,
    added: &BTreeSet<String>,
    removed: &BTreeSet<String>,
) -> Vec<LogRef> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for r in snapshot
        .local
        .iter()
        .chain(snapshot.remote.iter())
        .chain(snapshot.tags.iter())
    {
        if is_favorite_branch_ref(snapshot, r, added, removed) && seen.insert(r.full_name.clone()) {
            out.push(r.clone());
        }
    }
    out
}

/// Cross-group case-insensitive search across Local, Remote, and Tags.
/// Ranks exact / prefix matches ahead of mid-string matches.
pub(crate) fn filter_branch_refs(snapshot: &LogRefsSnapshot, query: &str) -> Vec<LogRef> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut matches: Vec<(u8, usize, LogRef)> = snapshot
        .local
        .iter()
        .chain(snapshot.remote.iter())
        .chain(snapshot.tags.iter())
        .enumerate()
        .filter_map(|(idx, r)| {
            let name_lower = r.display_name.to_ascii_lowercase();
            let short_lower = name_lower
                .split_once('/')
                .map(|(_, rest)| rest)
                .unwrap_or(&name_lower);
            let rank = if name_lower == needle || short_lower == needle {
                0
            } else if name_lower.starts_with(&needle) || short_lower.starts_with(&needle) {
                1
            } else if name_lower.contains(&needle) {
                2
            } else {
                return None;
            };
            Some((rank, idx, r.clone()))
        })
        .collect();
    matches.sort_by_key(|(rank, idx, _)| (*rank, *idx));
    matches.into_iter().map(|(_, _, r)| r).collect()
}

#[cfg(test)]
mod tests {
    use super::{
        BranchMenuGroup, ChangedFileRow, build_changed_files_tree, collect_branch_menu_groups,
        collect_favorite_branch_refs, compact_ref_badges, filter_branch_refs,
        format_commit_timestamp,
    };
    use std::collections::BTreeSet;
    use std::path::PathBuf;
    use x_idea_git::{
        ChangeKind, CommitFileChange, Head, LogRef, LogRefKind, LogRefsSnapshot, RefDecoration,
        RepositoryIdentity, RepositorySnapshotId,
    };

    fn file(path: &str) -> CommitFileChange {
        CommitFileChange {
            path: PathBuf::from(path),
            orig_path: None,
            change: ChangeKind::Modified,
        }
    }

    #[test]
    fn compresses_single_child_directory_chains_like_idea() {
        let files = vec![
            file("src/main/java/com/demo/web/A.java"),
            file("src/main/java/com/demo/web/B.java"),
            file("src/test/Test.java"),
        ];
        let rows = build_changed_files_tree("demo-app", &files, &BTreeSet::new(), true);
        let dir_labels: Vec<(&str, usize, usize)> = rows
            .iter()
            .filter_map(|r| match r {
                ChangedFileRow::Directory {
                    label,
                    depth,
                    file_count,
                    ..
                } => Some((label.as_str(), *depth, *file_count)),
                _ => None,
            })
            .collect();
        assert_eq!(
            dir_labels,
            vec![
                ("demo-app", 0, 3),
                ("src", 1, 3),
                ("main/java/com/demo/web", 2, 2),
                ("test", 2, 1),
            ]
        );
    }

    #[test]
    fn flat_mode_lists_files_with_directory_hints() {
        let files = vec![file("src/Main.java"), file("pom.xml")];
        let rows = build_changed_files_tree("demo", &files, &BTreeSet::new(), false);
        assert_eq!(rows.len(), 2);
        match &rows[1] {
            ChangedFileRow::File {
                name,
                directory_hint,
                depth,
                ..
            } => {
                assert_eq!(name, "Main.java");
                assert_eq!(directory_hint, "src");
                assert_eq!(*depth, 0);
            }
            other => panic!("expected file row, got {other:?}"),
        }
    }

    #[test]
    fn collapsed_directory_hides_descendants() {
        let files = vec![file("src/a.rs"), file("src/b.rs")];
        let mut collapsed = BTreeSet::new();
        collapsed.insert("src".to_owned());
        let rows = build_changed_files_tree("demo", &files, &collapsed, true);
        assert_eq!(rows.len(), 2); // root + collapsed src
    }

    #[test]
    fn formats_unix_timestamp_cleanly() {
        assert_eq!(format_commit_timestamp(0), "未知时间");
        assert_eq!(format_commit_timestamp(1_700_000_000), "2023/11/14 22:13");
    }

    #[test]
    fn compacts_matching_local_and_remote_ref_badges_like_idea() {
        let refs = vec![
            RefDecoration {
                name: "master".to_owned(),
                kind: LogRefKind::Local,
                is_head: true,
            },
            RefDecoration {
                name: "origin/master".to_owned(),
                kind: LogRefKind::Remote,
                is_head: false,
            },
            RefDecoration {
                name: "v1.0".to_owned(),
                kind: LogRefKind::Tag,
                is_head: false,
            },
        ];
        let badges = compact_ref_badges(&refs);
        assert_eq!(badges.len(), 2);
        assert_eq!(badges[0].label, "origin & master");
        assert!(badges[0].combined_remote);
        assert!(badges[0].is_head);
        assert_eq!(badges[1].label, "v1.0");
    }

    #[test]
    fn groups_favorites_and_searches_branches_like_idea() {
        let head = Head::Attached {
            reference: "refs/heads/main".to_owned(),
            object: "aaa".to_owned(),
        };
        let snapshot = LogRefsSnapshot {
            id: RepositorySnapshotId {
                identity: RepositoryIdentity {
                    common_dir: PathBuf::from("/tmp/.git"),
                    git_dir: PathBuf::from("/tmp/.git"),
                    worktree: PathBuf::from("/tmp"),
                },
                head: head.clone(),
                index_fingerprint: None,
                refs: Vec::new(),
                read_epoch: 1,
            },
            head,
            current_user: None,
            local: vec![
                LogRef {
                    full_name: "refs/heads/main".to_owned(),
                    display_name: "main".to_owned(),
                    object: "aaa".to_owned(),
                    kind: LogRefKind::Local,
                    is_current: true,
                },
                LogRef {
                    full_name: "refs/heads/feat/ui".to_owned(),
                    display_name: "feat/ui".to_owned(),
                    object: "bbb".to_owned(),
                    kind: LogRefKind::Local,
                    is_current: false,
                },
            ],
            remote: vec![
                LogRef {
                    full_name: "refs/remotes/upstream/dev".to_owned(),
                    display_name: "upstream/dev".to_owned(),
                    object: "ccc".to_owned(),
                    kind: LogRefKind::Remote,
                    is_current: false,
                },
                LogRef {
                    full_name: "refs/remotes/origin/main".to_owned(),
                    display_name: "origin/main".to_owned(),
                    object: "aaa".to_owned(),
                    kind: LogRefKind::Remote,
                    is_current: false,
                },
                LogRef {
                    full_name: "refs/remotes/origin/copilot/ui".to_owned(),
                    display_name: "origin/copilot/ui".to_owned(),
                    object: "ddd".to_owned(),
                    kind: LogRefKind::Remote,
                    is_current: false,
                },
            ],
            tags: vec![LogRef {
                full_name: "refs/tags/v0.1.0".to_owned(),
                display_name: "v0.1.0".to_owned(),
                object: "eee".to_owned(),
                kind: LogRefKind::Tag,
                is_current: false,
            }],
        };

        let groups = collect_branch_menu_groups(&snapshot);
        assert_eq!(groups.len(), 4);
        assert_eq!(groups[0].0, BranchMenuGroup::Local);
        assert_eq!(groups[1].0, BranchMenuGroup::Remote("origin".to_owned()));
        assert_eq!(groups[2].0, BranchMenuGroup::Remote("upstream".to_owned()));
        assert_eq!(groups[3].0, BranchMenuGroup::Tags);

        let mut added = BTreeSet::new();
        let mut removed = BTreeSet::new();
        let favs = collect_favorite_branch_refs(&snapshot, &added, &removed);
        assert_eq!(
            favs.iter()
                .map(|r| r.display_name.as_str())
                .collect::<Vec<_>>(),
            vec!["main", "origin/main"]
        );

        added.insert("refs/heads/feat/ui".to_owned());
        removed.insert("refs/remotes/origin/main".to_owned());
        let favs2 = collect_favorite_branch_refs(&snapshot, &added, &removed);
        assert_eq!(
            favs2
                .iter()
                .map(|r| r.display_name.as_str())
                .collect::<Vec<_>>(),
            vec!["main", "feat/ui"]
        );

        let found = filter_branch_refs(&snapshot, "ui");
        assert_eq!(
            found
                .iter()
                .map(|r| r.display_name.as_str())
                .collect::<Vec<_>>(),
            vec!["feat/ui", "origin/copilot/ui"]
        );
    }
}
