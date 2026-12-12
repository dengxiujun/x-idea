use crate::filter::{FilterDecision, FilterEngine, FilterRule};
use crate::path::{NormalizedPath, PathError, normalize_lexically};
use std::cmp::Ordering;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::sync::RwLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NodeKind {
    Directory,
    File,
    Symlink,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirectoryEntry {
    pub path: PathBuf,
    pub relative_path: PathBuf,
    pub name: OsString,
    pub kind: NodeKind,
}

impl DirectoryEntry {
    pub fn is_expandable(&self) -> bool {
        self.kind == NodeKind::Directory
    }
}

/// An opened project root. Directory contents are only read when `read_children` is called.
pub struct Project {
    root: NormalizedPath,
    global_rules: Vec<FilterRule>,
    project_rules: Vec<FilterRule>,
    filters: RwLock<FilterEngine>,
}

impl Project {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, ProjectError> {
        Self::with_rules(root, Vec::new(), Vec::new())
    }

    pub fn with_rules(
        root: impl AsRef<Path>,
        global_rules: Vec<FilterRule>,
        project_rules: Vec<FilterRule>,
    ) -> Result<Self, ProjectError> {
        let root = NormalizedPath::canonicalize_directory(root).map_err(ProjectError::Path)?;
        let filters =
            FilterEngine::new(root.as_path(), global_rules.clone(), project_rules.clone())
                .map_err(ProjectError::Gitignore)?;
        Ok(Self {
            root,
            global_rules,
            project_rules,
            filters: RwLock::new(filters),
        })
    }

    pub fn root(&self) -> &NormalizedPath {
        &self.root
    }

    /// Returns the checked-out branch name when this project is inside a Git work tree.
    ///
    /// Git discovery is kept behind the workspace service so UI code never reads repository
    /// metadata directly. Detached HEADs and non-Git directories intentionally return `None`.
    pub fn current_git_branch(&self) -> io::Result<Option<String>> {
        let root = self.root.as_path().to_string_lossy().into_owned();
        let output = Command::new("git")
            .args(["-C", root.as_str(), "branch", "--show-current"])
            .output()?;
        if !output.status.success() {
            return Ok(None);
        }

        let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if branch.is_empty() {
            Ok(None)
        } else {
            Ok(Some(branch))
        }
    }

    pub fn filter_decision(
        &self,
        relative: &Path,
        is_dir: bool,
    ) -> Result<FilterDecision, ProjectError> {
        Ok(self
            .filters
            .read()
            .map_err(|_| ProjectError::FilterLock)?
            .decision(relative, is_dir))
    }

    /// Reloads the root `.gitignore` while preserving user rules.
    pub fn refresh_filters(&self) -> Result<(), ProjectError> {
        let filters = FilterEngine::new(
            self.root.as_path(),
            self.global_rules.clone(),
            self.project_rules.clone(),
        )
        .map_err(ProjectError::Gitignore)?;
        *self.filters.write().map_err(|_| ProjectError::FilterLock)? = filters;
        Ok(())
    }

    /// Reads exactly one directory level, with directories sorted before all other node kinds.
    pub fn read_children(
        &self,
        directory: impl AsRef<Path>,
    ) -> Result<Vec<DirectoryEntry>, ProjectError> {
        let directory = self.validate_directory(directory.as_ref())?;
        let mut children = Vec::new();
        let entries = std::fs::read_dir(&directory).map_err(|source| ProjectError::Io {
            path: directory.clone(),
            source,
        })?;

        let filters = self.filters.read().map_err(|_| ProjectError::FilterLock)?;
        for entry in entries {
            let entry = entry.map_err(|source| ProjectError::Io {
                path: directory.clone(),
                source,
            })?;
            let path = normalize_lexically(&entry.path());
            let file_type = entry.file_type().map_err(|source| ProjectError::Io {
                path: path.clone(),
                source,
            })?;
            let kind = if file_type.is_symlink() {
                NodeKind::Symlink
            } else if file_type.is_dir() {
                NodeKind::Directory
            } else if file_type.is_file() {
                NodeKind::File
            } else {
                NodeKind::Other
            };
            let relative_path = path
                .strip_prefix(self.root.as_path())
                .map_err(|_| ProjectError::OutsideRoot(path.clone()))?
                .to_path_buf();
            let filtered = !filters.is_visible(&relative_path, kind == NodeKind::Directory)
                && !(kind == NodeKind::Directory && filters.exposes_descendant(&relative_path));
            if filtered {
                continue;
            }
            children.push(DirectoryEntry {
                path,
                relative_path,
                name: entry.file_name(),
                kind,
            });
        }

        children.sort_by(compare_entries);
        Ok(children)
    }

    pub fn read_root_children(&self) -> Result<Vec<DirectoryEntry>, ProjectError> {
        self.read_children(self.root.as_path())
    }

    fn validate_directory(&self, requested: &Path) -> Result<PathBuf, ProjectError> {
        let requested = if requested.is_absolute() {
            normalize_lexically(requested)
        } else {
            normalize_lexically(&self.root.as_path().join(requested))
        };
        let relative = requested
            .strip_prefix(self.root.as_path())
            .map_err(|_| ProjectError::OutsideRoot(requested.clone()))?;
        if relative
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
        {
            return Err(ProjectError::OutsideRoot(requested));
        }

        let mut current = self.root.as_path().to_path_buf();
        for component in relative.components() {
            current.push(component.as_os_str());
            let metadata =
                std::fs::symlink_metadata(&current).map_err(|source| ProjectError::Io {
                    path: current.clone(),
                    source,
                })?;
            if metadata.file_type().is_symlink() {
                return Err(ProjectError::SymlinkTraversal(current));
            }
            if !metadata.is_dir() {
                return Err(ProjectError::NotDirectory(current));
            }
        }
        Ok(requested)
    }
}

fn compare_entries(left: &DirectoryEntry, right: &DirectoryEntry) -> Ordering {
    let left_group = u8::from(left.kind != NodeKind::Directory);
    let right_group = u8::from(right.kind != NodeKind::Directory);
    left_group
        .cmp(&right_group)
        .then_with(|| compare_names(&left.name, &right.name))
        .then_with(|| left.path.cmp(&right.path))
}

#[cfg(windows)]
fn compare_names(left: &OsStr, right: &OsStr) -> Ordering {
    left.to_string_lossy()
        .to_lowercase()
        .cmp(&right.to_string_lossy().to_lowercase())
        .then_with(|| left.cmp(right))
}

#[cfg(not(windows))]
fn compare_names(left: &OsStr, right: &OsStr) -> Ordering {
    left.cmp(right)
}

#[derive(Debug)]
pub enum ProjectError {
    Path(PathError),
    Gitignore(ignore::Error),
    Io { path: PathBuf, source: io::Error },
    OutsideRoot(PathBuf),
    SymlinkTraversal(PathBuf),
    NotDirectory(PathBuf),
    FilterLock,
}

impl fmt::Display for ProjectError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(error) => error.fmt(formatter),
            Self::Gitignore(error) => write!(formatter, "failed to load root .gitignore: {error}"),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
            Self::OutsideRoot(path) => {
                write!(
                    formatter,
                    "path is outside the project root: {}",
                    path.display()
                )
            }
            Self::SymlinkTraversal(path) => write!(
                formatter,
                "refusing to traverse symbolic link: {}",
                path.display()
            ),
            Self::NotDirectory(path) => write!(formatter, "not a directory: {}", path.display()),
            Self::FilterLock => formatter.write_str("project filter state is unavailable"),
        }
    }
}

impl std::error::Error for ProjectError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            Self::Gitignore(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::OutsideRoot(_)
            | Self::SymlinkTraversal(_)
            | Self::NotDirectory(_)
            | Self::FilterLock => None,
        }
    }
}
