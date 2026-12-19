use crate::{discovery_failure, git, git_path};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const PROJECT_SETTINGS_EXCLUDE: &str = ".x-idea/";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExcludeOutcome {
    NotRepository,
    AlreadyPresent,
    Added,
}

/// Git metadata writes for project settings stay outside the workspace file service.
pub fn ensure_project_settings_excluded(
    project_root: impl AsRef<Path>,
) -> Result<ExcludeOutcome, GitSettingsError> {
    let root = project_root.as_ref();
    let (ok, output) = git(
        root,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            "info/exclude",
        ],
    )
    .map_err(GitSettingsError::GitService)?;
    if !ok {
        return match discovery_failure(root) {
            crate::Error::NotRepository => Ok(ExcludeOutcome::NotRepository),
            error => Err(GitSettingsError::GitService(error)),
        };
    }
    let exclude_path = git_path(output).map_err(GitSettingsError::GitService)?;
    let existing = match fs::read_to_string(&exclude_path) {
        Ok(existing) => existing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(source) => {
            return Err(GitSettingsError::Io {
                path: exclude_path,
                source,
            });
        }
    };
    if existing
        .lines()
        .any(|line| line.trim() == PROJECT_SETTINGS_EXCLUDE)
    {
        return Ok(ExcludeOutcome::AlreadyPresent);
    }

    let mut content = existing;
    if !content.is_empty() && !content.ends_with('\n') {
        content.push('\n');
    }
    content.push_str(PROJECT_SETTINGS_EXCLUDE);
    content.push('\n');
    atomic_write(&exclude_path, content.as_bytes())?;
    Ok(ExcludeOutcome::Added)
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), GitSettingsError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| GitSettingsError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let temporary = parent.join(format!(
        ".exclude.tmp-{}-{}",
        std::process::id(),
        timestamp_nanos()
    ));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temporary)
        .map_err(|source| GitSettingsError::Io {
            path: temporary.clone(),
            source,
        })?;
    if let Err(source) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&temporary);
        return Err(GitSettingsError::Io {
            path: temporary,
            source,
        });
    }
    drop(file);
    if let Err(source) = replace_file(&temporary, path) {
        let _ = fs::remove_file(&temporary);
        return Err(GitSettingsError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    Ok(())
}

fn timestamp_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(not(windows))]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn replace_file(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(source: *const u16, destination: *const u16, flags: u32) -> i32;
    }
    let source = source
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let destination = destination
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect::<Vec<_>>();
    let result = unsafe {
        MoveFileExW(
            source.as_ptr(),
            destination.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if result == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

#[derive(Debug)]
pub enum GitSettingsError {
    GitService(crate::Error),
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for GitSettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::GitService(error) => write!(formatter, "git service: {error:?}"),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for GitSettingsError {}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;
    use tempfile::tempdir;

    #[test]
    fn adds_project_settings_to_local_git_exclude_once() {
        let temp = tempdir().unwrap();
        let status = Command::new("git")
            .arg("init")
            .arg(temp.path())
            .status()
            .unwrap();
        assert!(status.success());

        assert_eq!(
            ensure_project_settings_excluded(temp.path()).unwrap(),
            ExcludeOutcome::Added
        );
        assert_eq!(
            ensure_project_settings_excluded(temp.path()).unwrap(),
            ExcludeOutcome::AlreadyPresent
        );
        let exclude = temp.path().join(".git/info/exclude");
        assert_eq!(
            fs::read_to_string(exclude)
                .unwrap()
                .lines()
                .filter(|line| line.trim() == PROJECT_SETTINGS_EXCLUDE)
                .count(),
            1
        );
    }

    #[test]
    fn damaged_git_pointer_never_approves_project_settings_save() {
        let temp = tempdir().unwrap();
        fs::write(temp.path().join(".git"), "gitdir: /does-not-exist\n").unwrap();
        assert!(matches!(
            ensure_project_settings_excluded(temp.path()),
            Err(GitSettingsError::GitService(crate::Error::Git(_)))
        ));
        assert!(!temp.path().join(".x-idea").exists());
    }

    #[test]
    fn reports_non_repository_without_writing_project_files() {
        let temp = tempdir().unwrap();
        assert_eq!(
            ensure_project_settings_excluded(temp.path()).unwrap(),
            ExcludeOutcome::NotRepository
        );
        assert!(!temp.path().join(".x-idea").exists());
    }
}
