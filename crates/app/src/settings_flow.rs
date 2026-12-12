use std::fmt;
use std::path::PathBuf;
use x_idea_workspace::{
    FilterRule, FilterRuleError, ProjectSettings, RuleAction, WorkspaceSettings,
};

/// Which settings file a save or failure belongs to.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scope {
    Global,
    Project,
}

impl Scope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "全局设置",
            Self::Project => "项目设置",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RuleEffect {
    Current,
    OverriddenLater,
    OverriddenByProject,
}

impl RuleEffect {
    pub fn label(self) -> &'static str {
        match self {
            Self::Current => "当前生效",
            Self::OverriddenLater => "被后续规则覆盖",
            Self::OverriddenByProject => "被项目规则覆盖",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum RuleDraftError {
    Invalid(FilterRuleError),
    Duplicate,
}

impl fmt::Display for RuleDraftError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let message = match self {
            Self::Invalid(FilterRuleError::Empty) => "请输入相对项目根的 glob。",
            Self::Invalid(FilterRuleError::Absolute(_)) => {
                "必须使用相对项目根的路径，不能输入绝对路径。"
            }
            Self::Invalid(FilterRuleError::ParentTraversal(_)) => "规则不能包含 ..。",
            Self::Invalid(FilterRuleError::InvalidSeparator(_)) => {
                "请使用 / 分隔路径，不能使用反斜杠。"
            }
            Self::Invalid(FilterRuleError::InvalidComponent(_)) => "规则包含无效路径字符。",
            Self::Invalid(FilterRuleError::InvalidPattern(_)) => {
                "glob 无效；仅支持 *、?、[] 与独占路径段的 **。"
            }
            Self::Duplicate => "相同模式和动作的规则已存在。",
        };
        formatter.write_str(message)
    }
}

pub fn build_rule(
    input: &str,
    action: RuleAction,
    existing: &[FilterRule],
) -> Result<FilterRule, RuleDraftError> {
    let rule = FilterRule::new(input, action).map_err(RuleDraftError::Invalid)?;
    if existing.iter().any(|candidate| candidate == &rule) {
        return Err(RuleDraftError::Duplicate);
    }
    Ok(rule)
}

pub fn rule_effect(
    scope: Scope,
    index: usize,
    global_rules: &[FilterRule],
    project_rules: &[FilterRule],
) -> RuleEffect {
    let rules = match scope {
        Scope::Global => global_rules,
        Scope::Project => project_rules,
    };
    let Some(rule) = rules.get(index) else {
        return RuleEffect::Current;
    };
    if rules[index + 1..]
        .iter()
        .any(|later| later.path == rule.path)
    {
        return RuleEffect::OverriddenLater;
    }
    if scope == Scope::Global
        && project_rules
            .iter()
            .any(|project| project.path == rule.path)
    {
        return RuleEffect::OverriddenByProject;
    }
    RuleEffect::Current
}

pub fn move_rule(rules: &mut Vec<FilterRule>, from: usize, to: usize) -> bool {
    if from >= rules.len() || to >= rules.len() || from == to {
        return false;
    }
    let rule = rules.remove(from);
    rules.insert(to, rule);
    true
}

/// One apply request, before any file has been written.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PendingSave {
    pub global: bool,
    pub project: bool,
}

impl PendingSave {
    pub fn is_empty(self) -> bool {
        !self.global && !self.project
    }
}

/// Results of an apply request: `None` means the scope was not written.
#[derive(Clone, Debug, Default)]
pub struct SaveOutcome {
    pub global: Option<Result<(), String>>,
    pub project: Option<Result<(), String>>,
}

impl SaveOutcome {
    pub fn global_ok(&self) -> bool {
        matches!(self.global, Some(Ok(())))
    }

    pub fn project_ok(&self) -> bool {
        matches!(self.project, Some(Ok(())))
    }

    /// True when every requested write succeeded.
    pub fn all_ok(&self) -> bool {
        self.global.as_ref().is_none_or(Result::is_ok)
            && self.project.as_ref().is_none_or(Result::is_ok)
    }

    /// Per-scope report lines, so one success never hides another failure.
    pub fn reports(&self) -> Vec<String> {
        let mut lines = Vec::new();
        match &self.global {
            Some(Ok(())) => lines.push(format!("{}已保存。", Scope::Global.label())),
            Some(Err(error)) => lines.push(format!("{}保存失败：{error}", Scope::Global.label())),
            None => {}
        }
        match &self.project {
            Some(Ok(())) => lines.push(format!("{}已保存。", Scope::Project.label())),
            Some(Err(error)) => lines.push(format!("{}保存失败：{error}", Scope::Project.label())),
            None => {}
        }
        lines
    }
}

/// Snapshot of the last persisted values plus the project context locked when the dialog opened.
#[derive(Clone, Debug)]
pub struct SettingsSession {
    id: u64,
    saved_global: WorkspaceSettings,
    saved_project: ProjectSettings,
    project_root: Option<PathBuf>,
}

impl SettingsSession {
    pub fn begin(
        id: u64,
        saved_global: WorkspaceSettings,
        saved_project: ProjectSettings,
        project_root: Option<PathBuf>,
    ) -> Self {
        Self {
            id,
            saved_global,
            saved_project,
            project_root,
        }
    }

    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn project_root(&self) -> Option<&PathBuf> {
        self.project_root.as_ref()
    }

    pub fn global_dirty(&self, draft: &WorkspaceSettings) -> bool {
        draft != &self.saved_global
    }

    pub fn project_dirty(&self, draft: &ProjectSettings) -> bool {
        self.project_root.is_some() && draft != &self.saved_project
    }

    pub fn is_dirty(&self, global: &WorkspaceSettings, project: &ProjectSettings) -> bool {
        self.global_dirty(global) || self.project_dirty(project)
    }

    /// Everything the dialog must write for the current draft.
    pub fn pending(&self, global: &WorkspaceSettings, project: &ProjectSettings) -> PendingSave {
        PendingSave {
            global: self.global_dirty(global),
            project: self.project_dirty(project),
        }
    }

    /// A successful write becomes the new cancel baseline for that scope only.
    pub fn commit_global(&mut self, saved: &WorkspaceSettings) {
        self.saved_global = saved.clone();
    }

    pub fn commit_project(&mut self, saved: &ProjectSettings) {
        self.saved_project = saved.clone();
    }

    /// Values a cancel restores. Failed scopes stay dirty and keep the user's draft.
    pub fn restored(&self) -> (WorkspaceSettings, ProjectSettings) {
        (self.saved_global.clone(), self.saved_project.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft_global(theme: bool) -> WorkspaceSettings {
        let mut settings = WorkspaceSettings::default();
        if theme {
            settings.ui.theme = x_idea_workspace::ThemePreference::Dark;
        }
        settings
    }

    #[test]
    fn dirty_tracks_each_scope_separately() {
        let session = SettingsSession::begin(
            1,
            WorkspaceSettings::default(),
            ProjectSettings::default(),
            Some(PathBuf::from("/project")),
        );
        let unchanged = WorkspaceSettings::default();
        assert!(!session.is_dirty(&unchanged, &ProjectSettings::default()));

        let changed = draft_global(true);
        assert!(session.global_dirty(&changed));
        assert_eq!(
            session.pending(&changed, &ProjectSettings::default()),
            PendingSave {
                global: true,
                project: false
            }
        );

        let mut project = ProjectSettings::default();
        project.rules = vec![
            x_idea_workspace::FilterRule::new("build", x_idea_workspace::RuleAction::Hide).unwrap(),
        ];
        assert!(session.project_dirty(&project));
    }

    #[test]
    fn project_scope_is_never_dirty_without_a_locked_project() {
        let session = SettingsSession::begin(
            1,
            WorkspaceSettings::default(),
            ProjectSettings::default(),
            None,
        );
        let mut project = ProjectSettings::default();
        project.rules = vec![
            x_idea_workspace::FilterRule::new("build", x_idea_workspace::RuleAction::Hide).unwrap(),
        ];
        assert!(!session.project_dirty(&project));
    }

    #[test]
    fn committing_one_scope_keeps_the_other_dirty() {
        let mut session = SettingsSession::begin(
            1,
            WorkspaceSettings::default(),
            ProjectSettings::default(),
            Some(PathBuf::from("/project")),
        );
        let new_global = draft_global(true);
        session.commit_global(&new_global);
        assert!(!session.global_dirty(&new_global));

        let mut project = ProjectSettings::default();
        project.rules = vec![
            x_idea_workspace::FilterRule::new("build", x_idea_workspace::RuleAction::Hide).unwrap(),
        ];
        assert!(session.project_dirty(&project));
        let (restored_global, restored_project) = session.restored();
        assert_eq!(restored_global, new_global);
        assert_eq!(restored_project, ProjectSettings::default());
    }

    #[test]
    fn reports_list_each_scope_and_never_hide_a_failure() {
        let outcome = SaveOutcome {
            global: Some(Ok(())),
            project: Some(Err("no write access".to_owned())),
        };
        assert!(!outcome.all_ok());
        assert!(outcome.global_ok());
        assert!(!outcome.project_ok());
        let lines = outcome.reports();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("全局设置已保存"));
        assert!(lines[1].contains("项目设置保存失败"));

        let partial = SaveOutcome {
            global: Some(Ok(())),
            project: None,
        };
        assert!(partial.all_ok());
        assert_eq!(partial.reports().len(), 1);
    }

    #[test]
    fn rule_builder_validates_and_only_rejects_exact_duplicates() {
        let hide = FilterRule::new("**/*.log", RuleAction::Hide).unwrap();
        let existing = vec![hide.clone()];
        assert_eq!(
            build_rule("**/*.log", RuleAction::Hide, &existing),
            Err(RuleDraftError::Duplicate)
        );
        assert_eq!(
            build_rule("**/*.log", RuleAction::Show, &existing)
                .unwrap()
                .action,
            RuleAction::Show
        );
        assert!(matches!(
            build_rule(r"build\\**", RuleAction::Hide, &[]),
            Err(RuleDraftError::Invalid(FilterRuleError::InvalidSeparator(
                _
            )))
        ));
    }

    #[test]
    fn rule_effect_reports_only_provable_same_pattern_overrides() {
        let global = vec![
            FilterRule::new("**/*.log", RuleAction::Hide).unwrap(),
            FilterRule::new("**/*.log", RuleAction::Show).unwrap(),
            FilterRule::new("build/**", RuleAction::Show).unwrap(),
        ];
        let project = vec![FilterRule::new("build/**", RuleAction::Hide).unwrap()];
        assert_eq!(
            rule_effect(Scope::Global, 0, &global, &project),
            RuleEffect::OverriddenLater
        );
        assert_eq!(
            rule_effect(Scope::Global, 1, &global, &project),
            RuleEffect::Current
        );
        assert_eq!(
            rule_effect(Scope::Global, 2, &global, &project),
            RuleEffect::OverriddenByProject
        );
        assert_eq!(
            rule_effect(Scope::Project, 0, &global, &project),
            RuleEffect::Current
        );
    }

    #[test]
    fn moving_rules_preserves_order_and_rejects_invalid_indices() {
        let mut rules = vec![
            FilterRule::new("a", RuleAction::Hide).unwrap(),
            FilterRule::new("b", RuleAction::Hide).unwrap(),
            FilterRule::new("c", RuleAction::Hide).unwrap(),
        ];
        assert!(move_rule(&mut rules, 0, 2));
        assert_eq!(
            rules
                .iter()
                .map(|rule| rule.path.as_str())
                .collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );
        assert!(!move_rule(&mut rules, 2, 2));
        assert!(!move_rule(&mut rules, 3, 0));
    }
}

/// Navigation search: empty query matches everything, otherwise a case-insensitive substring of
/// the item's keywords.
pub fn search_matches(query: &str, keywords: &str) -> bool {
    let query = query.trim().to_lowercase();
    query.is_empty() || keywords.to_lowercase().contains(&query)
}

#[cfg(test)]
mod search_tests {
    use super::search_matches;

    #[test]
    fn empty_query_keeps_every_item() {
        assert!(search_matches("", "外观 theme appearance"));
        assert!(search_matches("   ", "外观"));
    }

    #[test]
    fn matches_labels_and_english_keywords_case_insensitively() {
        assert!(search_matches("可见", "文件可见性 visibility rules"));
        assert!(search_matches("THEME", "外观 theme"));
        assert!(!search_matches("plugin", "外观 theme"));
    }
}
