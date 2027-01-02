mod approval_workflow;
mod async_merge;
mod fetch;
mod interactive;
mod merge_results;
mod notifications;
mod process;
mod state;

use std::{
    collections::HashSet,
    env::{self, VarError},
    io::IsTerminal as _,
    process::Command,
};

use camino::Utf8Path;
use chrono::{SubsecRound as _, Utc};
use console::style;
use error_stack::{Report, ResultExt as _};
use octocrab::Octocrab;

use self::state::ReviewState;
use crate::{
    cli::{Cli, GhAuthMode},
    error::AppError,
};

pub struct App {
    pub(crate) cli: Cli,
    pub(crate) octocrab: Octocrab,
    authenticated: bool,
}

impl App {
    pub async fn new(cli: Cli) -> Result<Option<Self>, Report<AppError>> {
        let interactive = std::io::stdin().is_terminal() && std::io::stdout().is_terminal();

        Self::initialize(
            cli,
            &ReviewState::path()?,
            interactive,
            || Self::offer_gh_auth(interactive::confirm_gh_auth_setup),
            interactive::choose_organizations,
        )
        .await
    }

    async fn initialize(
        mut cli: Cli,
        state_path: &Utf8Path,
        interactive: bool,
        setup_gh_auth: impl FnOnce() -> Result<Option<String>, Report<AppError>>,
        choose_orgs: impl AsyncFnOnce(Option<&Octocrab>) -> Result<Vec<String>, Report<AppError>>,
    ) -> Result<Option<Self>, Report<AppError>> {
        let mut state = ReviewState::load_from_path(state_path)?;
        let gh_preference = state.use_gh_auth_token();

        if cli.org.is_empty() && cli.repo.is_none() {
            if let Some(orgs) = state.default_orgs() {
                cli.org = orgs;
            } else if !interactive {
                return Err(Report::new(AppError::InvalidInput).attach(format!(
                    "No review target is configured. Run in a terminal to choose organizations. \
                     Use --org <owner> or --repo <owner>/<repository> for this run. \
                     Save defaults with --org <owner> --save-default-orgs. Configuration file: {state_path}."
                )));
            }
        }

        let setup = cli.org.is_empty() && cli.repo.is_none();
        let token = if matches!(cli.use_gh_auth_token, Some(GhAuthMode::Once))
            || gh_preference == Some(true)
        {
            Some(Self::gh_auth_token()?)
        } else if setup && gh_preference.is_none() {
            let token = setup_gh_auth()?;

            if token.is_some() {
                state.set_use_gh_auth_token(true);
            }

            token.or_else(|| env::var("GITHUB_TOKEN").ok())
        } else if let Ok(token) = env::var("GITHUB_TOKEN") {
            Some(token)
        } else if interactive && gh_preference.is_none() && !cli.dry_run {
            Self::offer_gh_auth(interactive::confirm_gh_auth_once)?
        } else {
            None
        };

        if token.is_none() && !cli.dry_run {
            return Err(Report::new(AppError::Initialization).attach(
                "GitHub authentication is required. Set GITHUB_TOKEN or sign in with `gh auth login`. \
                 Use --use-gh-auth-token for one run or --use-gh-auth-token=always to save the preference. \
                 Use --dry-run to preview public repositories without authentication.",
            ));
        }

        let authenticated = token.is_some();
        let mut builder = Octocrab::builder();

        if let Some(token) = token {
            builder = builder.personal_token(token);
        }

        let octocrab = builder
            .build()
            .change_context(AppError::Initialization)
            .attach("Failed to build Octocrab client")?;

        if setup {
            cli.org = choose_orgs(authenticated.then_some(&octocrab)).await?;

            if cli.org.is_empty() {
                println!("No organizations selected. Exiting.");
                return Ok(None);
            }

            Self::save_default_orgs(state_path, state, &cli.org)?;
        }

        Ok(Some(Self {
            cli,
            octocrab,
            authenticated,
        }))
    }

    fn offer_gh_auth(
        confirm: impl FnOnce() -> dialoguer::Result<bool>,
    ) -> Result<Option<String>, Report<AppError>> {
        let signed_in = Command::new("gh")
            .args(["auth", "status"])
            .output()
            .is_ok_and(|output| output.status.success());

        if !signed_in {
            return Ok(None);
        }

        let use_gh = confirm().change_context(AppError::Interactive)?;

        use_gh.then(Self::gh_auth_token).transpose()
    }

    fn gh_auth_token() -> Result<String, Report<AppError>> {
        let output = Command::new("gh")
            .args(["auth", "token"])
            .output()
            .change_context(AppError::Initialization)
            .attach("Failed to run 'gh auth token'")?;

        if !output.status.success() {
            return Err(Report::new(AppError::Initialization)
                .attach("`gh auth token` failed. Run `gh auth login` or use --use-gh-auth-token=never and set GITHUB_TOKEN."));
        }

        let token = String::from_utf8(output.stdout)
            .change_context(AppError::Initialization)?
            .trim()
            .to_string();

        if token.is_empty() {
            return Err(Report::new(AppError::Initialization)
                .attach("`gh auth token` returned an empty token. Run `gh auth login` or use --use-gh-auth-token=never and set GITHUB_TOKEN."));
        }

        Ok(token)
    }

    pub fn edit_config() -> Result<(), Report<AppError>> {
        let state_path = ReviewState::path()?;
        let editor = match env::var("EDITOR") {
            Ok(editor) => editor,
            Err(VarError::NotPresent) => {
                println!("EDITOR is not set. Configuration file: {}", state_path);
                return Ok(());
            }
            Err(err) => {
                return Err(Report::new(err)
                    .change_context(AppError::InvalidInput)
                    .attach("EDITOR must contain valid UTF-8"));
            }
        };
        let parts = shell_words::split(&editor)
            .change_context(AppError::InvalidInput)
            .attach("EDITOR contains invalid quoting")?;
        let (program, args) = parts
            .split_first()
            .filter(|(program, _)| !program.is_empty())
            .ok_or_else(|| Report::new(AppError::InvalidInput))
            .attach("EDITOR must contain an editor command")?;

        ReviewState::create_default_at_path(&state_path)?;

        let status = Command::new(program)
            .args(args)
            .arg(&state_path)
            .status()
            .change_context(AppError::EditConfig)
            .attach_with(|| format!("Failed to start editor: {}", editor))?;

        if !status.success() {
            return Err(
                Report::new(AppError::EditConfig).attach(format!("Editor exited with {}", status))
            );
        }

        Ok(())
    }

    pub fn update_settings(
        orgs: Option<Vec<String>>,
        gh_preference: Option<bool>,
    ) -> Result<(), Report<AppError>> {
        let state_path = ReviewState::path()?;
        let mut state = ReviewState::load_from_path(&state_path)?;

        if let Some(enabled) = gh_preference {
            state.set_use_gh_auth_token(enabled);
        }

        if let Some(orgs) = orgs {
            Self::save_default_orgs(&state_path, state, &orgs)?;
        } else {
            state.save_to_path(&state_path)?;
        }

        if let Some(enabled) = gh_preference {
            println!(
                "Saved use_gh_auth_token = {enabled} to {}",
                style(state_path).dim()
            );
        }

        Ok(())
    }

    fn save_default_orgs(
        state_path: &Utf8Path,
        mut state: ReviewState,
        orgs: &[String],
    ) -> Result<(), Report<AppError>> {
        state.set_default_orgs(orgs.to_vec());
        state.save_to_path(state_path)?;

        println!(
            "Saved default orgs to {}: {}",
            style(state_path).dim(),
            orgs.join(", ")
        );

        Ok(())
    }

    pub(crate) fn debug(&self, msg: &str) {
        if self.cli.verbose {
            eprintln!("DEBUG: {}", msg);
        }
    }

    pub async fn run(&self) -> Result<(), Report<AppError>> {
        self.run_with_state(&ReviewState::path()?).await
    }

    async fn run_with_state(&self, state_path: &Utf8Path) -> Result<(), Report<AppError>> {
        self.debug("Starting dependabot reviewer");

        // GitHub reports whole seconds. Include changes made while this review runs.
        let started_at = Utc::now().trunc_subsecs(0);
        self.debug(&format!("Reading state from {}", state_path));
        let state = ReviewState::load_from_path(state_path)?;

        let selected_repos = if let Some(repo) = &self.cli.repo {
            self.debug(&format!("Using specified repository: {}", repo));
            vec![repo.clone()]
        } else {
            let repo_counts = self.aggregate_repos_with_counts(&state).await?;

            if repo_counts.is_empty() {
                if self.cli.since_last_run {
                    println!("No new or updated open Dependabot PRs found.");
                } else {
                    println!("No open Dependabot PRs found in any repository.");
                }
                return Ok(());
            }

            if std::io::stdin().is_terminal() && std::io::stdout().is_terminal() {
                let repos = self.select_repository_interactive(repo_counts)?;
                if repos.is_empty() {
                    println!("No repositories selected. Exiting.");
                    return Ok(());
                }
                repos
            } else {
                println!("Repositories with open Dependabot PRs:");
                let mut repos: Vec<_> = repo_counts.into_iter().collect();
                repos.sort_by(|(_, a), (_, b)| b.cmp(a));
                for (repo, count) in repos {
                    println!("  {} ({} PRs)", repo, count);
                }
                println!();
                println!("To process a specific repository:");
                println!("  - Run with --repo owner/repo");
                println!("  - Or run in an interactive terminal to select from a list");
                return Ok(());
            }
        };

        let mut merged_pr_urls = HashSet::new();
        let result = self
            .process_repositories(
                &selected_repos,
                &mut merged_pr_urls,
                state,
                state_path,
                started_at,
            )
            .await;

        self.offer_notification_cleanup(&merged_pr_urls).await;

        result
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use camino::Utf8Path;
    use clap::Parser as _;

    use super::{App, ReviewState};
    use crate::cli::Cli;

    fn dry_run() -> Cli {
        Cli::try_parse_from(["dependabot-reviewer", "--dry-run"]).expect("test CLI")
    }

    fn test_dir(dir: &tempfile::TempDir) -> &Utf8Path {
        Utf8Path::from_path(dir.path()).expect("UTF-8 path")
    }

    #[tokio::test]
    async fn setup_saves_the_selection_and_skips_the_next_launch() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("new/state.toml");

        let first = App::initialize(
            dry_run(),
            &path,
            true,
            || Ok(None),
            async |_| Ok(vec!["first".into(), "second".into()]),
        )
        .await
        .expect("save defaults")
        .expect("continue with selected organizations");

        assert_eq!(first.cli.org, ["first", "second"]);
        assert!(first.cli.use_gh_auth_token.is_none());

        let next = App::initialize(
            dry_run(),
            &path,
            true,
            || Ok(None),
            async |_| Ok(Vec::new()),
        )
        .await
        .expect("load defaults")
        .expect("skip setup");

        assert_eq!(next.cli.org, first.cli.org);
    }

    #[tokio::test]
    async fn setup_uses_gh_for_discovery_and_saves_only_the_preference() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("state.toml");
        let app = App::initialize(
            dry_run(),
            &path,
            true,
            || Ok(Some("test-token".into())),
            async |client| {
                assert!(client.is_some());
                Ok(vec!["first".into()])
            },
        )
        .await
        .expect("complete setup")
        .expect("continue after setup");

        assert_eq!(app.cli.org, ["first"]);
        let config = fs::read_to_string(path).expect("read saved config");
        assert!(config.contains("use_gh_auth_token = true"));
        assert!(!config.contains("test-token"));
    }

    #[tokio::test]
    async fn never_skips_the_gh_prompt_during_organization_setup() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("state.toml");
        fs::write(&path, "[settings]\nuse_gh_auth_token = false\n").expect("write preference");
        let mut prompted = false;

        App::initialize(
            dry_run(),
            &path,
            true,
            || {
                prompted = true;
                Ok(None)
            },
            async |_| Ok(vec!["example".into()]),
        )
        .await
        .expect("complete setup")
        .expect("continue with the selected organization");

        assert!(!prompted);
        let state = ReviewState::load_from_path(&path).expect("load config");
        assert_eq!(state.use_gh_auth_token(), Some(false));
    }

    #[tokio::test]
    async fn cancelling_setup_leaves_missing_and_empty_files_unchanged() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("state.toml");

        for content in [None, Some("")] {
            if let Some(content) = content {
                fs::write(&path, content).expect("write config");
            }

            let app = App::initialize(
                dry_run(),
                &path,
                true,
                || Ok(Some("test-token".into())),
                async |_| Ok(Vec::new()),
            )
            .await
            .expect("cancel setup");

            assert!(app.is_none());
            assert_eq!(fs::read_to_string(&path).ok().as_deref(), content);
        }
    }

    #[tokio::test]
    async fn setup_preserves_review_history() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("state.toml");
        fs::write(
            &path,
            r#"
            [settings]
            default_orgs = []

            [[entries]]
            dep_type = "cargo"
            dep_name = "example"
            highest_approved_version = "1.0.0"
        "#,
        )
        .expect("write history");

        App::initialize(
            dry_run(),
            &path,
            true,
            || Ok(None),
            async |_| Ok(vec!["first".into()]),
        )
        .await
        .expect("save defaults")
        .expect("continue after setup");

        let state = ReviewState::load_from_path(&path).expect("load config");
        assert_eq!(state.default_orgs(), Some(vec!["first".into()]));
        assert_eq!(
            state.highest_approved_for("cargo", "example"),
            Some("1.0.0")
        );
    }

    #[tokio::test]
    async fn accepts_a_repository_without_default_organizations() {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = test_dir(&dir).join("state.toml");
        let mut cli = dry_run();
        cli.repo = Some("owner/repository".to_string());

        let app = App::initialize(cli, &path, true, || Ok(None), async |_| Ok(Vec::new()))
            .await
            .expect("repository target should not require a configured organization")
            .expect("explicit repository skips setup");

        assert_eq!(app.cli.repo.as_deref(), Some("owner/repository"));
    }
}
