use error_stack::{Report, ResultExt as _};
use octocrab::{models::pulls::ReviewAction, params::pulls::MergeMethod};
use serde::{Deserialize, Serialize};

use super::{
    status_rows::{update_merge_status, PrStatusRows},
    App, ReviewItem,
};
use crate::{
    app::{
        approval_workflow::{ApprovalMode, MergeAction, MergeQueueStatus},
        async_merge::{AsyncMerge, AsyncMergeError, MergeOperation, MergeOutcome},
        merge_results::wait_for_async_merge,
    },
    error::AppError,
};

#[derive(Debug)]
pub(super) enum ApprovalOutcome {
    Merged,
    ApprovedAndWaiting,
    AlreadySubmitted,
    Skipped,
}

#[derive(Debug)]
enum EnqueuePullRequestOutcome {
    Queued,
    Merged,
    AwaitingRequiredChecks,
}

#[derive(Serialize)]
struct GraphqlRequest<'a, T> {
    query: &'a str,
    variables: T,
}

#[derive(Deserialize)]
struct GraphqlNode {
    id: String,
}

#[derive(Serialize)]
struct EnableAutoMergeVariables<'a> {
    #[serde(rename = "pullRequestId")]
    pull_request_id: &'a str,
    #[serde(rename = "expectedHeadOid")]
    expected_head_oid: &'a str,
    #[serde(rename = "mergeMethod")]
    merge_method: &'a str,
}

#[derive(Deserialize)]
struct MutationOnlyResponse {
    #[serde(rename = "enablePullRequestAutoMerge")]
    enable_pull_request_auto_merge: Option<EnablePullRequestAutoMergePayload>,
}

#[derive(Deserialize)]
struct EnablePullRequestAutoMergePayload {
    #[serde(rename = "pullRequest")]
    pull_request: Option<GraphqlNode>,
}

impl App {
    pub(super) async fn approval_plan(
        &self,
        item: &ReviewItem,
        allow_auto_merge: bool,
        allow_non_passing_ci: bool,
    ) -> Result<(ApprovalMode, MergeQueueStatus), Report<AppError>> {
        let pr = &item.pr;
        let status = self
            .fetch_merge_queue_status(&item.owner, &item.repo_name, pr.number, &pr.base_ref_name)
            .await?;
        if status.head_oid != pr.head_sha {
            return Err(Report::new(AppError::ApproveMerge).attach(format!(
                "PR #{} changed since it was listed. Refresh and review the new commit.",
                pr.number
            )));
        }

        let mode = status.plan(pr.ci_status, allow_auto_merge, allow_non_passing_ci);
        Ok((mode, status))
    }

    pub(super) async fn approve_and_merge(
        &self,
        item: &ReviewItem,
        (method, allow_auto_merge): (MergeMethod, bool),
        allow_non_passing_ci: bool,
        statuses: Option<&PrStatusRows>,
    ) -> Result<ApprovalOutcome, Report<AppError>> {
        let pr = &item.pr;
        let number = pr.number;
        let update = |message: &str| {
            update_merge_status(statuses, &item.owner, &item.repo_name, number, message)
        };

        update("Checking merge requirements");
        let (mode, status) = self
            .approval_plan(item, allow_auto_merge, allow_non_passing_ci)
            .await?;
        self.debug(&format!("PR #{number} merge plan: {mode:?}"));

        let action = match mode {
            ApprovalMode::Skip => {
                let reason = format!("CI {}", pr.ci_status);
                if let Some(rows) = statuses {
                    rows.finish_skipped(&item.repo, number, &reason);
                } else {
                    update(&format!("Skipped ({reason})"));
                }
                return Ok(ApprovalOutcome::Skipped);
            }
            ApprovalMode::Watch => {
                update("Already submitted. Waiting for merge");
                return Ok(ApprovalOutcome::AlreadySubmitted);
            }
            ApprovalMode::Approve(action) => action,
        };

        update("Approving pull request");
        self.approve_pull_request(item).await?;

        let enable_auto_merge = || {
            self.enable_auto_merge_for_pull_request(&status.pull_request_id, &pr.head_sha, method)
        };

        let outcome = match action {
            MergeAction::Direct => {
                self.direct_merge_pull_request(item, method, statuses)
                    .await?;
                ApprovalOutcome::Merged
            }
            MergeAction::Enqueue => match self.enqueue_pull_request(item, statuses).await? {
                EnqueuePullRequestOutcome::Merged => ApprovalOutcome::Merged,
                EnqueuePullRequestOutcome::Queued => ApprovalOutcome::ApprovedAndWaiting,
                EnqueuePullRequestOutcome::AwaitingRequiredChecks => {
                    enable_auto_merge().await?;
                    ApprovalOutcome::ApprovedAndWaiting
                }
            },
            MergeAction::EnableAutoMerge => {
                enable_auto_merge().await?;
                ApprovalOutcome::ApprovedAndWaiting
            }
            MergeAction::RefreshApproval => ApprovalOutcome::ApprovedAndWaiting,
        };

        if matches!(outcome, ApprovalOutcome::Merged) {
            if let Some(rows) = statuses {
                rows.finish_success(&item.repo, number, "Approved and merged");
            } else {
                update("Approved and merged");
            }
        } else {
            update("Approved. Waiting for merge");
        }

        Ok(outcome)
    }

    async fn approve_pull_request(&self, item: &ReviewItem) -> Result<(), Report<AppError>> {
        let pulls = self.octocrab.pulls(&item.owner, &item.repo_name);
        let pr_number = item.pr.number;

        #[expect(
            deprecated,
            reason = "octocrab has no supported alternative for creating an approval review"
        )]
        let pr_handle = pulls.pull_number(pr_number);

        pr_handle
            .reviews()
            .create_review(
                item.pr.head_sha.clone(),
                "",
                ReviewAction::Approve,
                Vec::new(),
            )
            .await
            .change_context(AppError::ApproveMerge)
            .attach(format!("Failed to approve PR #{}", pr_number))?;

        Ok(())
    }

    async fn submit_merge(
        &self,
        item: &ReviewItem,
        operation: MergeOperation,
        statuses: Option<&PrStatusRows>,
    ) -> Result<MergeOutcome, Report<AppError>> {
        let pr = &item.pr;
        let status = AsyncMerge::new(&self.octocrab)
            .start(
                &item.owner,
                &item.repo_name,
                pr.number,
                &pr.head_sha,
                operation,
            )
            .await?;

        wait_for_async_merge(
            &self.octocrab,
            status,
            |message| {
                update_merge_status(statuses, &item.owner, &item.repo_name, pr.number, message)
            },
            tokio::signal::ctrl_c(),
        )
        .await
    }

    async fn direct_merge_pull_request(
        &self,
        item: &ReviewItem,
        method: MergeMethod,
        statuses: Option<&PrStatusRows>,
    ) -> Result<(), Report<AppError>> {
        match self
            .submit_merge(item, MergeOperation::Direct(method), statuses)
            .await?
        {
            MergeOutcome::Merged => Ok(()),
            MergeOutcome::Enqueued => Err(Report::new(AppError::ApproveMerge)
                .attach("Pull request is in the merge queue; direct merge is not complete")),
        }
    }

    async fn enqueue_pull_request(
        &self,
        item: &ReviewItem,
        statuses: Option<&PrStatusRows>,
    ) -> Result<EnqueuePullRequestOutcome, Report<AppError>> {
        match self
            .submit_merge(item, MergeOperation::Queue, statuses)
            .await
        {
            Ok(MergeOutcome::Enqueued) => Ok(EnqueuePullRequestOutcome::Queued),
            Ok(MergeOutcome::Merged) => Ok(EnqueuePullRequestOutcome::Merged),
            Err(error) => match error.downcast_ref::<AsyncMergeError>() {
                Some(AsyncMergeError::Failed { message }) if awaiting_required_checks(message) => {
                    Ok(EnqueuePullRequestOutcome::AwaitingRequiredChecks)
                }
                _ => Err(error.attach("Failed to enqueue pull request")),
            },
        }
    }

    async fn enable_auto_merge_for_pull_request(
        &self,
        pull_request_id: &str,
        expected_head_oid: &str,
        merge_method: MergeMethod,
    ) -> Result<(), Report<AppError>> {
        const MUTATION: &str = r#"
            mutation EnablePullRequestAutoMerge(
              $pullRequestId: ID!
              $expectedHeadOid: GitObjectID!
              $mergeMethod: PullRequestMergeMethod!
            ) {
              enablePullRequestAutoMerge(
                input: {
                  pullRequestId: $pullRequestId
                  expectedHeadOid: $expectedHeadOid
                  mergeMethod: $mergeMethod
                }
              ) {
                pullRequest { id }
              }
            }
        "#;

        let payload = GraphqlRequest {
            query: MUTATION,
            variables: EnableAutoMergeVariables {
                pull_request_id,
                expected_head_oid,
                merge_method: graphql_merge_method(merge_method),
            },
        };
        let data: MutationOnlyResponse = self
            .octocrab
            .graphql(&payload)
            .await
            .change_context(AppError::ApproveMerge)
            .attach("Failed to enable pull request auto-merge")?;
        let _pull_request_id = data
            .enable_pull_request_auto_merge
            .and_then(|payload| payload.pull_request)
            .map(|pull_request| pull_request.id)
            .ok_or_else(|| Report::new(AppError::ApproveMerge))
            .attach("enablePullRequestAutoMerge did not return a pull request")?;
        Ok(())
    }
}

fn awaiting_required_checks(message: &str) -> bool {
    message.contains("required status check") && message.contains(" expected")
}

pub(super) fn preferred_merge_method(
    repo_info: &octocrab::models::Repository,
) -> Result<MergeMethod, Report<AppError>> {
    match (
        repo_info.allow_merge_commit,
        repo_info.allow_squash_merge,
        repo_info.allow_rebase_merge,
    ) {
        (Some(true), _, _) => Ok(MergeMethod::Merge),
        (Some(false), Some(true), _) => Ok(MergeMethod::Squash),
        (Some(false), Some(false), Some(true)) => Ok(MergeMethod::Rebase),
        _ => Err(Report::new(AppError::ApproveMerge)).attach("No merge method available"),
    }
}

fn graphql_merge_method(merge_method: MergeMethod) -> &'static str {
    match merge_method {
        MergeMethod::Merge => "MERGE",
        MergeMethod::Squash => "SQUASH",
        MergeMethod::Rebase => "REBASE",
        _ => "MERGE",
    }
}

#[cfg(test)]
mod tests;
