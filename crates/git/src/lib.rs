//! Git repository metadata, read-only local changes and the existing
//! project-settings exclude operation.
//! Synchronous APIs must be called from a background executor, never the UI thread.
mod diff;
mod log;
mod settings;
mod status;
pub use diff::{
    Diff, DiffBase, DiffHunk, DiffLine, DiffLineKind, DiffSnapshot, diff, diff_with_original,
};
pub use log::{
    CommitDetails, CommitFileChange, CommitSummary, DEFAULT_LOG_PAGE_SIZE, GraphEdge, GraphRow,
    LogCursor, LogDateFilter, LogPage, LogQuery, LogRef, LogRefKind, LogRefScope, LogRefsSnapshot,
    RefDecoration, commit_branches, commit_details, commit_file_diff, compute_commit_graph,
    log_page, log_refs,
};
pub use settings::{ExcludeOutcome, GitSettingsError, ensure_project_settings_excluded};
pub use status::{ChangeKind, StatusEntry, StatusGroup, StatusSnapshot, status};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;
const RETRIES: usize = 3;
static NEXT_EPOCH: AtomicU64 = AtomicU64::new(1);

#[derive(Debug)]
pub enum Error {
    NotRepository,
    Io(io::Error),
    Git(String),
    Timeout,
    OutputLimit,
    ContentLimit,
    StaleSnapshot,
}
impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositoryIdentity {
    pub common_dir: PathBuf,
    pub git_dir: PathBuf,
    pub worktree: PathBuf,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Head {
    Attached { reference: String, object: String },
    Unborn { reference: String },
    Detached { object: String },
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reference {
    pub name: String,
    pub object: String,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositorySnapshotId {
    pub identity: RepositoryIdentity,
    pub head: Head,
    pub index_fingerprint: Option<[u8; 32]>,
    pub refs: Vec<Reference>,
    /// Read epoch local to this request; no worktree consistency is implied.
    pub read_epoch: u64,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepositorySnapshot {
    pub id: RepositorySnapshotId,
    pub object_format: String,
}

fn git(root: &Path, args: &[&str]) -> Result<(bool, Vec<u8>), Error> {
    let args = args.iter().map(OsStr::new).collect::<Vec<_>>();
    git_os(root, &args)
}

/// Every Git argument, including paths, is passed as a separate `OsStr` argument;
/// no shell and no lossy string conversion is involved.
fn git_os(root: &Path, args: &[&OsStr]) -> Result<(bool, Vec<u8>), Error> {
    let mut child = Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env_remove("GIT_OBJECT_DIRECTORY")
        .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    let mut stdout = child.stdout.take().unwrap();
    let reader = thread::spawn(move || {
        use io::Read;
        let mut data = Vec::new();
        let mut buf = [0u8; 8192];
        loop {
            let n = stdout.read(&mut buf)?;
            if n == 0 {
                break;
            }
            if data.len() as u64 <= MAX_OUTPUT {
                let remaining = (MAX_OUTPUT + 1 - data.len() as u64) as usize;
                data.extend_from_slice(&buf[..n.min(remaining)]);
            }
        }
        Ok::<_, io::Error>(data)
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() >= TIMEOUT {
            let _ = child.kill();
            let _ = child.wait();
            let _ = reader.join();
            return Err(Error::Timeout);
        }
        thread::sleep(Duration::from_millis(10));
    };
    let bytes = reader
        .join()
        .map_err(|_| Error::Git("reader panicked".into()))??;
    if bytes.len() as u64 > MAX_OUTPUT {
        return Err(Error::OutputLimit);
    }
    Ok((status.success(), bytes))
}
fn text(root: &Path, args: &[&str]) -> Result<String, Error> {
    let (ok, bytes) = git(root, args)?;
    if !ok {
        return Err(Error::Git(format!("git {} failed", args.join(" "))));
    }
    String::from_utf8(bytes)
        .map(|s| s.trim_end_matches(['\n', '\r']).to_owned())
        .map_err(|_| Error::Git("invalid git output encoding".into()))
}
fn directory(root: &Path, args: &[&str]) -> Result<PathBuf, Error> {
    let bytes = git(root, args)?;
    if !bytes.0 {
        return Err(Error::Git("cannot resolve Git directory".into()));
    }
    let path = git_path(bytes.1)?;
    Ok(fs::canonicalize(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })?)
}
fn git_path(mut bytes: Vec<u8>) -> Result<PathBuf, Error> {
    while bytes.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        bytes.pop();
    }
    os_path(&bytes)
}

/// Convert raw Git path bytes into a platform path. Unix keeps every byte losslessly;
/// other platforms require the UTF-8 form Git reports there.
#[cfg(unix)]
pub(crate) fn os_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    use std::os::unix::ffi::OsStrExt;
    Ok(PathBuf::from(OsStr::from_bytes(bytes)))
}
#[cfg(not(unix))]
pub(crate) fn os_path(bytes: &[u8]) -> Result<PathBuf, Error> {
    Ok(PathBuf::from(
        std::str::from_utf8(bytes).map_err(|_| Error::Git("invalid path encoding".into()))?,
    ))
}

/// Compare repository metadata read by two snapshots, ignoring their read epochs.
pub(crate) fn same_metadata(left: &RepositorySnapshotId, right: &RepositorySnapshotId) -> bool {
    left.identity == right.identity
        && left.head == right.head
        && left.index_fingerprint == right.index_fingerprint
        && left.refs == right.refs
}
const MAX_WORKTREE_FINGERPRINT_BYTES: u64 = 16 * 1024 * 1024;

fn fingerprint(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    fingerprint_limited(path, u64::MAX)
}

fn fingerprint_limited(path: &Path, limit: u64) -> Result<Option<[u8; 32]>, Error> {
    use io::Read;
    use sha2::{Digest, Sha256};
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    if f.metadata()?.len() > limit {
        return Err(Error::ContentLimit);
    }
    let mut hash = Sha256::new();
    let mut buf = [0u8; 8192];
    let mut total = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > limit {
            return Err(Error::ContentLimit);
        }
        hash.update(&buf[..n]);
    }
    Ok(Some(hash.finalize().into()))
}

/// Content version for a regular worktree file with a bounded read budget.
pub(crate) fn worktree_file_fingerprint(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    fingerprint_limited(path, MAX_WORKTREE_FINGERPRINT_BYTES)
}

/// Git models a symlink as a blob containing its target path; never follow it while hashing.
pub(crate) fn symlink_fingerprint(path: &Path) -> Result<Option<[u8; 32]>, Error> {
    use sha2::{Digest, Sha256};
    match fs::read_link(path) {
        Ok(target) => {
            let mut hash = Sha256::new();
            hash.update(target.as_os_str().as_encoded_bytes());
            Ok(Some(hash.finalize().into()))
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}
fn read_head(root: &Path) -> Result<Head, Error> {
    let (sym_ok, sym) = git(root, &["symbolic-ref", "-q", "HEAD"])?;
    let reference = if sym_ok {
        Some(
            String::from_utf8(sym)
                .map_err(|_| Error::Git("invalid HEAD".into()))?
                .trim()
                .to_owned(),
        )
    } else {
        None
    };
    let (oid_ok, oid) = git(root, &["rev-parse", "--verify", "HEAD"])?;
    let oid = String::from_utf8(oid)
        .map_err(|_| Error::Git("invalid HEAD oid".into()))?
        .trim()
        .to_owned();
    match (reference, oid_ok) {
        (Some(reference), true) => Ok(Head::Attached {
            reference,
            object: oid,
        }),
        (Some(reference), false) => Ok(Head::Unborn { reference }),
        (None, true) => Ok(Head::Detached { object: oid }),
        (None, false) => Err(Error::Git("unreadable HEAD".into())),
    }
}

fn read(
    root: &Path,
    identity: RepositoryIdentity,
    epoch: u64,
) -> Result<RepositorySnapshot, Error> {
    let head = read_head(root)?;
    let raw = text(
        root,
        &[
            "for-each-ref",
            "--format=%(refname)%00%(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/tags",
        ],
    )?;
    let mut refs = Vec::new();
    for line in raw.lines() {
        let (name, object) = line
            .split_once('\0')
            .ok_or_else(|| Error::Git("invalid ref".into()))?;
        refs.push(Reference {
            name: name.into(),
            object: object.into(),
        });
    }
    let (index_ok, index_output) = git(root, &["rev-parse", "--git-path", "index"])?;
    if !index_ok {
        return Err(Error::Git("cannot resolve index path".into()));
    }
    let index_path = git_path(index_output)?;
    let index_path = if index_path.is_absolute() {
        index_path
    } else {
        root.join(index_path)
    };
    Ok(RepositorySnapshot {
        object_format: text(root, &["rev-parse", "--show-object-format"])?,
        id: RepositorySnapshotId {
            identity,
            head,
            refs,
            index_fingerprint: fingerprint(&index_path)?,
            read_epoch: epoch,
        },
    })
}

fn discovery_failure(root: &Path) -> Error {
    if root
        .ancestors()
        .any(|dir| fs::symlink_metadata(dir.join(".git")).is_ok())
    {
        Error::Git("cannot read repository metadata".into())
    } else {
        Error::NotRepository
    }
}

/// Discover the containing worktree and return a validated metadata snapshot.
/// This does not validate worktree file contents or provide an atomic Git transaction.
pub fn snapshot(root: impl AsRef<Path>) -> Result<RepositorySnapshot, Error> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(Error::NotRepository);
    }
    let (ok, inside) = git(root, &["rev-parse", "--is-inside-work-tree"])?;
    if !ok || inside != b"true\n" {
        return Err(discovery_failure(root));
    }
    let identity = RepositoryIdentity {
        worktree: directory(root, &["rev-parse", "--show-toplevel"])?,
        git_dir: directory(root, &["rev-parse", "--absolute-git-dir"])?,
        common_dir: directory(
            root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?,
    };
    let epoch = NEXT_EPOCH.fetch_add(1, Ordering::Relaxed);
    for _ in 0..RETRIES {
        let first = read(root, identity.clone(), epoch)?;
        let end = read(root, identity.clone(), epoch)?;
        if first == end {
            return Ok(end);
        }
    }
    Err(Error::StaleSnapshot)
}

/// Read the checked-out HEAD without scanning refs or hashing the index.
/// Intended for frequent background refreshes of the workbench branch display.
pub fn current_head(root: impl AsRef<Path>) -> Result<Head, Error> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(Error::NotRepository);
    }
    let (ok, inside) = git(root, &["rev-parse", "--is-inside-work-tree"])?;
    if !ok || inside != b"true\n" {
        return Err(discovery_failure(root));
    }
    for _ in 0..RETRIES {
        let before = read_head(root)?;
        let after = read_head(root)?;
        if before == after {
            return Ok(after);
        }
    }
    Err(Error::StaleSnapshot)
}

/// Returns only a real attached branch name; unborn and detached HEAD have no branch.
pub fn branch(root: impl AsRef<Path>) -> Result<Option<String>, Error> {
    Ok(match snapshot(root)?.id.head {
        Head::Attached { reference, .. } => {
            reference.strip_prefix("refs/heads/").map(str::to_owned)
        }
        _ => None,
    })
}
