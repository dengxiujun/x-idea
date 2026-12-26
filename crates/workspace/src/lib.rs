//! Filesystem-facing project workspace services.
//!
//! The APIs in this crate are synchronous and intentionally runtime-agnostic. Applications should
//! call filesystem and watcher methods from their async executor's blocking/background facility.

mod filter;
mod path;
mod preview;
mod project;
mod recent;
mod settings;
mod watcher;

pub use filter::{
    DEFAULT_HIDDEN_DIRECTORIES, DEFAULT_HIDDEN_FILES, FilterDecision, FilterEngine, FilterRule,
    FilterRuleError, FilterSource, RuleAction, RulePattern, Visibility,
};
pub use path::{NormalizedPath, PathError};
pub use preview::{
    MAX_PREVIEW_BYTES, Preview, PreviewContent, PreviewError, PreviewMetadata,
    PreviewUnavailableReason, load_preview,
};
pub use project::{DirectoryEntry, NodeKind, Project, ProjectError};
pub use recent::{
    RECENT_PROJECTS_LIMIT, RecentProject, RecentProjects, RecentProjectsLoad, RecentProjectsStore,
};
pub use settings::{
    ProjectSettings, ProjectSettingsLoad, ProjectSettingsStore, RecoveryReason, SETTINGS_VERSION,
    SettingsError, SettingsLoad, SettingsStore, ThemePreference, UiSettings, WorkspaceSettings,
};
pub use watcher::{WatchBatch, WatchError, WatchSuppression, WorkspaceWatcher};
