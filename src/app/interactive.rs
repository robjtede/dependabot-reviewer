use std::collections::HashMap;

use dialoguer::{theme::ColorfulTheme, Confirm, Input, MultiSelect};
use error_stack::{Report, ResultExt as _};
use octocrab::Octocrab;

use super::App;
use crate::error::AppError;

pub(super) fn confirm_gh_auth_setup() -> dialoguer::Result<bool> {
    let theme = ColorfulTheme::default();
    eprintln!("`gh auth status` confirmed a valid GitHub login.");

    let use_gh = Confirm::with_theme(&theme)
        .with_prompt("Use GitHub CLI to authenticate now and on future runs?")
        .default(true)
        .interact()?;

    if !use_gh {
        eprintln!("To run dependabot-reviewer, set the GITHUB_TOKEN environment variable");
        eprintln!("or pass --use-gh-auth-token to use your GitHub CLI login.");
        eprintln!("You can use --dry-run without authentication for public repositories.");

        Input::<String>::with_theme(&theme)
            .with_prompt("Type OK to acknowledge")
            .validate_with(|input: &String| {
                if input.trim().eq_ignore_ascii_case("ok") {
                    Ok(())
                } else {
                    Err("Type OK to acknowledge the authentication requirements.")
                }
            })
            .interact_text()?;
    }

    Ok(use_gh)
}

pub(super) fn confirm_gh_auth_once() -> dialoguer::Result<bool> {
    Confirm::with_theme(&ColorfulTheme::default())
        .with_prompt("No GitHub token found. Use GitHub CLI for this run?")
        .default(true)
        .interact()
}

pub(super) async fn choose_organizations(
    client: Option<&Octocrab>,
) -> Result<Vec<String>, Report<AppError>> {
    println!("Choose the GitHub organizations to track. Your choices will be saved as defaults.");

    let orgs = match client {
        Some(client) => list_organizations(client).await.unwrap_or_else(|err| {
            eprintln!("Could not list GitHub organizations: {err}");
            Vec::new()
        }),
        None => Vec::new(),
    };

    let theme = ColorfulTheme::default();
    let mut selected = Vec::new();

    if !orgs.is_empty() {
        let choices = MultiSelect::with_theme(&theme)
            .with_prompt("Organizations (Space to select, Enter to confirm, Esc to cancel)")
            .items(&orgs)
            .item("Enter other organization names")
            .interact_opt()
            .change_context(AppError::Interactive)?
            .unwrap_or_default();

        selected.extend(choices.iter().filter_map(|&index| orgs.get(index)).cloned());

        if !choices.contains(&orgs.len()) {
            return Ok(selected);
        }
    }

    let input = Input::<String>::with_theme(&theme)
        .with_prompt("Organization names (comma-separated, blank to skip)")
        .allow_empty(true)
        .validate_with(|input: &String| {
            if organization_names(input).all(valid_org_name) {
                Ok(())
            } else {
                Err("Enter organization names such as rust-lang, separated by commas.")
            }
        })
        .interact_text()
        .change_context(AppError::Interactive)?;

    for name in organization_names(&input) {
        if !selected.iter().any(|org| org.eq_ignore_ascii_case(name)) {
            selected.push(name.to_owned());
        }
    }

    Ok(selected)
}

async fn list_organizations(client: &Octocrab) -> octocrab::Result<Vec<String>> {
    let page = client.current().list_orgs().per_page(100).send().await?;
    let mut orgs = client
        .all_pages(page)
        .await?
        .into_iter()
        .map(|org| org.login)
        .collect::<Vec<_>>();
    orgs.sort_by_cached_key(|org| org.to_ascii_lowercase());

    Ok(orgs)
}

fn organization_names(input: &str) -> impl Iterator<Item = &str> {
    input
        .split(',')
        .map(str::trim)
        .filter(|name| !name.is_empty())
}

fn valid_org_name(name: &str) -> bool {
    !name.starts_with('-')
        && !name.ends_with('-')
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-')
}

impl App {
    pub(crate) fn select_repository_interactive(
        &self,
        repo_counts: HashMap<String, usize>,
    ) -> Result<Vec<String>, Report<AppError>> {
        let mut items: Vec<String> = repo_counts
            .iter()
            .map(|(repo, count)| format!("{} ({} PRs)", repo, count))
            .collect();

        items.sort();

        if items.is_empty() {
            return Ok(Vec::new());
        }

        println!("Repositories with open Dependabot PRs:");
        println!();

        let selections = MultiSelect::with_theme(&ColorfulTheme::default())
            .with_prompt("Choose repositories (Space to select or deselect, Enter to confirm)")
            .items(&items)
            .interact()
            .change_context(AppError::Interactive)
            .attach("Interactive selection failed")?;

        Ok(selections
            .into_iter()
            .filter_map(|selection| items.get(selection))
            .filter_map(|selected| selected.split(" (").next())
            .map(ToOwned::to_owned)
            .collect())
    }
}
