use crate::path::{NormalizedPath, PathError, normalize_lexically};
use notify::event::ModifyKind;
use notify::{Config, EventKind, EventKindMask, RecommendedWatcher, RecursiveMode, Watcher};
use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct WatchBatch {
    pub paths: Vec<PathBuf>,
    pub needs_full_refresh: bool,
    pub errors: Vec<String>,
}

impl WatchBatch {
    pub fn is_empty(&self) -> bool {
        self.paths.is_empty() && !self.needs_full_refresh && self.errors.is_empty()
    }

    fn merge(&mut self, raw: RawWatchEvent) {
        self.paths.extend(raw.paths);
        self.needs_full_refresh |= raw.needs_full_refresh;
        if let Some(error) = raw.error {
            self.errors.push(error);
        }
    }

    pub fn merge_batch(&mut self, other: WatchBatch) {
        self.paths.extend(other.paths);
        self.needs_full_refresh |= other.needs_full_refresh;
        self.errors.extend(other.errors);
        self.deduplicate();
    }

    fn deduplicate(&mut self) {
        self.paths = std::mem::take(&mut self.paths)
            .into_iter()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        self.errors.sort();
        self.errors.dedup();
    }
}

struct RawWatchEvent {
    paths: Vec<PathBuf>,
    needs_full_refresh: bool,
    error: Option<String>,
}

/// Owns a recursive native watcher for one canonical project root.
pub struct WorkspaceWatcher {
    root: NormalizedPath,
    receiver: Receiver<RawWatchEvent>,
    suppression: WatchSuppression,
    _watcher: RecommendedWatcher,
}

/// Paths whose own change events must be ignored for a short window.
///
/// Some platforms report a metadata event whenever a directory or file is read, so the reader
/// (this IDE) would otherwise observe its own reads as external changes and refresh forever.
#[derive(Clone, Default)]
pub struct WatchSuppression {
    entries: Arc<Mutex<HashMap<PathBuf, Instant>>>,
}

impl WatchSuppression {
    /// Ignores change events for `paths` for the next `window`.
    pub fn suppress(&self, paths: impl IntoIterator<Item = PathBuf>, window: Duration) {
        let until = Instant::now() + window;
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        entries.retain(|_, expiry| *expiry > now);
        for path in paths {
            entries.insert(path, until);
        }
    }

    fn is_suppressed(&self, path: &Path) -> bool {
        let Ok(mut entries) = self.entries.lock() else {
            return false;
        };
        let now = Instant::now();
        entries.retain(|_, expiry| *expiry > now);
        entries.contains_key(path)
    }
}

impl WorkspaceWatcher {
    pub fn start(root: impl AsRef<Path>) -> Result<Self, WatchError> {
        let root = NormalizedPath::canonicalize_directory(root).map_err(WatchError::Path)?;
        let callback_root = root.as_path().to_path_buf();
        let (sender, receiver) = mpsc::channel();
        let suppression = WatchSuppression::default();
        let callback_suppression = suppression.clone();
        let config = Config::default()
            .with_follow_symlinks(false)
            .with_event_kinds(EventKindMask::CORE);
        let mut watcher = RecommendedWatcher::new(
            move |result: Result<notify::Event, notify::Error>| {
                let raw = match result {
                    Ok(event) => {
                        if !is_structural_change(&event.kind) {
                            return;
                        }
                        let had_no_paths = event.paths.is_empty();
                        let paths = event
                            .paths
                            .into_iter()
                            .filter_map(|path| normalize_event_path(&callback_root, path))
                            .filter(|path| !callback_suppression.is_suppressed(path))
                            .collect::<Vec<_>>();
                        if paths.is_empty() && !had_no_paths {
                            return;
                        }
                        RawWatchEvent {
                            paths,
                            needs_full_refresh: had_no_paths,
                            error: None,
                        }
                    }
                    Err(error) => RawWatchEvent {
                        paths: Vec::new(),
                        needs_full_refresh: true,
                        error: Some(error.to_string()),
                    },
                };
                let _ = sender.send(raw);
            },
            config,
        )
        .map_err(WatchError::Notify)?;
        watcher
            .watch(root.as_path(), RecursiveMode::Recursive)
            .map_err(WatchError::Notify)?;
        Ok(Self {
            root,
            receiver,
            suppression,
            _watcher: watcher,
        })
    }

    pub fn root(&self) -> &NormalizedPath {
        &self.root
    }

    /// Handle for ignoring the change events caused by this IDE's own reads.
    pub fn suppression(&self) -> WatchSuppression {
        self.suppression.clone()
    }

    /// Drains every native event currently queued without blocking.
    pub fn try_recv(&self) -> Result<Option<WatchBatch>, WatchError> {
        let first = match self.receiver.try_recv() {
            Ok(raw) => raw,
            Err(TryRecvError::Empty) => return Ok(None),
            Err(TryRecvError::Disconnected) => return Err(WatchError::Disconnected),
        };
        let mut batch = WatchBatch::default();
        batch.merge(first);
        loop {
            match self.receiver.try_recv() {
                Ok(raw) => batch.merge(raw),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return Err(WatchError::Disconnected),
            }
        }
        batch.deduplicate();
        Ok(Some(batch))
    }

    /// Waits for the first event, then coalesces paths until no event arrives for `settle`.
    /// This is blocking and should be called from a background/async blocking task.
    pub fn collect_changes(
        &self,
        initial_wait: Duration,
        settle: Duration,
    ) -> Result<Option<WatchBatch>, WatchError> {
        let first = match self.receiver.recv_timeout(initial_wait) {
            Ok(event) => event,
            Err(RecvTimeoutError::Timeout) => return Ok(None),
            Err(RecvTimeoutError::Disconnected) => return Err(WatchError::Disconnected),
        };
        let mut batch = WatchBatch::default();
        batch.merge(first);
        loop {
            match self.receiver.recv_timeout(settle) {
                Ok(event) => batch.merge(event),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => return Err(WatchError::Disconnected),
            }
        }
        batch.deduplicate();
        Ok(Some(batch))
    }
}

fn normalize_event_path(root: &Path, path: PathBuf) -> Option<PathBuf> {
    let normalized = if path.is_absolute() {
        normalize_lexically(&path)
    } else {
        normalize_lexically(&root.join(path))
    };
    normalized.starts_with(root).then_some(normalized)
}

#[derive(Debug)]
pub enum WatchError {
    Path(PathError),
    Notify(notify::Error),
    Disconnected,
}

/// Only structural changes belong in the tree: creating, removing, renaming and writing
/// content. Reads and pure metadata updates (access time, extended attributes, permissions)
/// reach us on macOS as `Modify(Metadata(..))` because the platform reports them through the
/// same channel, and reporting them would make every directory read look like a change.
fn is_structural_change(kind: &EventKind) -> bool {
    match kind {
        EventKind::Access(_) => false,
        EventKind::Modify(ModifyKind::Metadata(_)) => false,
        EventKind::Modify(ModifyKind::Data(_)) => true,
        EventKind::Modify(ModifyKind::Name(_)) => true,
        EventKind::Modify(_) => true,
        EventKind::Create(_) | EventKind::Remove(_) => true,
        _ => true,
    }
}

impl fmt::Display for WatchError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Path(error) => error.fmt(formatter),
            Self::Notify(error) => write!(formatter, "watcher error: {error}"),
            Self::Disconnected => formatter.write_str("watcher event channel disconnected"),
        }
    }
}

impl std::error::Error for WatchError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Path(error) => Some(error),
            Self::Notify(error) => Some(error),
            Self::Disconnected => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::is_structural_change;
    use notify::EventKind;
    use notify::event::{AccessKind, CreateKind, DataChange, MetadataKind, ModifyKind, RemoveKind};

    #[test]
    fn only_structural_changes_are_reported() {
        assert!(is_structural_change(&EventKind::Create(CreateKind::File)));
        assert!(is_structural_change(&EventKind::Remove(RemoveKind::File)));
        assert!(is_structural_change(&EventKind::Modify(ModifyKind::Data(
            DataChange::Content
        ))));
        assert!(is_structural_change(&EventKind::Modify(ModifyKind::Name(
            notify::event::RenameMode::Any
        ))));

        // Reads and metadata updates must never reach the tree as changes.
        assert!(!is_structural_change(&EventKind::Access(AccessKind::Read)));
        assert!(!is_structural_change(&EventKind::Modify(
            ModifyKind::Metadata(MetadataKind::AccessTime)
        )));
        assert!(!is_structural_change(&EventKind::Modify(
            ModifyKind::Metadata(MetadataKind::Extended)
        )));
    }
}
