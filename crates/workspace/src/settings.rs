use crate::{FilterRule, NormalizedPath};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub const SETTINGS_VERSION: u32 = 1;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct WorkspaceSettings {
    pub version: u32,
    #[serde(default)]
    pub global_rules: Vec<FilterRule>,
    #[serde(default)]
    pub ui: UiSettings,
    #[serde(default)]
    projects: BTreeMap<String, ProjectSettings>,
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            global_rules: Vec::new(),
            ui: UiSettings::default(),
            projects: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemePreference {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct UiSettings {
    #[serde(default)]
    pub theme: ThemePreference,
    #[serde(default = "default_project_width")]
    pub project_width: u16,
    #[serde(default = "default_bottom_height")]
    pub bottom_height: u16,
}

impl Default for UiSettings {
    fn default() -> Self {
        Self {
            theme: ThemePreference::System,
            project_width: default_project_width(),
            bottom_height: default_bottom_height(),
        }
    }
}

const fn default_project_width() -> u16 {
    300
}

const fn default_bottom_height() -> u16 {
    180
}

impl WorkspaceSettings {
    pub fn project(&self, root: &NormalizedPath) -> Option<&ProjectSettings> {
        self.projects.get(&root.settings_key())
    }

    pub fn project_mut(&mut self, root: &NormalizedPath) -> &mut ProjectSettings {
        self.projects.entry(root.settings_key()).or_default()
    }

    pub fn set_project_rules(&mut self, root: &NormalizedPath, rules: Vec<FilterRule>) {
        self.project_mut(root).rules = rules;
    }

    pub fn remove_project(&mut self, root: &NormalizedPath) -> Option<ProjectSettings> {
        self.projects.remove(&root.settings_key())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProjectSettings {
    #[serde(default)]
    pub rules: Vec<FilterRule>,
}

#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
}

impl SettingsStore {
    pub fn for_x_idea() -> Result<Self, SettingsError> {
        let data_dir =
            dirs::data_local_dir().ok_or(SettingsError::LocalDataDirectoryUnavailable)?;
        Ok(Self::new(
            data_dir.join("x-idea").join("workspace-settings.json"),
        ))
    }

    /// Creates a store at an explicit path, primarily for portable callers and tests.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads settings. Corrupt or unsupported files are moved aside before defaults are returned.
    pub fn load(&self) -> Result<SettingsLoad, SettingsError> {
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(SettingsLoad {
                    settings: WorkspaceSettings::default(),
                    recovered_backup: None,
                    recovery_reason: None,
                });
            }
            Err(source) => {
                return Err(SettingsError::Io {
                    path: self.path.clone(),
                    source,
                });
            }
        };

        match serde_json::from_slice::<WorkspaceSettings>(&bytes) {
            Ok(settings) if settings.version == SETTINGS_VERSION => Ok(SettingsLoad {
                settings,
                recovered_backup: None,
                recovery_reason: None,
            }),
            Ok(settings) => {
                let backup = self.back_up_invalid()?;
                Ok(SettingsLoad {
                    settings: WorkspaceSettings::default(),
                    recovered_backup: Some(backup),
                    recovery_reason: Some(RecoveryReason::UnsupportedVersion(settings.version)),
                })
            }
            Err(error) => {
                let backup = self.back_up_invalid()?;
                Ok(SettingsLoad {
                    settings: WorkspaceSettings::default(),
                    recovered_backup: Some(backup),
                    recovery_reason: Some(RecoveryReason::Corrupt(error.to_string())),
                })
            }
        }
    }

    /// Writes JSON through a same-directory temporary file and atomically replaces the destination.
    pub fn save(&self, settings: &WorkspaceSettings) -> Result<(), SettingsError> {
        if settings.version != SETTINGS_VERSION {
            return Err(SettingsError::UnsupportedVersion(settings.version));
        }
        let bytes = serde_json::to_vec_pretty(settings).map_err(SettingsError::Serialize)?;
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        fs::create_dir_all(parent).map_err(|source| SettingsError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let (temporary_path, mut temporary) = self.create_temporary_file()?;
        let write_result = (|| -> io::Result<()> {
            temporary.write_all(&bytes)?;
            temporary.write_all(b"\n")?;
            temporary.sync_all()
        })();
        if let Err(source) = write_result {
            drop(temporary);
            let _ = fs::remove_file(&temporary_path);
            return Err(SettingsError::Io {
                path: temporary_path,
                source,
            });
        }
        drop(temporary);

        if let Err(source) = atomic_replace(&temporary_path, &self.path) {
            let _ = fs::remove_file(&temporary_path);
            return Err(SettingsError::Io {
                path: self.path.clone(),
                source,
            });
        }
        sync_parent_directory(parent);
        Ok(())
    }

    fn create_temporary_file(&self) -> Result<(PathBuf, fs::File), SettingsError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        let file_name = self
            .path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("workspace-settings.json");
        for attempt in 0..100u32 {
            let candidate = parent.join(format!(
                ".{file_name}.tmp-{}-{}-{attempt}",
                std::process::id(),
                timestamp_nanos()
            ));
            match OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&candidate)
            {
                Ok(file) => return Ok((candidate, file)),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(source) => {
                    return Err(SettingsError::Io {
                        path: candidate,
                        source,
                    });
                }
            }
        }
        Err(SettingsError::TemporaryFileExhausted(parent.to_path_buf()))
    }

    fn back_up_invalid(&self) -> Result<PathBuf, SettingsError> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        let stem = self
            .path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("workspace-settings");
        for attempt in 0..100u32 {
            let backup = parent.join(format!(
                "{stem}.corrupt-{}-{attempt}.json",
                timestamp_nanos()
            ));
            if backup.exists() {
                continue;
            }
            fs::rename(&self.path, &backup).map_err(|source| SettingsError::Io {
                path: self.path.clone(),
                source,
            })?;
            return Ok(backup);
        }
        Err(SettingsError::TemporaryFileExhausted(parent.to_path_buf()))
    }
}

#[derive(Clone, Debug)]
pub struct SettingsLoad {
    pub settings: WorkspaceSettings,
    pub recovered_backup: Option<PathBuf>,
    pub recovery_reason: Option<RecoveryReason>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RecoveryReason {
    Corrupt(String),
    UnsupportedVersion(u32),
}

#[derive(Debug)]
pub enum SettingsError {
    LocalDataDirectoryUnavailable,
    UnsupportedVersion(u32),
    Serialize(serde_json::Error),
    TemporaryFileExhausted(PathBuf),
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::LocalDataDirectoryUnavailable => {
                formatter.write_str("local application data directory is unavailable")
            }
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported settings version: {version}")
            }
            Self::Serialize(error) => write!(formatter, "failed to serialize settings: {error}"),
            Self::TemporaryFileExhausted(path) => {
                write!(
                    formatter,
                    "could not allocate a temporary file in {}",
                    path.display()
                )
            }
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Serialize(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::LocalDataDirectoryUnavailable
            | Self::UnsupportedVersion(_)
            | Self::TemporaryFileExhausted(_) => None,
        }
    }
}

fn timestamp_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos()
}

#[cfg(not(windows))]
fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    fs::rename(source, destination)
}

#[cfg(windows)]
fn atomic_replace(source: &Path, destination: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(
            existing_file_name: *const u16,
            new_file_name: *const u16,
            flags: u32,
        ) -> i32;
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

#[cfg(unix)]
fn sync_parent_directory(parent: &Path) {
    if let Ok(directory) = fs::File::open(parent) {
        let _ = directory.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_directory(_parent: &Path) {}
