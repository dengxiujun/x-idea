//! Read-only Git Log, reference listing, commit details, historical file diff and
//! topological commit graph lane computation.
//!
//! All Git commands are synchronous and must run on a background executor, never on the UI thread.
use crate::{
    ChangeKind, DiffBase, DiffSnapshot, Error, Head, RETRIES, RepositorySnapshotId,
    diff::{empty_tree, parse_diff, run_git_paths},
    git, git_os, os_path, snapshot,
};
use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
};

/// Default commit count per log page.
pub const DEFAULT_LOG_PAGE_SIZE: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LogRefKind {
    Local,
    Remote,
    Tag,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRef {
    pub full_name: String,
    pub display_name: String,
    pub object: String,
    pub kind: LogRefKind,
    pub is_current: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogRefsSnapshot {
    pub id: RepositorySnapshotId,
    pub head: Head,
    pub current_user: Option<String>,
    pub local: Vec<LogRef>,
    pub remote: Vec<LogRef>,
    pub tags: Vec<LogRef>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum LogRefScope {
    #[default]
    All,
    Head,
    Ref(String),
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum LogDateFilter {
    #[default]
    All,
    Last24Hours,
    Last7Days,
    Last30Days,
    LastYear,
}

impl LogDateFilter {
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部时间",
            Self::Last24Hours => "最近 24 小时",
            Self::Last7Days => "最近 7 天",
            Self::Last30Days => "最近 30 天",
            Self::LastYear => "最近一年",
        }
    }

    const fn git_since_arg(self) -> Option<&'static str> {
        match self {
            Self::All => None,
            Self::Last24Hours => Some("--since=24 hours ago"),
            Self::Last7Days => Some("--since=7 days ago"),
            Self::Last30Days => Some("--since=30 days ago"),
            Self::LastYear => Some("--since=1 year ago"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogQuery {
    pub scope: LogRefScope,
    pub text: Option<String>,
    pub regex: bool,
    pub case_sensitive: bool,
    pub author: Option<String>,
    pub date: LogDateFilter,
    pub path: Option<String>,
    pub limit: usize,
}

impl Default for LogQuery {
    fn default() -> Self {
        Self {
            scope: LogRefScope::All,
            text: None,
            regex: false,
            case_sensitive: false,
            author: None,
            date: LogDateFilter::All,
            path: None,
            limit: DEFAULT_LOG_PAGE_SIZE,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogCursor {
    pub id: RepositorySnapshotId,
    pub query: LogQuery,
    pub skip: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefDecoration {
    pub name: String,
    pub kind: LogRefKind,
    pub is_head: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitSummary {
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub author_name: String,
    pub author_email: String,
    pub committer_timestamp: i64,
    pub refs: Vec<RefDecoration>,
}

impl CommitSummary {
    pub fn is_merge(&self) -> bool {
        self.parents.len() > 1
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LogPage {
    pub id: RepositorySnapshotId,
    pub commits: Vec<CommitSummary>,
    pub has_more: bool,
    pub next_cursor: Option<LogCursor>,
    pub is_shallow: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitFileChange {
    pub path: PathBuf,
    pub orig_path: Option<PathBuf>,
    pub change: ChangeKind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommitDetails {
    pub id: RepositorySnapshotId,
    pub oid: String,
    pub short_oid: String,
    pub parents: Vec<String>,
    pub subject: String,
    pub body: String,
    pub author_name: String,
    pub author_email: String,
    pub author_timestamp: i64,
    pub committer_name: String,
    pub committer_timestamp: i64,
    pub changed_files: Vec<CommitFileChange>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GraphEdge {
    pub from_lane: usize,
    pub to_lane: usize,
    pub color: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRow {
    pub lane: usize,
    pub color: usize,
    pub max_lanes: usize,
    /// Straight-through vertical lines `(lane, color)` that pass across this row untouched.
    pub passing_lanes: Vec<(usize, usize)>,
    /// Upper-half edges converging into `self.lane` from other lanes that also pointed to this commit.
    pub incoming_merges: Vec<GraphEdge>,
    /// Lower-half edges leaving `self.lane` to parent commit lanes.
    pub outgoing_edges: Vec<GraphEdge>,
}

/// Read the repository's HEAD, local branches, remote tracking branches and tags.
pub fn log_refs(root: impl AsRef<Path>) -> Result<LogRefsSnapshot, Error> {
    let snap = snapshot(root.as_ref())?;
    let current_ref = match &snap.id.head {
        Head::Attached { reference, .. } | Head::Unborn { reference } => Some(reference.as_str()),
        Head::Detached { .. } => None,
    };
    let mut local = Vec::new();
    let mut remote = Vec::new();
    let mut tags = Vec::new();
    for reference in &snap.id.refs {
        if let Some(short) = reference.name.strip_prefix("refs/heads/") {
            local.push(LogRef {
                full_name: reference.name.clone(),
                display_name: short.to_owned(),
                object: reference.object.clone(),
                kind: LogRefKind::Local,
                is_current: current_ref == Some(reference.name.as_str()),
            });
        } else if let Some(short) = reference.name.strip_prefix("refs/remotes/") {
            if short.ends_with("/HEAD") {
                continue;
            }
            remote.push(LogRef {
                full_name: reference.name.clone(),
                display_name: short.to_owned(),
                object: reference.object.clone(),
                kind: LogRefKind::Remote,
                is_current: false,
            });
        } else if let Some(short) = reference.name.strip_prefix("refs/tags/") {
            tags.push(LogRef {
                full_name: reference.name.clone(),
                display_name: short.to_owned(),
                object: reference.object.clone(),
                kind: LogRefKind::Tag,
                is_current: false,
            });
        }
    }
    local.sort_by(|a, b| {
        b.is_current
            .cmp(&a.is_current)
            .then_with(|| a.display_name.cmp(&b.display_name))
    });
    remote.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    tags.sort_by(|a, b| a.display_name.cmp(&b.display_name));
    let current_user = read_git_user_name(snap.id.identity.worktree.as_path());
    Ok(LogRefsSnapshot {
        head: snap.id.head.clone(),
        id: snap.id,
        current_user,
        local,
        remote,
        tags,
    })
}

fn read_git_user_name(worktree: &Path) -> Option<String> {
    let (ok, bytes) = git(worktree, &["config", "--get", "user.name"]).ok()?;
    if !ok {
        return None;
    }
    let name = String::from_utf8_lossy(&bytes).trim().to_owned();
    (!name.is_empty()).then_some(name)
}

fn same_refs_state(left: &RepositorySnapshotId, right: &RepositorySnapshotId) -> bool {
    left.identity == right.identity && left.head == right.head && left.refs == right.refs
}

fn is_shallow_repository(worktree: &Path) -> Result<bool, Error> {
    let (ok, bytes) = git(worktree, &["rev-parse", "--is-shallow-repository"])?;
    if !ok {
        return Ok(false);
    }
    Ok(bytes == b"true\n")
}

fn is_valid_hex_oid(text: &str) -> bool {
    (4..=64).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_hexdigit())
}

fn build_ref_decorations(id: &RepositorySnapshotId) -> HashMap<String, Vec<RefDecoration>> {
    let mut map: HashMap<String, Vec<RefDecoration>> = HashMap::new();
    let head_ref = match &id.head {
        Head::Attached { reference, .. } => Some(reference.as_str()),
        _ => None,
    };
    for reference in &id.refs {
        let (kind, short) = if let Some(short) = reference.name.strip_prefix("refs/heads/") {
            (LogRefKind::Local, short)
        } else if let Some(short) = reference.name.strip_prefix("refs/remotes/") {
            if short.ends_with("/HEAD") {
                continue;
            }
            (LogRefKind::Remote, short)
        } else if let Some(short) = reference.name.strip_prefix("refs/tags/") {
            (LogRefKind::Tag, short)
        } else {
            continue;
        };
        map.entry(reference.object.clone())
            .or_default()
            .push(RefDecoration {
                name: short.to_owned(),
                kind,
                is_head: head_ref == Some(reference.name.as_str()),
            });
    }
    if let Head::Detached { object } = &id.head {
        map.entry(object.clone()).or_default().push(RefDecoration {
            name: "HEAD".to_owned(),
            kind: LogRefKind::Local,
            is_head: true,
        });
    }
    for list in map.values_mut() {
        list.sort_by(|a, b| {
            b.is_head
                .cmp(&a.is_head)
                .then_with(|| ref_kind_order(a.kind).cmp(&ref_kind_order(b.kind)))
                .then_with(|| a.name.cmp(&b.name))
        });
    }
    map
}

const fn ref_kind_order(kind: LogRefKind) -> u8 {
    match kind {
        LogRefKind::Local => 0,
        LogRefKind::Remote => 1,
        LogRefKind::Tag => 2,
    }
}

/// Read one page of topological Git commit history bound to a validated snapshot.
///
/// When `cursor` is provided, the cursor's `HEAD` and `refs` snapshot must still match
/// the repository; otherwise `Err(Error::StaleSnapshot)` is returned so the caller can
/// discard the cursor and reload from page 1 without mixing incompatible graphs.
pub fn log_page(
    root: impl AsRef<Path>,
    query: &LogQuery,
    cursor: Option<&LogCursor>,
) -> Result<LogPage, Error> {
    let root = root.as_ref();
    let limit = query.limit.clamp(1, 2000);
    for _ in 0..RETRIES {
        let before = snapshot(root)?;
        if let Some(cursor) = cursor
            && (!same_refs_state(&cursor.id, &before.id) || cursor.query != *query)
        {
            return Err(Error::StaleSnapshot);
        }
        let worktree = before.id.identity.worktree.as_path();
        let is_shallow = is_shallow_repository(worktree)?;

        let has_commits = match &query.scope {
            LogRefScope::All => {
                !before.id.refs.is_empty() || !matches!(before.id.head, Head::Unborn { .. })
            }
            LogRefScope::Head => !matches!(before.id.head, Head::Unborn { .. }),
            LogRefScope::Ref(name) => before
                .id
                .refs
                .iter()
                .any(|r| r.name == *name || r.name.ends_with(&format!("/{name}"))),
        };
        if !has_commits {
            let after = snapshot(root)?;
            if same_refs_state(&before.id, &after.id) {
                return Ok(LogPage {
                    id: after.id,
                    commits: Vec::new(),
                    has_more: false,
                    next_cursor: None,
                    is_shallow,
                });
            }
            continue;
        }

        let skip = cursor.map_or(0, |c| c.skip);
        let raw_commits = run_log_query(worktree, &before.id, query, skip, limit + 1)?;
        let after = snapshot(root)?;
        if !same_refs_state(&before.id, &after.id) {
            if cursor.is_some() {
                return Err(Error::StaleSnapshot);
            }
            continue;
        }

        let decorations = build_ref_decorations(&after.id);
        let has_more = raw_commits.len() > limit;
        let commits: Vec<CommitSummary> = raw_commits
            .into_iter()
            .take(limit)
            .map(|mut commit| {
                commit.refs = decorations.get(&commit.oid).cloned().unwrap_or_default();
                commit
            })
            .collect();
        let next_cursor = if has_more {
            Some(LogCursor {
                id: after.id.clone(),
                query: query.clone(),
                skip: skip + commits.len(),
            })
        } else {
            None
        };
        return Ok(LogPage {
            id: after.id,
            commits,
            has_more,
            next_cursor,
            is_shallow,
        });
    }
    Err(Error::StaleSnapshot)
}

fn run_log_query(
    worktree: &Path,
    id: &RepositorySnapshotId,
    query: &LogQuery,
    skip: usize,
    max_count: usize,
) -> Result<Vec<CommitSummary>, Error> {
    let text_filter = query
        .text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Direct OID lookup when searching a hex prefix on page 1 (without regex).
    let mut oid_match: Option<CommitSummary> = None;
    if skip == 0
        && !query.regex
        && let Some(text) = text_filter
        && is_valid_hex_oid(text)
    {
        let rev = format!("{text}^{{commit}}");
        if let Ok((true, out)) = git(worktree, &["rev-parse", "--verify", &rev]) {
            let resolved = String::from_utf8_lossy(&out).trim().to_owned();
            if is_valid_hex_oid(&resolved) {
                if let Ok(mut found) = fetch_single_commit_summary(worktree, &resolved, query) {
                    oid_match = found.pop();
                }
            }
        }
    }

    let mut args: Vec<String> = vec![
        "log".to_owned(),
        "--topo-order".to_owned(),
        "--no-color".to_owned(),
        "-z".to_owned(),
        "--format=%H%x1f%h%x1f%P%x1f%s%x1f%an%x1f%ae%x1f%ct".to_owned(),
        format!("--max-count={max_count}"),
    ];
    if skip > 0 {
        args.push(format!("--skip={skip}"));
    }
    if let Some(text) = text_filter {
        if !query.case_sensitive {
            args.push("--regexp-ignore-case".to_owned());
        }
        if query.regex {
            args.push("--extended-regexp".to_owned());
        } else {
            args.push("--fixed-strings".to_owned());
        }
        args.push(format!("--grep={text}"));
    }
    if let Some(author) = query
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--regexp-ignore-case".to_owned());
        args.push("--fixed-strings".to_owned());
        args.push(format!("--author={author}"));
    }
    if let Some(since) = query.date.git_since_arg() {
        args.push(since.to_owned());
    }

    // Revision range — always validated or fixed flags so user input is never an option.
    match &query.scope {
        LogRefScope::All => {
            args.push("--branches".to_owned());
            args.push("--remotes".to_owned());
            args.push("--tags".to_owned());
            if matches!(id.head, Head::Detached { .. }) {
                args.push("HEAD".to_owned());
            }
        }
        LogRefScope::Head => {
            args.push("HEAD".to_owned());
        }
        LogRefScope::Ref(reference) => {
            if reference.starts_with('-') {
                return Err(Error::Git("invalid reference name".into()));
            }
            args.push(reference.clone());
        }
    }

    if let Some(path) = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--".to_owned());
        args.push(path.to_owned());
    }

    let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let (ok, bytes) = git_os(worktree, &os_args)?;
    if !ok {
        return Err(Error::Git("git log failed".into()));
    }
    let mut commits = parse_commit_summaries(&bytes)?;
    if let Some(direct) = oid_match
        && !commits.iter().any(|c| c.oid == direct.oid)
    {
        commits.insert(0, direct);
    }
    Ok(commits)
}

fn fetch_single_commit_summary(
    worktree: &Path,
    oid: &str,
    query: &LogQuery,
) -> Result<Vec<CommitSummary>, Error> {
    let mut args = vec![
        "log".to_owned(),
        "-n1".to_owned(),
        "--no-color".to_owned(),
        "-z".to_owned(),
        "--format=%H%x1f%h%x1f%P%x1f%s%x1f%an%x1f%ae%x1f%ct".to_owned(),
    ];
    if let Some(author) = query
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--regexp-ignore-case".to_owned());
        args.push("--fixed-strings".to_owned());
        args.push(format!("--author={author}"));
    }
    if let Some(since) = query.date.git_since_arg() {
        args.push(since.to_owned());
    }
    args.push(oid.to_owned());
    if let Some(path) = query
        .path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        args.push("--".to_owned());
        args.push(path.to_owned());
    }
    let os_args: Vec<&OsStr> = args.iter().map(OsStr::new).collect();
    let (ok, bytes) = git_os(worktree, &os_args)?;
    if !ok {
        return Ok(Vec::new());
    }
    parse_commit_summaries(&bytes)
}

fn parse_commit_summaries(bytes: &[u8]) -> Result<Vec<CommitSummary>, Error> {
    let mut commits = Vec::new();
    for record in bytes.split(|byte| *byte == 0) {
        if record.is_empty() {
            continue;
        }
        let text = String::from_utf8_lossy(record);
        let fields: Vec<&str> = text.split('\x1f').collect();
        if fields.len() != 7 {
            return Err(Error::Git("malformed git log record".into()));
        }
        let parents = fields[2]
            .split_whitespace()
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let timestamp = fields[6].trim().parse::<i64>().unwrap_or(0);
        commits.push(CommitSummary {
            oid: fields[0].trim().to_owned(),
            short_oid: fields[1].trim().to_owned(),
            parents,
            subject: fields[3].to_owned(),
            author_name: fields[4].to_owned(),
            author_email: fields[5].to_owned(),
            committer_timestamp: timestamp,
            refs: Vec::new(),
        });
    }
    Ok(commits)
}

/// On-demand full commit metadata and changed file list for one commit.
pub fn commit_details(root: impl AsRef<Path>, oid: &str) -> Result<CommitDetails, Error> {
    if !is_valid_hex_oid(oid) {
        return Err(Error::Git("invalid commit oid".into()));
    }
    let snap = snapshot(root.as_ref())?;
    let worktree = snap.id.identity.worktree.as_path();
    let (ok, meta_bytes) = git(
        worktree,
        &[
            "show",
            "-s",
            "--no-color",
            "--format=%H%x1f%h%x1f%P%x1f%s%x1f%b%x1f%an%x1f%ae%x1f%at%x1f%cn%x1f%ct",
            oid,
        ],
    )?;
    if !ok {
        return Err(Error::Git("failed to read commit details".into()));
    }
    let meta = String::from_utf8_lossy(&meta_bytes);
    let fields: Vec<&str> = meta.split('\x1f').collect();
    if fields.len() != 10 {
        return Err(Error::Git("malformed commit details".into()));
    }
    let full_oid = fields[0].trim().to_owned();
    let short_oid = fields[1].trim().to_owned();
    let parents: Vec<String> = fields[2].split_whitespace().map(str::to_owned).collect();
    let subject = fields[3].trim_end_matches(['\r', '\n']).to_owned();
    let body = fields[4].trim().to_owned();
    let author_name = fields[5].to_owned();
    let author_email = fields[6].to_owned();
    let author_timestamp = fields[7].trim().parse::<i64>().unwrap_or(0);
    let committer_name = fields[8].to_owned();
    let committer_timestamp = fields[9].trim().parse::<i64>().unwrap_or(0);

    let changed_files =
        read_commit_changed_files(worktree, &full_oid, parents.first().map(String::as_str))?;
    Ok(CommitDetails {
        id: snap.id,
        oid: full_oid,
        short_oid,
        parents,
        subject,
        body,
        author_name,
        author_email,
        author_timestamp,
        committer_name,
        committer_timestamp,
        changed_files,
    })
}

fn read_commit_changed_files(
    worktree: &Path,
    oid: &str,
    first_parent: Option<&str>,
) -> Result<Vec<CommitFileChange>, Error> {
    let base = match first_parent {
        Some(parent) => parent.to_owned(),
        None => empty_tree(worktree)?,
    };
    let (ok, bytes) = git(
        worktree,
        &[
            "diff-tree",
            "--no-commit-id",
            "--name-status",
            "-r",
            "-M",
            "-C",
            "-z",
            &base,
            oid,
        ],
    )?;
    if !ok {
        return Err(Error::Git("failed to read commit changed files".into()));
    }
    parse_name_status_z(&bytes)
}

fn parse_name_status_z(bytes: &[u8]) -> Result<Vec<CommitFileChange>, Error> {
    let tokens: Vec<&[u8]> = bytes.split(|b| *b == 0).collect();
    let mut files = Vec::new();
    let mut idx = 0;
    while idx < tokens.len() {
        let status = tokens[idx];
        idx += 1;
        if status.is_empty() {
            continue;
        }
        let kind = match status[0] {
            b'A' => ChangeKind::Added,
            b'M' => ChangeKind::Modified,
            b'D' => ChangeKind::Deleted,
            b'R' => ChangeKind::Renamed,
            b'C' => ChangeKind::Copied,
            b'T' => ChangeKind::TypeChanged,
            b'U' => ChangeKind::Conflict,
            _ => ChangeKind::Other,
        };
        if matches!(status[0], b'R' | b'C') {
            let Some(orig_raw) = tokens.get(idx) else {
                break;
            };
            let Some(path_raw) = tokens.get(idx + 1) else {
                break;
            };
            idx += 2;
            files.push(CommitFileChange {
                path: os_path(path_raw)?,
                orig_path: Some(os_path(orig_raw)?),
                change: kind,
            });
        } else {
            let Some(path_raw) = tokens.get(idx) else {
                break;
            };
            idx += 1;
            files.push(CommitFileChange {
                path: os_path(path_raw)?,
                orig_path: None,
                change: kind,
            });
        }
    }
    Ok(files)
}

/// Return branch names (local and remote) whose history contains `oid`.
pub fn commit_branches(root: impl AsRef<Path>, oid: &str) -> Result<Vec<String>, Error> {
    if !is_valid_hex_oid(oid) {
        return Err(Error::Git("invalid commit oid".into()));
    }
    let snap = snapshot(root.as_ref())?;
    let worktree = snap.id.identity.worktree.as_path();
    let (ok, bytes) = git(
        worktree,
        &[
            "for-each-ref",
            "--contains",
            oid,
            "--format=%(refname:short)",
            "refs/heads",
            "refs/remotes",
        ],
    )?;
    if !ok {
        return Err(Error::Git("failed to list containing branches".into()));
    }
    let mut branches = String::from_utf8_lossy(&bytes)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.ends_with("/HEAD"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    branches.sort();
    branches.dedup();
    Ok(branches)
}

/// Read the diff of a single file in a historical commit against its parent (or empty tree for root).
pub fn commit_file_diff(
    root: impl AsRef<Path>,
    oid: &str,
    parent_oid: Option<&str>,
    path: impl AsRef<Path>,
    orig_path: Option<&Path>,
) -> Result<DiffSnapshot, Error> {
    if !is_valid_hex_oid(oid) {
        return Err(Error::Git("invalid commit oid".into()));
    }
    if let Some(parent) = parent_oid
        && !is_valid_hex_oid(parent)
    {
        return Err(Error::Git("invalid parent oid".into()));
    }
    let snap = snapshot(root.as_ref())?;
    let worktree = snap.id.identity.worktree.as_path();
    let base = match parent_oid {
        Some(parent) => parent.to_owned(),
        None => empty_tree(worktree)?,
    };
    let path = path.as_ref();
    let mut args = vec![
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    if orig_path.is_some() {
        args.extend(["--find-renames", "--find-copies"]);
    } else {
        args.push("--no-renames");
    }
    args.extend([
        "--no-relative",
        "--ignore-submodules=none",
        "--unified=3",
        base.as_str(),
        oid,
    ]);
    let paths: Vec<&Path> = match orig_path {
        Some(orig) if orig != path => vec![orig, path],
        _ => vec![path],
    };
    let result = match run_git_paths(worktree, &args, &paths) {
        Ok((true, bytes)) if bytes.is_empty() => crate::Diff::Empty,
        Ok((true, bytes)) => parse_diff(&bytes)?,
        Ok((false, _)) => return Err(Error::Git("git diff failed".into())),
        Err(Error::OutputLimit) => crate::Diff::Unavailable {
            reason: "Diff 输出超过服务上限，无法显示".to_owned(),
        },
        Err(error) => return Err(error),
    };
    Ok(DiffSnapshot {
        id: snap.id,
        path: path.to_path_buf(),
        orig_path: orig_path.map(Path::to_path_buf),
        base: DiffBase::HeadToWorktree,
        result,
    })
}

/// Compute topological commit graph lanes, colors and curved branch/merge edges.
///
/// Pure and deterministic: appending a new page to `commits` never changes the lanes
/// already assigned to earlier commits.
pub fn compute_commit_graph(commits: &[CommitSummary]) -> Vec<GraphRow> {
    let mut active: Vec<Option<(String, usize)>> = Vec::new();
    let mut next_color: usize = 0;
    let mut rows = Vec::with_capacity(commits.len());

    let alloc_slot = |active: &mut Vec<Option<(String, usize)>>| -> usize {
        if let Some(pos) = active.iter().position(Option::is_none) {
            pos
        } else {
            active.push(None);
            active.len() - 1
        }
    };

    for commit in commits {
        let matching: Vec<(usize, usize)> = active
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                slot.as_ref()
                    .and_then(|(oid, col)| (oid == &commit.oid).then_some((idx, *col)))
            })
            .collect();

        let (lane, color) = if let Some(&(first_lane, first_color)) = matching.first() {
            (first_lane, first_color)
        } else {
            let slot = alloc_slot(&mut active);
            let col = next_color;
            next_color = next_color.wrapping_add(1);
            active[slot] = Some((commit.oid.clone(), col));
            (slot, col)
        };

        // Any duplicate lanes also pointing to this commit converge into `lane`.
        let mut incoming_merges = Vec::new();
        for &(dup_lane, dup_color) in matching.iter().skip(1) {
            incoming_merges.push(GraphEdge {
                from_lane: dup_lane,
                to_lane: lane,
                color: dup_color,
            });
            active[dup_lane] = None;
        }

        // Passing lanes are all other occupied lanes unaffected by this commit.
        let passing_lanes: Vec<(usize, usize)> = active
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| {
                if idx == lane {
                    return None;
                }
                slot.as_ref().map(|(_, col)| (idx, *col))
            })
            .collect();

        // Route outgoing edges to parents.
        let mut outgoing_edges = Vec::new();
        if commit.parents.is_empty() {
            active[lane] = None;
        } else {
            let first_parent = &commit.parents[0];
            if let Some((existing_lane, existing_color)) =
                active.iter().enumerate().find_map(|(idx, slot)| {
                    if idx == lane {
                        return None;
                    }
                    slot.as_ref()
                        .and_then(|(oid, col)| (oid == first_parent).then_some((idx, *col)))
                })
            {
                outgoing_edges.push(GraphEdge {
                    from_lane: lane,
                    to_lane: existing_lane,
                    color: existing_color,
                });
                active[lane] = None;
            } else {
                active[lane] = Some((first_parent.clone(), color));
                outgoing_edges.push(GraphEdge {
                    from_lane: lane,
                    to_lane: lane,
                    color,
                });
            }

            for parent in commit.parents.iter().skip(1) {
                if let Some((existing_lane, existing_color)) =
                    active.iter().enumerate().find_map(|(idx, slot)| {
                        slot.as_ref()
                            .and_then(|(oid, col)| (oid == parent).then_some((idx, *col)))
                    })
                {
                    outgoing_edges.push(GraphEdge {
                        from_lane: lane,
                        to_lane: existing_lane,
                        color: existing_color,
                    });
                } else {
                    let target = alloc_slot(&mut active);
                    let edge_color = next_color;
                    next_color = next_color.wrapping_add(1);
                    active[target] = Some((parent.clone(), edge_color));
                    outgoing_edges.push(GraphEdge {
                        from_lane: lane,
                        to_lane: target,
                        color: edge_color,
                    });
                }
            }
        }

        let max_lanes = active
            .len()
            .max(lane + 1)
            .max(
                incoming_merges
                    .iter()
                    .map(|e| e.from_lane.max(e.to_lane) + 1)
                    .max()
                    .unwrap_or(0),
            )
            .max(
                outgoing_edges
                    .iter()
                    .map(|e| e.from_lane.max(e.to_lane) + 1)
                    .max()
                    .unwrap_or(0),
            );

        while matches!(active.last(), Some(None)) {
            active.pop();
        }

        rows.push(GraphRow {
            lane,
            color,
            max_lanes,
            passing_lanes,
            incoming_merges,
            outgoing_edges,
        });
    }

    rows
}
