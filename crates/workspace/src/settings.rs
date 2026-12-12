use crate::FilterRule;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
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
}

impl Default for WorkspaceSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            global_rules: Vec::new(),
            ui: UiSettings::default(),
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

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ProjectSettings {
    pub version: u32,
    #[serde(default)]
    pub rules: Vec<FilterRule>,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            rules: Vec::new(),
        }
    }
}

pub(crate) trait VersionedSettings: Default + DeserializeOwned + Serialize {
    fn version(&self) -> u32;
}

impl VersionedSettings for WorkspaceSettings {
    fn version(&self) -> u32 {
        self.version
    }
}

impl VersionedSettings for ProjectSettings {
    fn version(&self) -> u32 {
        self.version
    }
}

#[derive(Clone, Debug)]
pub struct SettingsStore {
    path: PathBuf,
    legacy_json_path: Option<PathBuf>,
}

impl SettingsStore {
    pub fn for_x_idea() -> Result<Self, SettingsError> {
        let config_dir = dirs::config_dir().ok_or(SettingsError::ConfigDirectoryUnavailable)?;
        let legacy_json_path =
            dirs::data_local_dir().map(|dir| dir.join("x-idea").join("workspace-settings.json"));
        Ok(Self {
            path: config_dir.join("x-idea").join("settings.toml"),
            legacy_json_path,
        })
    }

    /// Creates a store at an explicit path, primarily for portable callers and tests.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            legacy_json_path: None,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<SettingsLoad, SettingsError> {
        let load = load_versioned::<WorkspaceSettings>(&self.path)?;
        Ok(SettingsLoad {
            settings: load.settings,
            recovered_backup: load.recovered_backup,
            recovery_reason: load.recovery_reason,
        })
    }

    pub fn save(&self, settings: &WorkspaceSettings) -> Result<(), SettingsError> {
        save_versioned(&self.path, settings)
    }

    /// Deletes only the exact legacy X IDEA JSON path. No content is imported.
    pub fn remove_legacy_json(&self) -> Result<bool, SettingsError> {
        let Some(path) = &self.legacy_json_path else {
            return Ok(false);
        };
        match fs::remove_file(path) {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(SettingsError::Io {
                path: path.clone(),
                source,
            }),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ProjectSettingsStore {
    path: PathBuf,
}

impl ProjectSettingsStore {
    pub fn for_project(root: impl AsRef<Path>) -> Self {
        Self::new(root.as_ref().join(".x-idea").join("settings.toml"))
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<ProjectSettingsLoad, SettingsError> {
        let load = load_versioned::<ProjectSettings>(&self.path)?;
        Ok(ProjectSettingsLoad {
            settings: load.settings,
            recovered_backup: load.recovered_backup,
            recovery_reason: load.recovery_reason,
        })
    }

    /// Saves only the project TOML. The caller must coordinate Git exclusion first.
    pub fn save(&self, settings: &ProjectSettings) -> Result<(), SettingsError> {
        save_versioned(&self.path, settings)
    }
}

#[derive(Clone, Debug)]
pub(crate) struct GenericSettingsLoad<T> {
    pub(crate) settings: T,
    pub(crate) recovered_backup: Option<PathBuf>,
    pub(crate) recovery_reason: Option<RecoveryReason>,
}

pub(crate) fn load_versioned<T: VersionedSettings>(
    path: &Path,
) -> Result<GenericSettingsLoad<T>, SettingsError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Ok(GenericSettingsLoad {
                settings: T::default(),
                recovered_backup: None,
                recovery_reason: None,
            });
        }
        Err(source) => {
            return Err(SettingsError::Io {
                path: path.to_path_buf(),
                source,
            });
        }
    };

    let parsed = String::from_utf8(bytes)
        .map_err(|error| error.to_string())
        .and_then(|text| toml::from_str::<T>(&text).map_err(|error| error.to_string()));

    match parsed {
        Ok(settings) if settings.version() == SETTINGS_VERSION => Ok(GenericSettingsLoad {
            settings,
            recovered_backup: None,
            recovery_reason: None,
        }),
        Ok(settings) => {
            recover_invalid(path, RecoveryReason::UnsupportedVersion(settings.version()))
        }
        Err(error) => recover_invalid(path, RecoveryReason::Corrupt(error)),
    }
}

fn recover_invalid<T: Default>(
    path: &Path,
    reason: RecoveryReason,
) -> Result<GenericSettingsLoad<T>, SettingsError> {
    let backup = allocate_backup_path(path)?;
    fs::rename(path, &backup).map_err(|source| SettingsError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    Ok(GenericSettingsLoad {
        settings: T::default(),
        recovered_backup: Some(backup),
        recovery_reason: Some(reason),
    })
}

pub(crate) fn save_versioned<T: VersionedSettings>(
    path: &Path,
    settings: &T,
) -> Result<(), SettingsError> {
    if settings.version() != SETTINGS_VERSION {
        return Err(SettingsError::UnsupportedVersion(settings.version()));
    }
    let text = toml::to_string_pretty(settings).map_err(SettingsError::TomlSerialize)?;
    atomic_write(path, text.as_bytes())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), SettingsError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|source| SettingsError::Io {
        path: parent.to_path_buf(),
        source,
    })?;
    let (temporary_path, mut temporary) = create_temporary_file(path)?;
    let write_result = temporary
        .write_all(bytes)
        .and_then(|_| temporary.write_all(b"\n"))
        .and_then(|_| temporary.sync_all());
    if let Err(source) = write_result {
        drop(temporary);
        let _ = fs::remove_file(&temporary_path);
        return Err(SettingsError::Io {
            path: temporary_path,
            source,
        });
    }
    drop(temporary);
    if let Err(source) = atomic_replace(&temporary_path, path) {
        let _ = fs::remove_file(&temporary_path);
        return Err(SettingsError::Io {
            path: path.to_path_buf(),
            source,
        });
    }
    sync_parent_directory(parent);
    Ok(())
}

fn create_temporary_file(path: &Path) -> Result<(PathBuf, fs::File), SettingsError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("settings.toml");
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

fn allocate_backup_path(path: &Path) -> Result<PathBuf, SettingsError> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("settings");
    for attempt in 0..100u32 {
        let candidate = parent.join(format!(
            "{stem}.corrupt-{}-{attempt}.toml",
            timestamp_nanos()
        ));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
    Err(SettingsError::TemporaryFileExhausted(parent.to_path_buf()))
}

#[derive(Clone, Debug)]
pub struct SettingsLoad {
    pub settings: WorkspaceSettings,
    pub recovered_backup: Option<PathBuf>,
    pub recovery_reason: Option<RecoveryReason>,
}

#[derive(Clone, Debug)]
pub struct ProjectSettingsLoad {
    pub settings: ProjectSettings,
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
    ConfigDirectoryUnavailable,
    UnsupportedVersion(u32),
    TomlSerialize(toml::ser::Error),
    TemporaryFileExhausted(PathBuf),
    Io { path: PathBuf, source: io::Error },
}

impl fmt::Display for SettingsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::ConfigDirectoryUnavailable => {
                formatter.write_str("user configuration directory is unavailable")
            }
            Self::UnsupportedVersion(version) => {
                write!(formatter, "unsupported settings version: {version}")
            }
            Self::TomlSerialize(error) => {
                write!(formatter, "failed to serialize settings: {error}")
            }
            Self::TemporaryFileExhausted(path) => write!(
                formatter,
                "could not allocate a temporary file in {}",
                path.display()
            ),
            Self::Io { path, source } => write!(formatter, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for SettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::TomlSerialize(error) => Some(error),
            Self::Io { source, .. } => Some(source),
            Self::ConfigDirectoryUnavailable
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
