//! Git repository metadata and the existing project-settings exclude operation.
//! Synchronous APIs must be called from a background executor, never the UI thread.
mod settings;
pub use settings::{ExcludeOutcome, GitSettingsError, ensure_project_settings_excluded};
use std::{
    fs, io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_OUTPUT: u64 = 8 * 1024 * 1024;
const RETRIES: usize = 3;

#[derive(Debug)]
pub enum Error {
    NotRepository,
    Io(io::Error),
    Git(String),
    Timeout,
    OutputLimit,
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
    pub index_fingerprint: Option<u64>,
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
    let mut child = Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;
    // Drain concurrently to avoid a full pipe blocking the child. Enforce an output budget.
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
                data.extend_from_slice(&buf[..n]);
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
#[cfg(unix)]
fn git_path(mut bytes: Vec<u8>) -> Result<PathBuf, Error> {
    use std::os::unix::ffi::OsStringExt;
    while bytes.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
        bytes.pop();
    }
    Ok(std::ffi::OsString::from_vec(bytes).into())
}
#[cfg(not(unix))]
fn git_path(bytes: Vec<u8>) -> Result<PathBuf, Error> {
    Ok(PathBuf::from(
        String::from_utf8(bytes)
            .map_err(|_| Error::Git("invalid path".into()))?
            .trim(),
    ))
}
fn fingerprint(path: &Path) -> Result<Option<u64>, Error> {
    use io::Read;
    let mut f = match fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut hash = 0xcbf29ce484222325u64;
    let mut buf = [0u8; 8192];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        for b in &buf[..n] {
            hash = (hash ^ u64::from(*b)).wrapping_mul(0x100000001b3);
        }
    }
    Ok(Some(hash))
}
fn read(
    root: &Path,
    identity: RepositoryIdentity,
    epoch: u64,
) -> Result<RepositorySnapshot, Error> {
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
    let head = match (reference, oid_ok) {
        (Some(reference), true) => Head::Attached {
            reference,
            object: oid,
        },
        (Some(reference), false) => Head::Unborn { reference },
        (None, true) => Head::Detached { object: oid },
        (None, false) => return Err(Error::Git("unreadable HEAD".into())),
    };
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
    let index_path = git_path(git(root, &["rev-parse", "--git-path", "index"])?.1)?;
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

/// Discover the containing worktree and return a validated metadata snapshot.
/// This does not validate worktree file contents or provide an atomic Git transaction.
pub fn snapshot(root: impl AsRef<Path>) -> Result<RepositorySnapshot, Error> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(Error::NotRepository);
    }
    let (ok, inside) = git(root, &["rev-parse", "--is-inside-work-tree"])?;
    if !ok || inside != b"true\n" {
        return Err(Error::NotRepository);
    }
    let identity = RepositoryIdentity {
        worktree: directory(root, &["rev-parse", "--show-toplevel"])?,
        git_dir: directory(root, &["rev-parse", "--absolute-git-dir"])?,
        common_dir: directory(
            root,
            &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        )?,
    };
    for epoch in 1..=RETRIES {
        let first = read(root, identity.clone(), epoch as u64)?;
        let end = read(root, identity.clone(), epoch as u64)?;
        if first == end {
            return Ok(end);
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
