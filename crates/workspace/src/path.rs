use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};

/// An absolute, canonical path used as a stable project identity.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub struct NormalizedPath(PathBuf);

impl NormalizedPath {
    /// Canonicalizes an existing directory.
    pub fn canonicalize_directory(path: impl AsRef<Path>) -> Result<Self, PathError> {
        let requested = path.as_ref();
        let canonical = std::fs::canonicalize(requested).map_err(|source| PathError::Io {
            path: requested.to_path_buf(),
            source,
        })?;
        let metadata = std::fs::metadata(&canonical).map_err(|source| PathError::Io {
            path: canonical.clone(),
            source,
        })?;
        if !metadata.is_dir() {
            return Err(PathError::NotDirectory(canonical));
        }
        Ok(Self(canonical))
    }

    pub fn as_path(&self) -> &Path {
        &self.0
    }

    pub fn into_path_buf(self) -> PathBuf {
        self.0
    }

    /// A deterministic JSON-safe key for local settings associated with this path.
    pub fn settings_key(&self) -> String {
        path_key(&self.0)
    }
}

impl AsRef<Path> for NormalizedPath {
    fn as_ref(&self) -> &Path {
        self.as_path()
    }
}

impl fmt::Display for NormalizedPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.display().fmt(formatter)
    }
}

#[derive(Debug)]
pub enum PathError {
    Io { path: PathBuf, source: io::Error },
    NotDirectory(PathBuf),
}

impl fmt::Display for PathError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::NotDirectory(path) => write!(formatter, "not a directory: {}", path.display()),
        }
    }
}

impl std::error::Error for PathError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::NotDirectory(_) => None,
        }
    }
}

pub(crate) fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
        }
    }
    normalized
}

#[cfg(unix)]
fn path_key(path: &Path) -> String {
    use std::os::unix::ffi::OsStrExt;

    let mut key = String::from("unix:");
    for byte in path.as_os_str().as_bytes() {
        use std::fmt::Write as _;
        let _ = write!(key, "{byte:02x}");
    }
    key
}

#[cfg(windows)]
fn path_key(path: &Path) -> String {
    let normalized = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let mut key = String::from("windows:");
    for unit in normalized.encode_utf16() {
        use std::fmt::Write as _;
        let _ = write!(key, "{unit:04x}");
    }
    key
}

#[cfg(not(any(unix, windows)))]
fn path_key(path: &Path) -> String {
    format!("other:{}", path.to_string_lossy())
}
