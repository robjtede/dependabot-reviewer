use clap::{Parser, ValueEnum};

#[derive(Parser, Debug)]
#[command(name = "dependabot-reviewer")]
#[command(about = "Review and manage Dependabot PRs across repositories", long_about = None)]
pub struct Cli {
    /// GitHub organizations to search (can be used multiple times).
    #[arg(short, long)]
    pub org: Vec<String>,

    /// Persist the provided --org values as the default GitHub organizations.
    #[arg(long)]
    pub save_default_orgs: bool,

    /// Edit the configuration file with $EDITOR, then exit.
    #[arg(long, conflicts_with = "save_default_orgs")]
    pub edit_config: bool,

    /// Specific repository to process (owner/repo).
    #[arg(short, long)]
    pub repo: Option<String>,

    /// Only include PRs opened or updated since the last successful review of each repository.
    #[arg(long)]
    pub since_last_run: bool,

    /// Require confirmation before commenting on each PR.
    #[arg(short, long)]
    pub confirm: bool,

    /// Dry run - show what would be done without performing the selected action.
    #[arg(short, long)]
    pub dry_run: bool,

    /// Include mergeable PRs with non-passing optional checks.
    #[arg(long)]
    pub allow_non_passing_ci: bool,

    /// Use `gh auth token` once. With =always or =never, save the preference and exit.
    #[arg(
        long,
        value_enum,
        value_name = "MODE",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "once",
        conflicts_with = "edit_config"
    )]
    pub use_gh_auth_token: Option<GhAuthMode>,

    /// Enable verbose debug logging.
    #[arg(short, long)]
    pub verbose: bool,

    /// Action to apply to PRs. If omitted, prompts interactively.
    #[arg(short, long, value_enum)]
    pub action: Option<Action>,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum GhAuthMode {
    Once,
    Always,
    Never,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Action {
    OpenUnreviewedInBrowser,
    ApproveMerge,
    Close,
    Rebase,
    Recreate,
}

#[cfg(test)]
mod tests {
    use clap::Parser as _;

    use super::{Action, Cli, GhAuthMode};

    #[test]
    fn since_last_run_is_opt_in() {
        let all = Cli::try_parse_from(["dependabot-reviewer"]).expect("default CLI");
        let recent = Cli::try_parse_from(["dependabot-reviewer", "--since-last-run"])
            .expect("filter by last run");

        assert!(!all.since_last_run);
        assert!(recent.since_last_run);
    }

    #[test]
    fn edit_config_conflicts_with_save_default_orgs() {
        let error = Cli::try_parse_from([
            "dependabot-reviewer",
            "--edit-config",
            "--org",
            "example",
            "--save-default-orgs",
        ])
        .expect_err("editing and saving config should conflict");

        assert_eq!(error.kind(), clap::error::ErrorKind::ArgumentConflict);
    }

    #[test]
    fn parses_use_gh_auth_token() {
        let cli = Cli::try_parse_from(["dependabot-reviewer", "--use-gh-auth-token"])
            .expect("flag should parse");

        assert!(matches!(cli.use_gh_auth_token, Some(GhAuthMode::Once)));
    }

    #[test]
    fn parses_close_action() {
        let cli = Cli::try_parse_from(["dependabot-reviewer", "--action", "close"])
            .expect("close action should parse");

        assert!(matches!(cli.action, Some(Action::Close)));
    }
}
