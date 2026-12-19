//! Read-only Local Changes status built from `git status --porcelain=v2 -z`.
//!
//! Grouping is by real Git state only; no change list ownership is implied.
//! Nothing is written to the index or the worktree.
use crate::{
    Error, RETRIES, RepositorySnapshotId, git, os_path, same_metadata, snapshot,
    symlink_fingerprint, worktree_file_fingerprint,
};
use std::{
    fs, io,
    path::{Path, PathBuf},
};

/// Temporary Local Changes grouping by real Git state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StatusGroup {
    /// Index to worktree differences (unstaged).
    Worktree,
    /// HEAD to index differences staged outside X IDEA.
    ExternallyStaged,
    /// Paths Git does not track yet; directories are not expanded.
    Untracked,
    /// Unmerged entries with staged conflict information.
    Conflict,
}

/// Change classification for one entry, taken from the porcelain letters.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
    TypeChanged,
    Conflict,
    Other,
}

/// One grouped change. A path with staged and unstaged content yields two entries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    /// Path relative to the worktree root, as Git reports it.
    pub path: PathBuf,
    /// Original path of a staged rename or copy.
    pub orig_path: Option<PathBuf>,
    pub group: StatusGroup,
    pub change: ChangeKind,
    pub is_submodule: bool,
}

/// Status bound to a validated repository metadata snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusSnapshot {
    pub id: RepositorySnapshotId,
    pub entries: Vec<StatusEntry>,
}

/// Read the local changes of the worktree containing `root`.
///
/// The result is only published when two status reads, the content fingerprints of
/// every reported path and the repository metadata read before and after all match.
pub fn status(root: impl AsRef<Path>) -> Result<StatusSnapshot, Error> {
    let root = root.as_ref();
    for _ in 0..RETRIES {
        let before = snapshot(root)?;
        let worktree = before.id.identity.worktree.as_path();
        let first = read_entries(worktree)?;
        let first_content = content_fingerprints(worktree, &first)?;
        let second = read_entries(worktree)?;
        let second_content = content_fingerprints(worktree, &second)?;
        let after = snapshot(root)?;
        if first == second
            && first_content == second_content
            && same_metadata(&before.id, &after.id)
        {
            return Ok(StatusSnapshot {
                id: after.id,
                entries: second,
            });
        }
    }
    Err(Error::StaleSnapshot)
}

fn read_entries(worktree: &Path) -> Result<Vec<StatusEntry>, Error> {
    let (ok, bytes) = git(
        worktree,
        &[
            "status",
            "--porcelain=v2",
            "-z",
            "--untracked-files=normal",
            "--find-renames",
            "--ignore-submodules=none",
        ],
    )?;
    if !ok {
        return Err(Error::Git("git status failed".into()));
    }
    parse_entries(&bytes)
}

/// Split a NUL-terminated record into `count` space separated fields plus the path remainder.
fn split_fields(token: &[u8], count: usize) -> Option<(Vec<&[u8]>, &[u8])> {
    let mut fields = Vec::with_capacity(count);
    let mut rest = token;
    for _ in 0..count {
        let end = rest.iter().position(|byte| *byte == b' ')?;
        fields.push(&rest[..end]);
        rest = &rest[end + 1..];
    }
    Some((fields, rest))
}

fn kind_for(letter: u8) -> ChangeKind {
    match letter {
        b'A' => ChangeKind::Added,
        b'M' => ChangeKind::Modified,
        b'D' => ChangeKind::Deleted,
        b'R' => ChangeKind::Renamed,
        b'C' => ChangeKind::Copied,
        b'T' => ChangeKind::TypeChanged,
        b'U' => ChangeKind::Conflict,
        _ => ChangeKind::Other,
    }
}

fn is_submodule_field(field: &[u8]) -> bool {
    field.first() == Some(&b'S')
}

fn push_staged_and_unstaged(
    entries: &mut Vec<StatusEntry>,
    path: &Path,
    orig: Option<&Path>,
    xy: &[u8],
    sub: &[u8],
) -> Result<(), Error> {
    let [staged, unstaged] = *xy else {
        return Err(Error::Git("malformed status entry".into()));
    };
    let is_submodule = is_submodule_field(sub);
    if staged != b'.' {
        entries.push(StatusEntry {
            path: path.to_path_buf(),
            orig_path: match staged {
                b'R' | b'C' => Some(
                    orig.ok_or_else(|| Error::Git("missing original path".into()))?
                        .to_path_buf(),
                ),
                _ => None,
            },
            group: StatusGroup::ExternallyStaged,
            change: kind_for(staged),
            is_submodule,
        });
    }
    if unstaged != b'.' {
        entries.push(StatusEntry {
            path: path.to_path_buf(),
            orig_path: match unstaged {
                b'R' | b'C' => orig.map(Path::to_path_buf),
                _ => None,
            },
            group: StatusGroup::Worktree,
            change: kind_for(unstaged),
            is_submodule,
        });
    }
    Ok(())
}

fn parse_entries(bytes: &[u8]) -> Result<Vec<StatusEntry>, Error> {
    let mut entries = Vec::new();
    // `-z` terminates every record with NUL; a rename/copy record is followed by the
    // original path as its own NUL-terminated token.
    let tokens: Vec<&[u8]> = bytes.split(|byte| *byte == 0).collect();
    let mut index = 0;
    while index < tokens.len() {
        let token = tokens[index];
        index += 1;
        if token.is_empty() {
            continue;
        }
        match token[0] {
            // 1 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <path>
            b'1' => {
                let (fields, path) = split_fields(token, 8)
                    .ok_or_else(|| Error::Git("malformed status record".into()))?;
                let path = os_path(path)?;
                push_staged_and_unstaged(&mut entries, &path, None, fields[1], fields[2])?;
            }
            // 2 <XY> <sub> <mH> <mI> <mW> <hH> <hI> <X><score> <path>\0<origPath>
            b'2' => {
                let (fields, path) = split_fields(token, 9)
                    .ok_or_else(|| Error::Git("malformed status record".into()))?;
                let orig = tokens
                    .get(index)
                    .ok_or_else(|| Error::Git("missing original path".into()))?;
                index += 1;
                let path = os_path(path)?;
                let orig = os_path(orig)?;
                push_staged_and_unstaged(&mut entries, &path, Some(&orig), fields[1], fields[2])?;
            }
            // u <XY> <sub> <m1> <m2> <m3> <mW> <h1> <h2> <h3> <path>
            b'u' => {
                let (fields, path) = split_fields(token, 10)
                    .ok_or_else(|| Error::Git("malformed status record".into()))?;
                entries.push(StatusEntry {
                    path: os_path(path)?,
                    orig_path: None,
                    group: StatusGroup::Conflict,
                    change: ChangeKind::Conflict,
                    is_submodule: is_submodule_field(fields[2]),
                });
            }
            // ? <path>
            b'?' => {
                let (_, path) = split_fields(token, 1)
                    .ok_or_else(|| Error::Git("malformed status record".into()))?;
                entries.push(StatusEntry {
                    path: os_path(path)?,
                    orig_path: None,
                    group: StatusGroup::Untracked,
                    change: ChangeKind::Added,
                    is_submodule: false,
                });
            }
            // Ignored paths are never requested, but tolerate them if configured elsewhere.
            b'!' => {}
            _ => return Err(Error::Git("unexpected status record".into())),
        }
    }
    Ok(entries)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorktreeContent {
    Missing,
    Directory,
    File([u8; 32]),
}

/// Content version of one worktree path. Directories are not hashed: a status read
/// must not walk the whole project.
fn worktree_content(path: &Path) -> Result<WorktreeContent, Error> {
    match fs::symlink_metadata(path) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(WorktreeContent::Missing),
        Err(error) => Err(error.into()),
        Ok(metadata) if metadata.file_type().is_symlink() => Ok(match symlink_fingerprint(path)? {
            Some(hash) => WorktreeContent::File(hash),
            None => WorktreeContent::Missing,
        }),
        Ok(metadata) if metadata.is_dir() => Ok(WorktreeContent::Directory),
        Ok(_) => Ok(match worktree_file_fingerprint(path)? {
            Some(hash) => WorktreeContent::File(hash),
            None => WorktreeContent::Missing,
        }),
    }
}

fn content_fingerprints(
    worktree: &Path,
    entries: &[StatusEntry],
) -> Result<Vec<WorktreeContent>, Error> {
    let mut fingerprints = Vec::with_capacity(entries.len() * 2);
    for entry in entries {
        fingerprints.push(worktree_content(&worktree.join(&entry.path))?);
        if let Some(orig_path) = &entry.orig_path {
            fingerprints.push(worktree_content(&worktree.join(orig_path))?);
        }
    }
    Ok(fingerprints)
}
