use console::style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiStatus {
    Passing,
    OptionalFailures,
    Blocked,
}

impl CiStatus {
    // GitHub evaluates the base branch rules, including checks that have not reported yet.
    pub(crate) fn from_merge_state(state: &str, is_draft: bool) -> Option<Self> {
        match state {
            _ if is_draft => Some(Self::Blocked),
            "CLEAN" | "HAS_HOOKS" => Some(Self::Passing),
            "UNSTABLE" => Some(Self::OptionalFailures),
            "BLOCKED" | "BEHIND" | "DIRTY" | "DRAFT" => Some(Self::Blocked),
            _ => None,
        }
    }

    pub(crate) fn allows_approval(self, include_failing_ci: bool) -> bool {
        self == Self::Passing || (include_failing_ci && self == Self::OptionalFailures)
    }

    pub(crate) fn icon(self) -> console::StyledObject<&'static str> {
        match self {
            Self::Passing => style("✓").green(),
            Self::OptionalFailures => style("!").yellow(),
            Self::Blocked => style("✗").red(),
        }
    }
}

impl std::fmt::Display for CiStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Passing => "mergeable, CI green",
            Self::OptionalFailures => "mergeable, optional checks not passing",
            Self::Blocked => "merge blocked by GitHub",
        })
    }
}
