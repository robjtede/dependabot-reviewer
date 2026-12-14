use console::style;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CiStatus {
    Passing,
    Failing,
    Pending,
    NoChecks,
    Unavailable,
}

impl std::fmt::Display for CiStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CiStatus::Passing => write!(f, "passing"),
            CiStatus::Failing => write!(f, "failing"),
            CiStatus::Pending => write!(f, "pending"),
            CiStatus::NoChecks => write!(f, "no checks"),
            CiStatus::Unavailable => write!(f, "unavailable"),
        }
    }
}

impl CiStatus {
    pub(crate) fn blocks_approval(self, allow_non_passing_ci: bool) -> bool {
        self == Self::Unavailable || (self == Self::Failing && !allow_non_passing_ci)
    }

    pub fn icon(self) -> console::StyledObject<&'static str> {
        match self {
            CiStatus::Passing => style("✓").green(),
            CiStatus::Failing => style("✗").red(),
            CiStatus::Pending => style("●").yellow(),
            CiStatus::NoChecks => style("○").dim(),
            CiStatus::Unavailable => style("?").yellow(),
        }
    }
}
