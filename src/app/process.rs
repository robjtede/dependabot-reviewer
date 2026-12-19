mod approval;
mod browser;
mod dry_run;
mod merge_batch;
mod rebase;
mod review;
mod status_rows;
mod updates;

#[cfg(test)]
mod test_support;

use std::{
    collections::{HashMap, HashSet},
    io::IsTerminal as _,
    process::Command,
};

use console::style;
use dialoguer::{theme::ColorfulTheme, Confirm, Select};
use error_stack::{Report, ResultExt as _};
use futures_buffered::BufferedStreamExt;
use futures_util::StreamExt as _;
use octocrab::params::pulls::State as PullRequestState;

use self::{
    approval::{preferred_merge_method, ApprovalOutcome},
    merge_batch::{finish_cancelled_merge, finish_merge_batch, process_merge_batch, MergeSkipped},
    rebase::select_rebase_items,
    review::{failing_ci_agent_prompt, review_badges},
    status_rows::{should_render_status_rows, PrStatusRows},
    updates::{monitor_updates, PendingUpdate},
};
use super::{
    merge_results::{
        fetch_merge_progress, monitor_submitted_merges, MergeProgress, MergeWaitCancelled,
    },
    state::ReviewState,
    App,
};
use crate::{
    cli::Action,
    error::AppError,
    github::{CiStatus, PrInfo},
};

struct ReviewItem {
    repo: String,
    owner: String,
    repo_name: String,
    pr: PrInfo,
}

#[derive(Clone, Copy)]
enum Request {
    Comment(&'static str),
    Close,
}

#[derive(Clone, Copy)]
enum PromptChoice {
    Refresh,
    PrintFailingCiPrompt,
    ApproveMergeIncludingNonPassingCi,
    Action(Action),
}

impl App {
    pub(crate) async fn process_repositories(
        &self,
        repos: &[String],
        merged_pr_urls: &mut HashSet<String>,
    ) -> Result<(), Report<AppError>> {
        let state_path = ReviewState::default_path()?;
        self.debug(&format!("Reading state from {}", state_path));
        let mut review_state = ReviewState::load_from_path(&state_path)?;

        let mut opened = HashMap::new();
        loop {
            println!(
                "Fetching PRs from {} {}",
                repos.len(),
                if repos.len() == 1 {
                    "repository"
                } else {
                    "repositories"
                }
            );

            let mut review_items = Vec::new();
            for repo in repos {
                let (owner, repo_name) = repo
                    .split_once('/')
                    .ok_or_else(|| Report::new(AppError::InvalidInput))
                    .attach_with(|| format!("Invalid repo format: {}", repo))?;

                let prs = self.fetch_dependabot_prs_for_repo(repo).await?;
                review_items.extend(prs.into_iter().map(|pr| ReviewItem {
                    repo: repo.clone(),
                    owner: owner.to_string(),
                    repo_name: repo_name.to_string(),
                    pr,
                }));
            }

            review_items.sort_by(|a, b| {
                a.repo
                    .cmp(&b.repo)
                    .then_with(|| b.pr.number.cmp(&a.pr.number))
            });

            if review_items.is_empty() {
                println!("  No open Dependabot PRs found in the selected repositories.");
                return Ok(());
            }

            let targets = browser::unreviewed(&review_items, &review_state);
            self.show_review(&review_items, &review_state, targets.len())
                .await?;

            let (action, allow_non_passing_ci) = match self.choose_action(&review_items)? {
                PromptChoice::Refresh => {
                    println!();
                    continue;
                }
                PromptChoice::PrintFailingCiPrompt => {
                    match failing_ci_agent_prompt(&review_items) {
                        Some(prompt) => println!("{}", prompt),
                        None => println!("  No Dependabot PRs have failing CI."),
                    }
                    return Ok(());
                }
                PromptChoice::ApproveMergeIncludingNonPassingCi => (Action::ApproveMerge, true),
                PromptChoice::Action(action) => (action, self.cli.allow_non_passing_ci),
            };

            match action {
                Action::OpenUnreviewedInBrowser => {
                    if targets.is_empty() {
                        println!("  No unreviewed PRs to open.");
                    }
                    for item in targets {
                        if self.cli.dry_run {
                            item.preview("open in browser");
                        } else {
                            item.open()?;
                            opened.insert(item.pr.api_url.clone(), item.pr.head_sha.clone());
                        }
                    }
                }
                Action::ApproveMerge => {
                    review_items.retain(|item| {
                        let ci = item.pr.ci_status;
                        if ci.blocks_approval(allow_non_passing_ci) {
                            if self.cli.dry_run {
                                item.preview(&format!("skip (CI {ci})"));
                            } else {
                                println!("  {}#{}: Skipped (CI {ci})", item.repo, item.pr.number);
                            }
                            return false;
                        }
                        true
                    });
                    if !review_items.is_empty() {
                        if !self.cli.dry_run
                            && std::io::stdin().is_terminal()
                            && std::io::stdout().is_terminal()
                            && !browser::ready_to_approve(&review_items, &review_state, &opened)?
                        {
                            println!("No approvals submitted.");
                            return Ok(());
                        }

                        self.approve_batch(
                            &review_items,
                            allow_non_passing_ci,
                            &mut review_state,
                            &state_path,
                            merged_pr_urls,
                        )
                        .await?;
                    }
                }
                Action::Close => self.apply_requests(&review_items, Request::Close).await?,
                Action::Rebase | Action::Recreate => {
                    if matches!(action, Action::Rebase) && self.cli.action.is_none() {
                        review_items = select_rebase_items(review_items)?;

                        if review_items.is_empty() {
                            println!("  No PRs selected for rebase.");
                            println!();
                            continue;
                        }
                    }

                    let comment = if matches!(action, Action::Rebase) {
                        "@dependabot rebase"
                    } else {
                        "@dependabot recreate"
                    };
                    if self.cli.confirm && !self.cli.dry_run {
                        if !std::io::stdin().is_terminal() {
                            return Err(Report::new(AppError::Interactive).attach(
                                "--confirm requires an interactive terminal. No comments sent.",
                            ));
                        }
                        let mut confirmed = Vec::new();
                        for item in review_items {
                            if Confirm::with_theme(&ColorfulTheme::default())
                                .with_prompt(format!(
                                    "Post {comment} on {}#{}?",
                                    item.repo, item.pr.number
                                ))
                                .default(false)
                                .interact()
                                .change_context(AppError::Interactive)?
                            {
                                confirmed.push(item);
                            }
                        }
                        review_items = confirmed;
                    }
                    if !review_items.is_empty() {
                        self.apply_requests(&review_items, Request::Comment(comment))
                            .await?;
                    }
                }
            }

            if self.cli.action.is_some()
                || !matches!(
                    action,
                    Action::OpenUnreviewedInBrowser | Action::Rebase | Action::Recreate
                )
            {
                return Ok(());
            }

            println!();
        }
    }

    async fn show_review(
        &self,
        review_items: &[ReviewItem],
        review_state: &ReviewState,
        unread: usize,
    ) -> Result<(), Report<AppError>> {
        let pending_statuses = self.fetch_pending_review_statuses(review_items).await?;

        println!(
            "  Open PRs: {} · Unreviewed updates: {unread}",
            review_items.len()
        );
        let mut current_repo: Option<&str> = None;
        for item in review_items {
            if current_repo != Some(item.repo.as_str()) {
                println!("  {}", style(&item.repo).bold());
                current_repo = Some(item.repo.as_str());
            }

            let previously_reviewed = item
                .pr
                .dep_update
                .as_ref()
                .map(|dep_update| review_state.is_previously_reviewed(dep_update))
                .unwrap_or(false);
            let pending_status = pending_statuses
                .get(item.repo.as_str())
                .and_then(|statuses| statuses.get(&item.pr.number));
            let badges = review_badges(previously_reviewed, pending_status);

            println!(
                "    {} #{}: {} [{}]\n        {}",
                item.pr.ci_status.icon(),
                item.pr.number,
                item.pr.title,
                badges,
                style(&item.pr.url).dim()
            );
            if item.pr.ci_status == CiStatus::Unavailable {
                println!("      CI unavailable. Approval blocked.");
            }
            if item.pr.dep_update.is_none() {
                println!(
                    "      {}",
                    style("Cannot identify a single update. Review this PR separately.").dim()
                );
            }
            println!();
        }

        Ok(())
    }

    fn choose_action(&self, review_items: &[ReviewItem]) -> Result<PromptChoice, Report<AppError>> {
        if let Some(action) = self.cli.action {
            return Ok(PromptChoice::Action(action));
        }
        let mut choices = vec![
            (
                "Approve + Merge",
                PromptChoice::Action(Action::ApproveMerge),
            ),
            (
                "Open Unreviewed in Browser",
                PromptChoice::Action(Action::OpenUnreviewedInBrowser),
            ),
        ];

        if review_items
            .iter()
            .any(|item| matches!(item.pr.ci_status, CiStatus::Failing | CiStatus::Pending))
        {
            choices.push((
                "Approve + Merge (including failing and pending CI)",
                PromptChoice::ApproveMergeIncludingNonPassingCi,
            ));
        }

        choices.extend([
            ("Rebase", PromptChoice::Action(Action::Rebase)),
            ("Recreate", PromptChoice::Action(Action::Recreate)),
            ("Close", PromptChoice::Action(Action::Close)),
        ]);

        if review_items
            .iter()
            .any(|item| item.pr.ci_status == CiStatus::Failing)
        {
            choices.push((
                "Print Agent Prompt for Failing CI",
                PromptChoice::PrintFailingCiPrompt,
            ));
        }
        choices.push(("Refresh PR State", PromptChoice::Refresh));

        let items: Vec<_> = choices.iter().map(|(label, _)| *label).collect();
        let selection = Select::with_theme(&ColorfulTheme::default())
            .with_prompt("Choose action to apply to these PRs")
            .items(&items)
            .default(0)
            .interact()
            .change_context(AppError::ActionSelection)
            .attach("Action selection failed")?;
        choices
            .get(selection)
            .map(|(_, choice)| *choice)
            .ok_or_else(|| {
                Report::new(AppError::ActionSelection).attach(format!(
                    "Action selection {selection} is outside the available options"
                ))
            })
    }

    async fn apply_requests(
        &self,
        items: &[ReviewItem],
        request: Request,
    ) -> Result<(), Report<AppError>> {
        if self.cli.dry_run {
            for item in items {
                match request {
                    Request::Comment(body) => item.preview(&format!("post {body}")),
                    Request::Close => item.preview("close"),
                }
            }
            return Ok(());
        }

        let rows = self.status_rows(items);
        let (updates, receiver) = tokio::sync::mpsc::unbounded_channel();
        let submit = async {
            let requests = items.iter().map(|item| async move {
                let result = match request {
                    Request::Comment(body) => {
                        PendingUpdate::post(&self.octocrab, item, &item.pr.head_sha, body)
                            .await
                            .map(Some)
                    }
                    Request::Close => self
                        .close_pull_request(&item.owner, &item.repo_name, item.pr.number)
                        .await
                        .map(|()| None),
                };
                (item, result)
            });

            let mut stream = futures_util::stream::iter(requests).buffered_unordered(5);
            let mut result = Ok(());
            while let Some((item, outcome)) = stream.next().await {
                match outcome {
                    Ok(Some(update)) => updates
                        .send(update)
                        .change_context(AppError::Comment)
                        .attach("Could not track the Dependabot request")?,
                    Ok(None) => {
                        if let Some(rows) = &rows {
                            rows.finish_success(&item.repo, item.pr.number, "Closed");
                        } else {
                            println!("  {}#{}: Closed", item.repo, item.pr.number);
                        }
                    }
                    Err(error) => {
                        if let Some(rows) = &rows {
                            rows.complete(&item.repo, item.pr.number, "Request failed");
                        }
                        if matches!(request, Request::Close) {
                            return Err(error);
                        }
                        result = result.and(Err(error));
                    }
                }
            }

            drop(updates);
            result
        };

        let (submitted, watched) = tokio::join!(
            submit,
            monitor_updates(&self.octocrab, receiver, rows.as_ref())
        );
        if let Some(rows) = rows {
            rows.finish();
        }
        submitted.and(watched)
    }

    fn status_rows(&self, items: &[ReviewItem]) -> Option<PrStatusRows> {
        if !should_render_status_rows(self.cli.dry_run, self.cli.verbose) {
            return None;
        }
        PrStatusRows::new(items.iter().map(|item| (item.repo.clone(), item.pr.number)))
    }

    async fn approve_batch(
        &self,
        items: &[ReviewItem],
        allow_non_passing_ci: bool,
        review_state: &mut ReviewState,
        state_path: &camino::Utf8Path,
        merged_pr_urls: &mut HashSet<String>,
    ) -> Result<(), Report<AppError>> {
        let mut contexts = HashMap::new();
        for item in items {
            if let std::collections::hash_map::Entry::Vacant(entry) =
                contexts.entry(item.repo.as_str())
            {
                let repo = self
                    .octocrab
                    .repos(&item.owner, &item.repo_name)
                    .get()
                    .await
                    .change_context(AppError::GitHubApi)
                    .attach_with(|| format!("Failed to get repo info for {}", item.repo))?;
                entry.insert(
                    preferred_merge_method(&repo)
                        .map(|method| (method, repo.allow_auto_merge == Some(true))),
                );
            }
        }

        let context = |item: &ReviewItem| {
            contexts
                .get(item.repo.as_str())
                .copied()
                .flatten()
                .ok_or_else(|| {
                    Report::new(AppError::ApproveMerge).attach(MergeSkipped::NoMergeMethod)
                })
        };

        if self.cli.dry_run {
            for item in items {
                let preview = async {
                    self.preview_approval(item, context(item)?, allow_non_passing_ci)
                        .await
                };

                if let Err(error) = preview.await {
                    if let Some(reason) = error.downcast_ref::<MergeSkipped>() {
                        item.preview(&format!("skip ({reason})"));
                    } else {
                        return Err(error);
                    }
                }
            }
            return Ok(());
        }

        println!("Waiting for merge results. Press Ctrl+C to stop waiting. GitHub can still process submitted requests.");
        let pr_statuses = self.status_rows(items);
        let mut state_changed = false;
        let mut queued_merges = Vec::new();

        // Submit direct merges in order because each merge changes the base
        // branch. Watch queued PRs while the remaining submissions run.
        let (pending_tx, pending_rx) = tokio::sync::mpsc::unbounded_channel();

        let (updates, receiver) = tokio::sync::mpsc::unbounded_channel();
        let queued_updates = updates.clone();
        let submit_merges = async {
            let failures = process_merge_batch(
                items,
                async |info| {
                    let context = context(info)?;
                    let outcome = self
                        .approve_and_merge(
                            info,
                            context,
                            allow_non_passing_ci,
                            pr_statuses.as_ref(),
                        )
                        .await?;

                    match outcome {
                        ApprovalOutcome::Skipped => return Ok(()),
                        ApprovalOutcome::Merged => {
                            merged_pr_urls.insert(info.pr.api_url.clone());
                        }
                        ApprovalOutcome::AlreadySubmitted | ApprovalOutcome::ApprovedAndWaiting => {
                            pending_tx.send(info).map_err(|_closed| {
                                Report::new(AppError::ApproveMerge).attach(MergeWaitCancelled)
                            })?;
                            if matches!(outcome, ApprovalOutcome::AlreadySubmitted) {
                                return Ok(());
                            }
                        }
                    }

                    if let Some(dep_update) = &info.pr.dep_update {
                        review_state.record_approved(dep_update);
                        state_changed = true;
                    }

                    Ok(())
                },
                async |info, error| {
                    self.handle_merge_failure(info, error, pr_statuses.as_ref(), &updates)
                        .await
                },
                tokio::signal::ctrl_c(),
            )
            .await;

            // Save approvals while queued PRs continue to be monitored.
            if state_changed {
                review_state.save_to_path(state_path)?;

                let show_saved_state = || {
                    println!(
                        "  {} Updated review state at {}",
                        style("✓").green(),
                        style(state_path.as_str()).dim()
                    )
                };
                if let Some(statuses) = &pr_statuses {
                    statuses.suspend(show_saved_state);
                } else {
                    show_saved_state();
                }
            }

            drop(pending_tx);
            drop(updates);
            Ok::<_, Report<AppError>>(failures)
        };
        let watch_merges = async {
            let submissions = futures_util::stream::unfold(pending_rx, async |mut receiver| {
                receiver.recv().await.map(|info| (info, receiver))
            });
            let results = monitor_submitted_merges(
                submissions,
                async |info| {
                    fetch_merge_progress(
                        &self.octocrab,
                        &info.owner,
                        &info.repo_name,
                        info.pr.number,
                    )
                    .await
                },
                |info, progress| {
                    if *progress == MergeProgress::Merged {
                        queued_merges.push(info.pr.api_url.clone());
                    }
                    if let Some(statuses) = &pr_statuses {
                        if *progress == MergeProgress::Merged {
                            statuses.finish_success(&info.repo, info.pr.number, progress.message());
                        } else {
                            statuses.update(&info.repo, info.pr.number, progress.message());
                        }
                    } else {
                        println!("  {}#{}: {}", info.repo, info.pr.number, progress.message());
                    }
                },
                async |info, error| {
                    self.handle_merge_failure(info, error, pr_statuses.as_ref(), &queued_updates)
                        .await
                },
                tokio::signal::ctrl_c(),
            )
            .await;

            drop(queued_updates);
            Ok::<_, Report<AppError>>(results)
        };
        let merge = async { tokio::try_join!(submit_merges, watch_merges) };
        let (merged, watched) = tokio::join!(
            Box::pin(merge),
            monitor_updates(&self.octocrab, receiver, pr_statuses.as_ref())
        );
        let (failures, results) = merged?;
        merged_pr_urls.extend(queued_merges);

        for info in results.cancelled {
            finish_cancelled_merge(info, pr_statuses.as_ref());
        }

        if let Some(rows) = pr_statuses {
            rows.finish();
        }

        finish_merge_batch(failures.into_iter().chain(results.failures)).and(watched)
    }

    async fn close_pull_request(
        &self,
        owner: &str,
        repo_name: &str,
        pr_number: u64,
    ) -> Result<(), Report<AppError>> {
        self.debug(&format!("Closing PR #{}", pr_number));

        self.octocrab
            .pulls(owner, repo_name)
            .update(pr_number)
            .state(PullRequestState::Closed)
            .send()
            .await
            .change_context(AppError::Close)
            .attach(format!("Failed to close PR #{}", pr_number))?;

        Ok(())
    }
}

impl ReviewItem {
    fn preview(&self, action: &str) {
        println!(
            "  [DRY RUN] {}#{}: Would {action}. {}",
            self.repo, self.pr.number, self.pr.url
        );
    }

    fn open(&self) -> Result<(), Report<AppError>> {
        let url = &self.pr.url;
        println!("  Opening {url}");
        let status = Command::new("open")
            .arg(url)
            .status()
            .change_context(AppError::Interactive)
            .attach_with(|| format!("Failed to run open for {}", url))?;
        if !status.success() {
            return Err(Report::new(AppError::Interactive))
                .attach_with(|| format!("open failed for {}", url));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{test_support::*, Request};

    #[tokio::test]
    async fn tracks_posted_commands_until_the_head_changes() {
        for command in ["@dependabot rebase", "@dependabot recreate"] {
            let (octocrab, server) = rebase_test_client(vec![
                (201, POSTED_COMMENT.replace("@dependabot rebase", command)),
                (200, r#"{"data":{"repository":{"pullRequest":{"headRefOid":"new-head","closed":false,"comments":{"nodes":[]}}}}}"#.to_owned()),
            ]).await;
            let app = merge_test_app(octocrab);

            app.apply_requests(&[merge_info()], Request::Comment(command))
                .await
                .expect("follow the posted request");

            let requests = tokio::time::timeout(Duration::from_secs(1), server)
                .await
                .expect("must check for a new commit after posting the command")
                .expect("test server");
            assert!(requests.first().expect("comment").contains(command));
            assert!(requests.last().expect("follow-up").contains("headRefOid"));
        }
    }
}
