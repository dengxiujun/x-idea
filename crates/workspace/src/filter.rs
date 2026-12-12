use globset::GlobBuilder;
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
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

        let normalized = components.join("/");
        validate_glob(&normalized)?;
        Ok(Self { normalized, components })
    }

    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    pub fn to_path_buf(&self) -> PathBuf {
        self.components.iter().collect()
    }

    fn matches(&self, relative: &Path) -> bool {
        let Ok(glob) = GlobBuilder::new(&self.normalized)
            .literal_separator(true)
            .case_insensitive(false)
            .build()
        else {
            return false;
        };
        let matcher = glob.compile_matcher();
        let rootless = self.normalized.strip_prefix("**/").and_then(|pattern| {
            GlobBuilder::new(pattern).literal_separator(true).case_insensitive(false).build().ok()
        });
        let rootless = rootless.map(|glob| glob.compile_matcher());
        let path = relative.to_string_lossy().replace('\\', "/");
        if matcher.is_match(&path) || rootless.as_ref().is_some_and(|matcher| matcher.is_match(&path)) {
            return true;
        }
        let mut ancestor = PathBuf::new();
        for component in relative.components() {
            let Component::Normal(component) = component else { continue };
            ancestor.push(component);
            let ancestor = ancestor.to_string_lossy().replace('\\', "/");
            if matcher.is_match(&ancestor) || rootless.as_ref().is_some_and(|matcher| matcher.is_match(&ancestor)) {
                return true;
            }
        }
        false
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

fn validate_glob(pattern: &str) -> Result<(), FilterRuleError> {
    if pattern.contains('\\') || pattern.starts_with('!') || pattern.contains('{') || pattern.contains('}') {
        return Err(FilterRuleError::InvalidPattern(pattern.to_owned()));
    }
    for segment in pattern.split('/') {
        if segment.contains("**") && segment != "**" {
            return Err(FilterRuleError::InvalidPattern(pattern.to_owned()));
        }
    }
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .case_insensitive(false)
        .build()
        .map(|_| ())
        .map_err(|_| FilterRuleError::InvalidPattern(pattern.to_owned()))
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
        if is_protected_directory(relative) {
            decision = FilterDecision {
                visibility: Visibility::Hidden,
                source: FilterSource::BuiltIn,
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
    rules.iter().rev().find_map(|rule| {
        rule.path.matches(relative)
            .then_some(rule.action)
    })
}

fn is_protected_directory(relative: &Path) -> bool {
    relative.components().any(|component| {
        matches!(component, Component::Normal(value) if value == ".git" || value == ".x-idea")
    })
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
    InvalidPattern(String),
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
            Self::InvalidPattern(pattern) => {
                write!(formatter, "invalid filter glob pattern: {pattern:?}")
            }
        }
    }
}

impl std::error::Error for FilterRuleError {}
