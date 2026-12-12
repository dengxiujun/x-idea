use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PreviewTab {
    pub path: PathBuf,
    pub title: String,
}

impl PreviewTab {
    fn new(path: PathBuf) -> Self {
        let title = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string());
        Self { path, title }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct PreviewTabs {
    tabs: Vec<PreviewTab>,
    active: Option<usize>,
}

impl PreviewTabs {
    pub fn tabs(&self) -> &[PreviewTab] {
        &self.tabs
    }

    pub fn active_index(&self) -> Option<usize> {
        self.active
    }

    pub fn active_path(&self) -> Option<&Path> {
        self.active
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.path.as_path())
    }

    /// Opens a path once and always makes its existing or new tab active.
    pub fn open(&mut self, path: PathBuf) -> usize {
        let index = self
            .tabs
            .iter()
            .position(|tab| tab.path == path)
            .unwrap_or_else(|| {
                self.tabs.push(PreviewTab::new(path));
                self.tabs.len() - 1
            });
        self.active = Some(index);
        index
    }

    pub fn activate(&mut self, index: usize) -> Option<&Path> {
        if index >= self.tabs.len() {
            return None;
        }
        self.active = Some(index);
        Some(self.tabs[index].path.as_path())
    }

    /// Closes a tab and returns the active path that should be loaded next.
    /// Closing the active tab prefers its right neighbor, then its left neighbor.
    pub fn close(&mut self, index: usize) -> Option<&Path> {
        if index >= self.tabs.len() {
            return self.active_path();
        }

        let was_active = self.active == Some(index);
        self.tabs.remove(index);
        self.active = match (self.active, self.tabs.is_empty(), was_active) {
            (_, true, _) => None,
            (Some(_), false, true) => Some(index.min(self.tabs.len() - 1)),
            (Some(active), false, false) if active > index => Some(active - 1),
            (active, false, false) => active,
            (None, false, _) => None,
        };
        self.active_path()
    }

    pub fn clear(&mut self) {
        self.tabs.clear();
        self.active = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opening_the_same_file_reuses_its_tab() {
        let mut tabs = PreviewTabs::default();
        tabs.open(PathBuf::from("src/main.rs"));
        tabs.open(PathBuf::from("README.md"));
        let reused = tabs.open(PathBuf::from("src/main.rs"));

        assert_eq!(reused, 0);
        assert_eq!(tabs.tabs().len(), 2);
        assert_eq!(tabs.active_path(), Some(Path::new("src/main.rs")));
    }

    #[test]
    fn closing_active_tab_selects_right_then_left_neighbor() {
        let mut tabs = PreviewTabs::default();
        tabs.open(PathBuf::from("a"));
        tabs.open(PathBuf::from("b"));
        tabs.open(PathBuf::from("c"));
        tabs.activate(1);

        assert_eq!(tabs.close(1), Some(Path::new("c")));
        assert_eq!(tabs.active_index(), Some(1));
        assert_eq!(tabs.close(1), Some(Path::new("a")));
        assert_eq!(tabs.active_index(), Some(0));
    }

    #[test]
    fn closing_inactive_tab_preserves_active_file_and_adjusts_index() {
        let mut tabs = PreviewTabs::default();
        tabs.open(PathBuf::from("a"));
        tabs.open(PathBuf::from("b"));
        tabs.open(PathBuf::from("c"));

        assert_eq!(tabs.close(0), Some(Path::new("c")));
        assert_eq!(tabs.active_index(), Some(1));
    }

    #[test]
    fn closing_last_tab_leaves_no_active_file() {
        let mut tabs = PreviewTabs::default();
        tabs.open(PathBuf::from("only"));

        assert_eq!(tabs.close(0), None);
        assert!(tabs.tabs().is_empty());
        assert_eq!(tabs.active_index(), None);
    }
}
