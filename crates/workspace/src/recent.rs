//! Local history of recently opened projects.
//!
//! Kept separate from `settings.toml`: settings describe appearance and visibility
//! rules, while this file is a convenience history of project roots. The file is
//! versioned and written atomically, like the settings files, and never records
//! project-internal state such as expanded directories or open tabs.

use crate::settings::{
    RecoveryReason, SETTINGS_VERSION, SettingsError, VersionedSettings, load_versioned,
    save_versioned,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// How many recent projects the welcome screen keeps.
pub const RECENT_PROJECTS_LIMIT: usize = 20;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecentProject {
    /// Canonical project root. Callers normalize before recording.
    pub path: PathBuf,
    /// Seconds since the Unix epoch, used only for ordering.
    pub opened_at: u64,
}

impl RecentProject {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| self.path.display().to_string())
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RecentProjects {
    pub version: u32,
    #[serde(default)]
    pub projects: Vec<RecentProject>,
}

impl Default for RecentProjects {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            projects: Vec::new(),
        }
    }
}

impl VersionedSettings for RecentProjects {
    fn version(&self) -> u32 {
        self.version
    }
}

impl RecentProjects {
    /// Records an opening: an existing entry is promoted instead of duplicated, and the
    /// list is trimmed to [`RECENT_PROJECTS_LIMIT`] oldest-last.
    pub fn record(&mut self, path: impl Into<PathBuf>, opened_at: u64) {
        let path = path.into();
        self.projects.retain(|entry| entry.path != path);
        self.projects.insert(0, RecentProject { path, opened_at });
        self.projects.truncate(RECENT_PROJECTS_LIMIT);
    }

    /// Drops one entry. Returns whether anything was removed.
    pub fn remove(&mut self, path: &Path) -> bool {
        let before = self.projects.len();
        self.projects.retain(|entry| entry.path != path);
        before != self.projects.len()
    }
}

#[derive(Clone, Debug)]
pub struct RecentProjectsStore {
    path: PathBuf,
}

impl RecentProjectsStore {
    pub fn for_x_idea() -> Result<Self, SettingsError> {
        let config_dir = dirs::config_dir().ok_or(SettingsError::ConfigDirectoryUnavailable)?;
        Ok(Self::new(
            config_dir.join("x-idea").join("recent-projects.toml"),
        ))
    }

    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Result<RecentProjectsLoad, SettingsError> {
        let load = load_versioned::<RecentProjects>(&self.path)?;
        let mut projects = load.settings;
        // Ordering is derived from timestamps so a hand-edited file cannot reorder the list.
        projects.projects.sort_by(|left, right| {
            right
                .opened_at
                .cmp(&left.opened_at)
                .then_with(|| left.path.cmp(&right.path))
        });
        projects.projects.truncate(RECENT_PROJECTS_LIMIT);
        Ok(RecentProjectsLoad {
            projects,
            recovered_backup: load.recovered_backup,
            recovery_reason: load.recovery_reason,
        })
    }

    pub fn save(&self, projects: &RecentProjects) -> Result<(), SettingsError> {
        save_versioned(&self.path, projects)
    }
}

#[derive(Clone, Debug)]
pub struct RecentProjectsLoad {
    pub projects: RecentProjects,
    pub recovered_backup: Option<PathBuf>,
    pub recovery_reason: Option<RecoveryReason>,
}
