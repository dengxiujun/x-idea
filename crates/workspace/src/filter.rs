use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::cmp::Ordering;
use std::fmt;
use std::path::{Component, Path, PathBuf};

pub const DEFAULT_HIDDEN_DIRECTORIES: &[&str] = &[
    ".git",
    "target",
    "build",
    "out",
    ".gradle",
    ".idea",
    "node_modules",
];

/// A validated, normalized project-relative directory path.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RelativeDirectoryPath {
    normalized: String,
    components: Vec<String>,
}

impl RelativeDirectoryPath {
    pub fn parse(value: impl AsRef<str>) -> Result<Self, FilterRuleError> {
        let value = value.as_ref().trim();
        if value.is_empty() {
            return Err(FilterRuleError::Empty);
        }
        if value.starts_with('/')
            || value.starts_with('\\')
            || value
                .as_bytes()
                .get(1)
                .is_some_and(|second| *second == b':')
        {
            return Err(FilterRuleError::Absolute(value.to_owned()));
        }

        let mut components = Vec::new();
        for component in value.split(['/', '\\']) {
            match component {
                "" | "." => {}
                ".." => return Err(FilterRuleError::ParentTraversal(value.to_owned())),
                component if component.contains('\0') => {
                    return Err(FilterRuleError::InvalidComponent(component.to_owned()));
                }
                component => components.push(component.to_owned()),
            }
        }
        if components.is_empty() {
            return Err(FilterRuleError::Empty);
        }

        Ok(Self {
            normalized: components.join("/"),
            components,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    pub fn to_path_buf(&self) -> PathBuf {
        self.components.iter().collect()
    }

    fn match_depth(&self, relative: &Path) -> Option<usize> {
        let path_components = relative
            .components()
            .filter_map(|component| match component {
                Component::Normal(value) => value.to_str(),
                _ => None,
            })
            .collect::<Vec<_>>();
        if path_components.len() < self.components.len() {
            return None;
        }
        self.components
            .iter()
            .zip(path_components)
            .all(|(rule, path)| component_eq(rule, path))
            .then_some(self.components.len())
    }
}

impl fmt::Display for RelativeDirectoryPath {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.normalized)
    }
}

impl Serialize for RelativeDirectoryPath {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.normalized)
    }
}

impl<'de> Deserialize<'de> for RelativeDirectoryPath {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(value).map_err(de::Error::custom)
    }
}

#[cfg(windows)]
fn component_eq(left: &str, right: &str) -> bool {
    left.eq_ignore_ascii_case(right)
}

#[cfg(not(windows))]
fn component_eq(left: &str, right: &str) -> bool {
    left == right
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Show,
    Hide,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FilterRule {
    pub path: RelativeDirectoryPath,
    pub action: RuleAction,
}

impl FilterRule {
    pub fn new(path: impl AsRef<str>, action: RuleAction) -> Result<Self, FilterRuleError> {
        Ok(Self {
            path: RelativeDirectoryPath::parse(path)?,
            action,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Visibility {
    Shown,
    Hidden,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterSource {
    None,
    BuiltIn,
    Gitignore,
    GlobalRule,
    ProjectRule,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FilterDecision {
    pub visibility: Visibility,
    pub source: FilterSource,
}

/// Evaluates built-ins and the root `.gitignore`, followed by global and project rules.
pub struct FilterEngine {
    root: PathBuf,
    gitignore: Gitignore,
    global_rules: Vec<FilterRule>,
    project_rules: Vec<FilterRule>,
}

impl FilterEngine {
    pub fn new(
        root: impl AsRef<Path>,
        global_rules: Vec<FilterRule>,
        project_rules: Vec<FilterRule>,
    ) -> Result<Self, ignore::Error> {
        let root = root.as_ref().to_path_buf();
        let mut builder = GitignoreBuilder::new(&root);
        let _parse_warning = builder.add(root.join(".gitignore"));
        let gitignore = builder.build()?;
        Ok(Self {
            root,
            gitignore,
            global_rules,
            project_rules,
        })
    }

    pub fn decision(&self, relative: &Path, is_dir: bool) -> FilterDecision {
        let mut decision = FilterDecision {
            visibility: Visibility::Shown,
            source: FilterSource::None,
        };

        if is_built_in_hidden(relative, is_dir) {
            decision = FilterDecision {
                visibility: Visibility::Hidden,
                source: FilterSource::BuiltIn,
            };
        }

        let absolute = self.root.join(relative);
        if self
            .gitignore
            .matched_path_or_any_parents(&absolute, is_dir)
            .is_ignore()
        {
            decision = FilterDecision {
                visibility: Visibility::Hidden,
                source: FilterSource::Gitignore,
            };
        }

        if let Some(action) = matching_action(&self.global_rules, relative) {
            decision = FilterDecision {
                visibility: action.into(),
                source: FilterSource::GlobalRule,
            };
        }
        if let Some(action) = matching_action(&self.project_rules, relative) {
            decision = FilterDecision {
                visibility: action.into(),
                source: FilterSource::ProjectRule,
            };
        }
        decision
    }

    pub fn is_visible(&self, relative: &Path, is_dir: bool) -> bool {
        self.decision(relative, is_dir).visibility == Visibility::Shown
    }
}

impl From<RuleAction> for Visibility {
    fn from(action: RuleAction) -> Self {
        match action {
            RuleAction::Show => Self::Shown,
            RuleAction::Hide => Self::Hidden,
        }
    }
}

fn matching_action(rules: &[FilterRule], relative: &Path) -> Option<RuleAction> {
    rules
        .iter()
        .filter_map(|rule| {
            rule.path
                .match_depth(relative)
                .map(|depth| (depth, rule.action))
        })
        .max_by(|left, right| match left.0.cmp(&right.0) {
            Ordering::Equal => action_priority(left.1).cmp(&action_priority(right.1)),
            ordering => ordering,
        })
        .map(|(_, action)| action)
}

fn action_priority(action: RuleAction) -> u8 {
    match action {
        RuleAction::Hide => 0,
        RuleAction::Show => 1,
    }
}

fn is_built_in_hidden(relative: &Path, is_dir: bool) -> bool {
    let components = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => value.to_str(),
            _ => None,
        })
        .collect::<Vec<_>>();

    components.iter().enumerate().any(|(index, component)| {
        let component_is_directory = index + 1 < components.len() || is_dir;
        component_is_directory
            && DEFAULT_HIDDEN_DIRECTORIES
                .iter()
                .any(|hidden| component_eq(hidden, component))
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilterRuleError {
    Empty,
    Absolute(String),
    ParentTraversal(String),
    InvalidComponent(String),
}

impl fmt::Display for FilterRuleError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Empty => formatter.write_str("filter path must not be empty"),
            Self::Absolute(path) => {
                write!(formatter, "filter path must be project-relative: {path}")
            }
            Self::ParentTraversal(path) => {
                write!(formatter, "filter path must not contain '..': {path}")
            }
            Self::InvalidComponent(component) => {
                write!(formatter, "invalid filter path component: {component:?}")
            }
        }
    }
}

impl std::error::Error for FilterRuleError {}
