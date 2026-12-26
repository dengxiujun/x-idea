//! Read-only text diffs between HEAD, the index and the worktree.
//!
//! Every diff declares its baseline explicitly and never rewrites the index or the
//! worktree. Binary content, submodules, conflicts and directories are reported as
//! structured results instead of forged text.
use crate::{
    Error, Head, RETRIES, RepositorySnapshotId, git_os, os_path, same_metadata, snapshot,
    symlink_fingerprint, worktree_file_fingerprint,
};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
};

/// Explicit baseline for a diff request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffBase {
    /// HEAD to index: what an external `git add` staged.
    HeadToIndex,
    /// Index to worktree: unstaged worktree content.
    IndexToWorktree,
    /// HEAD to worktree: the complete change of a path.
    HeadToWorktree,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiffLineKind {
    Context,
    Added,
    Removed,
    /// Informational line that is not file content, e.g. the missing newline marker.
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old_line: Option<u32>,
    pub new_line: Option<u32>,
    /// Display text without the trailing `\n`; a CRLF line keeps its `\r`.
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffHunk {
    /// Stable identity derived from the hunk position and line counts.
    pub id: String,
    pub old_start: u32,
    pub new_start: u32,
    pub old_lines: u32,
    pub new_lines: u32,
    pub lines: Vec<DiffLine>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Diff {
    Text {
        hunks: Vec<DiffHunk>,
        truncated: bool,
    },
    Binary,
    Submodule,
    Unavailable {
        reason: String,
    },
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffSnapshot {
    pub id: RepositorySnapshotId,
    /// The requested path, relative to the worktree root.
    pub path: PathBuf,
    /// Original path for a renamed or copied entry, relative to the worktree root.
    pub orig_path: Option<PathBuf>,
    pub base: DiffBase,
    pub result: Diff,
}

/// Matches the index gitlink mode used by submodules.
const GITLINK_MODE: &str = "160000";
/// Size cap for text synthesized from an untracked worktree file.
const SYNTHESIZED_LIMIT: usize = 1024 * 1024;

/// Read the diff of one path for an explicit baseline.
///
/// The request only publishes a result when the repository metadata and the content of
/// the requested path are unchanged across the read. Nothing outside that path is claimed.
pub fn diff(
    root: impl AsRef<Path>,
    base: DiffBase,
    path: impl AsRef<Path>,
) -> Result<DiffSnapshot, Error> {
    diff_paths(root.as_ref(), base, path.as_ref(), None)
}

/// Read the diff of a renamed or copied path, covering both its current and original path.
pub fn diff_with_original(
    root: impl AsRef<Path>,
    base: DiffBase,
    path: impl AsRef<Path>,
    original: impl AsRef<Path>,
) -> Result<DiffSnapshot, Error> {
    diff_paths(root.as_ref(), base, path.as_ref(), Some(original.as_ref()))
}

fn diff_paths(
    root: &Path,
    base: DiffBase,
    path: &Path,
    original: Option<&Path>,
) -> Result<DiffSnapshot, Error> {
    for _ in 0..RETRIES {
        let before = snapshot(root)?;
        let worktree = before.id.identity.worktree.as_path();
        let target = worktree.join(path);
        let original_target = original.map(|original| worktree.join(original));
        let before_content = (
            worktree_fingerprint(&target)?,
            original_target
                .as_deref()
                .map(worktree_fingerprint)
                .transpose()?,
        );
        let result = read_diff(worktree, &before.id.head, base, path, original)?;
        let after_content = (
            worktree_fingerprint(&target)?,
            original_target
                .as_deref()
                .map(worktree_fingerprint)
                .transpose()?,
        );
        let after = snapshot(root)?;
        if before_content == after_content && same_metadata(&before.id, &after.id) {
            return Ok(DiffSnapshot {
                id: after.id,
                path: path.to_path_buf(),
                orig_path: original.map(Path::to_path_buf),
                base,
                result,
            });
        }
    }
    Err(Error::StaleSnapshot)
}

fn worktree_fingerprint(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.file_type().is_symlink() => symlink_fingerprint(path),
        Ok(metadata) if metadata.is_dir() => Ok(None),
        Ok(_) => worktree_file_fingerprint(path),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

/// Run Git with `--literal-pathspecs` and the path after `--`, so a path is never
/// interpreted as an option or as pathspec magic.
pub(crate) fn run_git_paths(
    worktree: &Path,
    args: &[&str],
    paths: &[&Path],
) -> Result<(bool, Vec<u8>), Error> {
    let mut full = Vec::with_capacity(args.len() + 3 + paths.len());
    full.push(OsStr::new("--literal-pathspecs"));
    full.extend(args.iter().map(|arg| OsStr::new(*arg)));
    full.push(OsStr::new("--"));
    full.extend(paths.iter().map(|path| path.as_os_str()));
    git_os(worktree, &full)
}

fn run_git_path(worktree: &Path, args: &[&str], path: &Path) -> Result<(bool, Vec<u8>), Error> {
    run_git_paths(worktree, args, &[path])
}

fn read_diff(
    worktree: &Path,
    head: &Head,
    base: DiffBase,
    path: &Path,
    original: Option<&Path>,
) -> Result<Diff, Error> {
    let paths = match original {
        Some(original) if original != path => vec![original, path],
        _ => vec![path],
    };
    if has_unmerged_entries(worktree, &paths)? {
        return Ok(Diff::Unavailable {
            reason: "路径存在未解决的冲突，不显示合并 Diff".to_owned(),
        });
    }
    let target = worktree.join(path);
    let metadata = match fs::symlink_metadata(&target) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error.into()),
    };
    if is_submodule(worktree, head, base, path, metadata.as_ref())? {
        return Ok(Diff::Submodule);
    }
    if metadata.as_ref().is_some_and(fs::Metadata::is_dir) {
        let tracked = !index_modes(worktree, path)?.is_empty();
        return Ok(Diff::Unavailable {
            reason: if tracked {
                "路径是目录，请选择具体文件查看 Diff".to_owned()
            } else {
                "未跟踪目录不展开，请选择具体文件查看 Diff".to_owned()
            },
        });
    }
    let tree = match base {
        DiffBase::IndexToWorktree => None,
        DiffBase::HeadToIndex | DiffBase::HeadToWorktree => Some(base_tree(worktree, head)?),
    };
    let bytes = match git_diff(worktree, base, tree.as_deref(), path, original) {
        Ok((true, bytes)) => bytes,
        Ok((false, _)) => return Err(Error::Git("git diff failed".into())),
        Err(Error::OutputLimit) => {
            return Ok(Diff::Unavailable {
                reason: "Diff 输出超过服务上限，无法显示".to_owned(),
            });
        }
        Err(error) => return Err(error),
    };
    if bytes.is_empty() {
        // Untracked content is not part of any Git diff; synthesize it from the
        // worktree file so the snapshot still shows a genuine baseline of empty content.
        if base == DiffBase::HeadToWorktree
            && metadata.is_some()
            && !is_tracked(worktree, head, path)?
        {
            return synthesize_untracked(&target);
        }
        return Ok(Diff::Empty);
    }
    parse_diff(&bytes)
}

fn base_tree(worktree: &Path, head: &Head) -> Result<String, Error> {
    match head {
        Head::Unborn { .. } => empty_tree(worktree),
        Head::Attached { .. } | Head::Detached { .. } => Ok("HEAD".to_owned()),
    }
}

/// Object id of the empty tree. `hash-object` without `-w` never writes an object.
pub(crate) fn empty_tree(worktree: &Path) -> Result<String, Error> {
    let (ok, bytes) = git_os(
        worktree,
        &[
            OsStr::new("hash-object"),
            OsStr::new("-t"),
            OsStr::new("tree"),
            OsStr::new("--stdin"),
        ],
    )?;
    if !ok {
        return Err(Error::Git("cannot compute the empty tree".into()));
    }
    let object = String::from_utf8(bytes).map_err(|_| Error::Git("invalid object id".into()))?;
    let object = object.trim().to_owned();
    if object.is_empty() {
        return Err(Error::Git("missing empty tree object id".into()));
    }
    Ok(object)
}

fn git_diff(
    worktree: &Path,
    base: DiffBase,
    tree: Option<&str>,
    path: &Path,
    original: Option<&Path>,
) -> Result<(bool, Vec<u8>), Error> {
    let mut args = vec![
        "-c",
        "diff.suppressBlankEmpty=false",
        "diff",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
    ];
    if original.is_some() {
        args.extend(["--find-renames", "--find-copies"]);
    } else {
        args.push("--no-renames");
    }
    args.extend(["--no-relative", "--ignore-submodules=none", "--unified=3"]);
    match (base, tree) {
        (DiffBase::IndexToWorktree, _) => {}
        (DiffBase::HeadToIndex, Some(tree)) => {
            args.push("--cached");
            args.push(tree);
        }
        (DiffBase::HeadToWorktree, Some(tree)) => args.push(tree),
        (_, None) => return Err(Error::Git("missing diff baseline".into())),
    }
    match original {
        Some(original) if original != path => run_git_paths(worktree, &args, &[original, path]),
        _ => run_git_path(worktree, &args, path),
    }
}

fn has_unmerged_entries(worktree: &Path, paths: &[&Path]) -> Result<bool, Error> {
    let (ok, bytes) = run_git_paths(worktree, &["ls-files", "--unmerged", "-z"], paths)?;
    if !ok {
        return Err(Error::Git("cannot read index stages".into()));
    }
    Ok(!bytes.is_empty())
}

fn is_submodule(
    worktree: &Path,
    head: &Head,
    base: DiffBase,
    path: &Path,
    metadata: Option<&fs::Metadata>,
) -> Result<bool, Error> {
    if metadata.is_some_and(fs::Metadata::is_dir)
        && fs::symlink_metadata(worktree.join(path).join(".git")).is_ok()
    {
        return Ok(true);
    }
    if index_modes(worktree, path)?
        .iter()
        .any(|mode| mode == GITLINK_MODE)
    {
        return Ok(true);
    }
    if base != DiffBase::IndexToWorktree
        && !matches!(head, Head::Unborn { .. })
        && tree_modes(worktree, path)?
            .iter()
            .any(|mode| mode == GITLINK_MODE)
    {
        return Ok(true);
    }
    Ok(false)
}

fn is_tracked(worktree: &Path, head: &Head, path: &Path) -> Result<bool, Error> {
    if !index_modes(worktree, path)?.is_empty() {
        return Ok(true);
    }
    if !matches!(head, Head::Unborn { .. }) && !tree_modes(worktree, path)?.is_empty() {
        return Ok(true);
    }
    Ok(false)
}

/// File modes recorded in the index for the exact path.
fn index_modes(worktree: &Path, path: &Path) -> Result<Vec<String>, Error> {
    let (ok, bytes) = run_git_path(worktree, &["ls-files", "--stage", "-z"], path)?;
    if !ok {
        return Err(Error::Git("cannot read index entries".into()));
    }
    parse_mode_records(&bytes, path)
}

/// File modes recorded in the HEAD tree for the exact path.
fn tree_modes(worktree: &Path, path: &Path) -> Result<Vec<String>, Error> {
    let (ok, bytes) = run_git_path(worktree, &["ls-tree", "-z", "HEAD"], path)?;
    if !ok {
        return Err(Error::Git("cannot read HEAD tree entries".into()));
    }
    parse_mode_records(&bytes, path)
}

/// Parse `ls-files --stage -z` and `ls-tree -z` records, keeping exact path matches only.
fn parse_mode_records(bytes: &[u8], path: &Path) -> Result<Vec<String>, Error> {
    let mut modes = Vec::new();
    for record in bytes
        .split(|byte| *byte == 0)
        .filter(|record| !record.is_empty())
    {
        let Some(tab) = record.iter().position(|byte| *byte == b'\t') else {
            continue;
        };
        let header = &record[..tab];
        if os_path(&record[tab + 1..])? != path {
            continue;
        }
        let mode = match header.iter().position(|byte| *byte == b' ') {
            Some(end) => &header[..end],
            None => header,
        };
        modes.push(String::from_utf8_lossy(mode).into_owned());
    }
    Ok(modes)
}

/// A text diff of an untracked path against empty content.
fn synthesize_untracked(target: &Path) -> Result<Diff, Error> {
    let metadata = match fs::symlink_metadata(target) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Diff::Empty),
        Err(error) => return Err(error.into()),
    };
    if metadata.file_type().is_symlink() {
        // Git stores a symlink blob as the link target itself, never as the target's content.
        let target_path = fs::read_link(target)?;
        return synthesize_text(target_path.as_os_str().as_encoded_bytes(), false);
    }
    use io::Read;
    let mut file = match fs::File::open(target) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Diff::Empty),
        Err(error) => return Err(error.into()),
    };
    let mut bytes = Vec::new();
    file.by_ref()
        .take(SYNTHESIZED_LIMIT as u64 + 1)
        .read_to_end(&mut bytes)?;
    let truncated = bytes.len() > SYNTHESIZED_LIMIT;
    if truncated {
        bytes.truncate(SYNTHESIZED_LIMIT);
        if let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') {
            bytes.truncate(end + 1);
        }
    }
    synthesize_text(&bytes, truncated)
}

fn synthesize_text(bytes: &[u8], truncated: bool) -> Result<Diff, Error> {
    if bytes.is_empty() {
        return Ok(Diff::Empty);
    }
    let Ok(text) = std::str::from_utf8(bytes) else {
        return Ok(Diff::Binary);
    };
    if bytes.contains(&0) {
        return Ok(Diff::Binary);
    }
    let mut lines = Vec::new();
    let mut new_line = 1u32;
    let mut rest = text;
    let mut unterminated = false;
    while !rest.is_empty() {
        match rest.find('\n') {
            Some(end) => {
                lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_line),
                    text: rest[..end].to_owned(),
                });
                new_line = new_line.saturating_add(1);
                rest = &rest[end + 1..];
            }
            None => {
                lines.push(DiffLine {
                    kind: DiffLineKind::Added,
                    old_line: None,
                    new_line: Some(new_line),
                    text: rest.to_owned(),
                });
                new_line = new_line.saturating_add(1);
                rest = "";
                unterminated = true;
            }
        }
    }
    if unterminated && !truncated {
        lines.push(DiffLine {
            kind: DiffLineKind::Meta,
            old_line: None,
            new_line: None,
            text: "\\ No newline at end of file".to_owned(),
        });
    }
    let new_lines = lines
        .iter()
        .filter(|line| line.kind == DiffLineKind::Added)
        .count() as u32;
    Ok(Diff::Text {
        hunks: vec![DiffHunk {
            id: hunk_id(0, 0, 1, new_lines),
            old_start: 0,
            new_start: 1,
            old_lines: 0,
            new_lines,
            lines,
        }],
        truncated,
    })
}

fn hunk_id(old_start: u32, old_lines: u32, new_start: u32, new_lines: u32) -> String {
    format!("hunk:{old_start},{old_lines},{new_start},{new_lines}")
}

/// Parse a `@@ -a,b +c,d @@` header into start and count pairs.
fn parse_hunk_header(line: &[u8]) -> Option<(u32, u32, u32, u32)> {
    let mut parts = line.split(|byte| *byte == b' ');
    if parts.next()? != b"@@" {
        return None;
    }
    let old = parts.next()?.strip_prefix(b"-")?;
    let new = parts.next()?.strip_prefix(b"+")?;
    if parts.next()? != b"@@" {
        return None;
    }
    let (old_start, old_lines) = parse_range(old)?;
    let (new_start, new_lines) = parse_range(new)?;
    Some((old_start, old_lines, new_start, new_lines))
}

fn parse_range(bytes: &[u8]) -> Option<(u32, u32)> {
    let text = std::str::from_utf8(bytes).ok()?;
    match text.split_once(',') {
        Some((start, count)) => Some((start.parse().ok()?, count.parse().ok()?)),
        None => Some((text.parse().ok()?, 1)),
    }
}

pub(crate) fn parse_diff(bytes: &[u8]) -> Result<Diff, Error> {
    let mut hunks: Vec<DiffHunk> = Vec::new();
    let mut current: Option<DiffHunk> = None;
    let mut old_line = 0u32;
    let mut new_line = 0u32;
    let mut binary = false;
    let mut unmerged = false;
    let mut non_text = false;
    let mut rename_seen = false;
    let mut copy_seen = false;

    for line in bytes.split(|byte| *byte == b'\n') {
        if line.starts_with(b"@@ ")
            && let Some((old_start, old_lines, new_start, new_lines)) = parse_hunk_header(line)
        {
            if let Some(hunk) = current.take() {
                hunks.push(hunk);
            }
            current = Some(DiffHunk {
                id: hunk_id(old_start, old_lines, new_start, new_lines),
                old_start,
                new_start,
                old_lines,
                new_lines,
                lines: Vec::new(),
            });
            old_line = old_start;
            new_line = new_start;
            continue;
        }
        let Some(hunk) = current.as_mut() else {
            if (line.starts_with(b"Binary files ") && line.ends_with(b" differ"))
                || line == b"GIT binary patch"
            {
                binary = true;
            } else if line.starts_with(b"* Unmerged path ") {
                unmerged = true;
            } else if line.starts_with(b"rename from ") || line.starts_with(b"rename to ") {
                rename_seen = true;
            } else if line.starts_with(b"copy from ") || line.starts_with(b"copy to ") {
                copy_seen = true;
            }
            continue;
        };
        let (kind, text) = match line.first() {
            Some(b' ') => (DiffLineKind::Context, &line[1..]),
            Some(b'+') => (DiffLineKind::Added, &line[1..]),
            Some(b'-') => (DiffLineKind::Removed, &line[1..]),
            Some(b'\\') => (DiffLineKind::Meta, line),
            // Anything else ends the hunk; it is a header of another section.
            _ => {
                hunks.push(current.take().expect("hunk in progress"));
                continue;
            }
        };
        let Ok(text) = std::str::from_utf8(text) else {
            non_text = true;
            break;
        };
        let (old_number, new_number) = match kind {
            DiffLineKind::Context => {
                let numbers = (Some(old_line), Some(new_line));
                old_line = old_line.saturating_add(1);
                new_line = new_line.saturating_add(1);
                numbers
            }
            DiffLineKind::Removed => {
                let numbers = (Some(old_line), None);
                old_line = old_line.saturating_add(1);
                numbers
            }
            DiffLineKind::Added => {
                let numbers = (None, Some(new_line));
                new_line = new_line.saturating_add(1);
                numbers
            }
            DiffLineKind::Meta => (None, None),
        };
        hunk.lines.push(DiffLine {
            kind,
            old_line: old_number,
            new_line: new_number,
            text: text.to_owned(),
        });
    }
    if let Some(hunk) = current.take() {
        hunks.push(hunk);
    }
    if binary || non_text {
        return Ok(Diff::Binary);
    }
    if unmerged {
        return Ok(Diff::Unavailable {
            reason: "路径存在未解决的冲突，不显示合并 Diff".to_owned(),
        });
    }
    if hunks.is_empty() {
        let reason = if rename_seen {
            "仅重命名或元数据变化，无文本差异"
        } else if copy_seen {
            "仅复制或元数据变化，无文本差异"
        } else {
            "Diff 中没有可显示的文本行，可能只有文件模式等元数据变化"
        };
        return Ok(Diff::Unavailable {
            reason: reason.to_owned(),
        });
    }
    Ok(Diff::Text {
        hunks,
        truncated: false,
    })
}
