use globset::{Glob, GlobMatcher};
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

/// Directories that stay hidden no matter which visibility rule matches them.
const PROTECTED_DIRECTORIES: &[&str] = &[".git", ".x-idea"];

/// System noise files that stay hidden everywhere regardless of visibility rules.
pub const DEFAULT_HIDDEN_FILES: &[&str] = &[".DS_Store"];

/// A validated, normalized project-relative visibility pattern.
///
/// Patterns are root anchored, use `/` as the only separator and are matched
/// case-sensitively on every platform. `**` is only accepted as a whole segment.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct RulePattern {
    normalized: String,
    segments: Vec<String>,
}

impl RulePattern {
    pub fn parse(value: impl AsRef<str>) -> Result<Self, FilterRuleError> {
        let raw = value.as_ref().trim();
        if raw.is_empty() {
            return Err(FilterRuleError::Empty);
        }
        if raw.contains('\\') {
            return Err(FilterRuleError::InvalidSeparator(raw.to_owned()));
        }
        if raw.starts_with('/') || raw.as_bytes().get(1).is_some_and(|second| *second == b':') {
            return Err(FilterRuleError::Absolute(raw.to_owned()));
        }
        if raw.starts_with('!') {
            return Err(FilterRuleError::InvalidPattern(raw.to_owned()));
        }

        let mut segments = Vec::new();
        for segment in raw.split('/') {
            match segment {
                "" | "." => {}
                ".." => return Err(FilterRuleError::ParentTraversal(raw.to_owned())),
                segment if segment.contains('\0') => {
                    return Err(FilterRuleError::InvalidComponent(segment.to_owned()));
                }
                segment => {
                    validate_segment(segment, raw)?;
                    segments.push(segment.to_owned());
                }
            }
        }
        if segments.is_empty() {
            return Err(FilterRuleError::Empty);
        }

        Ok(Self {
            normalized: segments.join("/"),
            segments,
        })
    }

    pub fn as_str(&self) -> &str {
        &self.normalized
    }

    fn compile(&self) -> Vec<CompiledSegment> {
        self.segments
            .iter()
            .map(|segment| {
                if segment == "**" {
                    return CompiledSegment::Recursive;
                }
                let glob = Glob::new(segment).expect("segments are validated on parse");
                CompiledSegment::Glob(glob.compile_matcher())
            })
            .collect()
    }

    /// The leading segments that contain no glob metacharacters.
    fn literal_prefix(&self) -> Vec<String> {
        self.segments
            .iter()
            .take_while(|segment| is_literal(segment))
            .cloned()
            .collect()
    }
}

impl fmt::Display for RulePattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.normalized)
    }
}

impl Serialize for RulePattern {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.normalized)
    }
}

impl<'de> Deserialize<'de> for RulePattern {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(value).map_err(de::Error::custom)
    }
}

fn validate_segment(segment: &str, pattern: &str) -> Result<(), FilterRuleError> {
    if segment.contains("**") && segment != "**" {
        return Err(FilterRuleError::InvalidPattern(pattern.to_owned()));
    }
    if segment.contains('{') || segment.contains('}') || segment.contains("[!") {
        return Err(FilterRuleError::InvalidPattern(pattern.to_owned()));
    }
    if segment != "**" && Glob::new(segment).is_err() {
        return Err(FilterRuleError::InvalidPattern(pattern.to_owned()));
    }
    Ok(())
}

fn is_literal(segment: &str) -> bool {
    !segment.contains(['*', '?', '[', ']', '!'])
}

#[derive(Clone, Debug)]
enum CompiledSegment {
    Recursive,
    Glob(GlobMatcher),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum RuleScope {
    Global,
    Project,
}

#[derive(Clone, Debug)]
struct CompiledRule {
    segments: Vec<CompiledSegment>,
    action: RuleAction,
    literal_prefix: Vec<String>,
    /// True when the pattern continues past the literal prefix, so that prefix names a
    /// directory that contains potential matches.
    literal_prefix_is_directory: bool,
    index: usize,
}

impl CompiledRule {
    fn new(rule: &FilterRule, index: usize) -> Self {
        let literal_prefix = rule.path.literal_prefix();
        Self {
            segments: rule.path.compile(),
            action: rule.action,
            literal_prefix_is_directory: literal_prefix.len() < rule.path.segments.len(),
            literal_prefix,
            index,
        }
    }

    /// A rule for a directory also decides its descendants.
    fn matches(&self, parts: &[String]) -> bool {
        (1..=parts.len()).any(|len| matches_segments(&self.segments, &parts[..len]))
    }
}

fn matches_segments(pattern: &[CompiledSegment], parts: &[String]) -> bool {
    match pattern.first() {
        None => parts.is_empty(),
        Some(CompiledSegment::Recursive) => {
            (0..=parts.len()).any(|skip| matches_segments(&pattern[1..], &parts[skip..]))
        }
        Some(CompiledSegment::Glob(matcher)) => {
            !parts.is_empty()
                && matcher.is_match(&parts[0])
                && matches_segments(&pattern[1..], &parts[1..])
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleAction {
    Show,
    Hide,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FilterRule {
    pub path: RulePattern,
    pub action: RuleAction,
}

impl FilterRule {
    pub fn new(path: impl AsRef<str>, action: RuleAction) -> Result<Self, FilterRuleError> {
        Ok(Self {
            path: RulePattern::parse(path)?,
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
    global_rules: Vec<CompiledRule>,
    project_rules: Vec<CompiledRule>,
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
            global_rules: global_rules
                .iter()
                .enumerate()
                .map(|(index, rule)| CompiledRule::new(rule, index))
                .collect(),
            project_rules: project_rules
                .iter()
                .enumerate()
                .map(|(index, rule)| CompiledRule::new(rule, index))
                .collect(),
        })
    }

    pub fn decision(&self, relative: &Path, is_dir: bool) -> FilterDecision {
        let parts = path_parts(relative);
        if parts.is_empty() {
            return FilterDecision {
                visibility: Visibility::Shown,
                source: FilterSource::None,
            };
        }
        if is_protected(&parts, is_dir) {
            return FilterDecision {
                visibility: Visibility::Hidden,
                source: FilterSource::BuiltIn,
            };
        }

        let mut decision = FilterDecision {
            visibility: Visibility::Shown,
            source: FilterSource::None,
        };

        if is_built_in_hidden(&parts, is_dir) {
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

        if let Some(action) = matching_action(&self.global_rules, &parts) {
            decision = FilterDecision {
                visibility: action.into(),
                source: FilterSource::GlobalRule,
            };
        }
        if let Some(action) = matching_action(&self.project_rules, &parts) {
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

    /// True when the directory must stay reachable so an explicitly shown descendant can be
    /// opened. Only literal ancestor prefixes count; `**` never triggers a discovery scan.
    pub fn exposes_descendant(&self, relative: &Path) -> bool {
        let parts = path_parts(relative);
        if parts.is_empty() || is_protected(&parts, true) {
            return false;
        }
        self.exposes_with(&self.global_rules, RuleScope::Global, &parts)
            || self.exposes_with(&self.project_rules, RuleScope::Project, &parts)
    }

    fn exposes_with(&self, rules: &[CompiledRule], scope: RuleScope, dir: &[String]) -> bool {
        rules.iter().any(|rule| {
            if rule.action != RuleAction::Show {
                return false;
            }
            let prefix = &rule.literal_prefix;
            let is_ancestor = prefix.len() > dir.len();
            let is_containing_directory =
                prefix.len() == dir.len() && rule.literal_prefix_is_directory;
            if !(is_ancestor || is_containing_directory)
                || !prefix
                    .iter()
                    .zip(dir)
                    .all(|(literal, part)| literal == part)
            {
                return false;
            }
            // A later rule in the same scope, or any project rule when this rule is global,
            // outranks the explicit show and keeps its ancestor hidden.
            let outranked_in_scope = rules[rule.index + 1..]
                .iter()
                .any(|later| later.action == RuleAction::Hide && later.matches(dir));
            let outranked_by_project = scope == RuleScope::Global
                && self
                    .project_rules
                    .iter()
                    .any(|later| later.action == RuleAction::Hide && later.matches(dir));
            !outranked_in_scope && !outranked_by_project
        })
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

fn matching_action(rules: &[CompiledRule], parts: &[String]) -> Option<RuleAction> {
    rules
        .iter()
        .rev()
        .find(|rule| rule.matches(parts))
        .map(|rule| rule.action)
}

fn path_parts(relative: &Path) -> Vec<String> {
    relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect()
}

fn is_protected(parts: &[String], is_dir: bool) -> bool {
    parts.iter().enumerate().any(|(index, part)| {
        let part_is_directory = index + 1 < parts.len() || is_dir;
        if part_is_directory {
            PROTECTED_DIRECTORIES.contains(&part.as_str())
        } else {
            DEFAULT_HIDDEN_FILES.contains(&part.as_str())
        }
    })
}

fn is_built_in_hidden(parts: &[String], is_dir: bool) -> bool {
    parts.iter().enumerate().any(|(index, part)| {
        let part_is_directory = index + 1 < parts.len() || is_dir;
        part_is_directory && DEFAULT_HIDDEN_DIRECTORIES.contains(&part.as_str())
    })
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FilterRuleError {
    Empty,
    Absolute(String),
    ParentTraversal(String),
    InvalidSeparator(String),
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
            Self::InvalidSeparator(path) => {
                write!(
                    formatter,
                    "filter path must use '/' as its separator: {path}"
                )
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
