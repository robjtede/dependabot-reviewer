use error_stack::{Report, ResultExt as _};
use serde::{Deserialize, Serialize};

use crate::{
    error::AppError,
    github::{CiStatus, QueueEntry, ReviewStatus},
};

pub(crate) struct MergeQueueStatus {
    pub(crate) pull_request_id: String,
    pub(crate) head_oid: String,
    pub(crate) uses_merge_queue: bool,
    pub(crate) review: ReviewStatus,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ApprovalMode {
    Skip,
    Watch,
    Approve(MergeAction),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum MergeAction {
    Direct,
    Enqueue,
    RefreshApproval,
}

impl super::App {
    // Public dry runs can read the PR over REST without a GitHub token.
    async fn public_pr_status(
        &self,
        owner: &str,
        repo: &str,
        number: u64,
    ) -> Result<MergeQueueStatus, Report<AppError>> {
        #[derive(Deserialize)]
        struct PublicPullRequest {
            node_id: String,
            head: octocrab::models::pulls::Head,
            draft: bool,
            mergeable_state: String,
        }

        let pr: PublicPullRequest = self
            .octocrab
            .get(format!("/repos/{owner}/{repo}/pulls/{number}"), None::<&()>)
            .await
            .change_context(AppError::GitHubApi)?;

        Ok(MergeQueueStatus {
            pull_request_id: pr.node_id,
            head_oid: pr.head.sha,
            uses_merge_queue: false,
            review: ReviewStatus {
                ci: CiStatus::from_merge_state(&pr.mergeable_state.to_ascii_uppercase(), pr.draft),
                ..ReviewStatus::default()
            },
        })
    }

    pub(super) async fn fetch_merge_queue_status(
        &self,
        owner: &str,
        repo: &str,
        pr_number: u64,
        base_ref_name: &str,
    ) -> Result<MergeQueueStatus, Report<AppError>> {
        const QUERY: &str = r#"
            query MergeQueueStatus($owner: String!, $repo: String!, $number: Int!, $baseBranch: String!) {
              repository(owner: $owner, name: $repo) {
                mergeQueue(branch: $baseBranch) { id }
                pullRequest(number: $number) {
                  id
                  headRefOid
                  isDraft
                  mergeStateStatus
                  statusCheckRollup { state }
                  mergeQueueEntry { position state }
                  autoMergeRequest { enabledAt }
                }
              }
            }
        "#;

        if self.cli.dry_run && !self.authenticated {
            return self.public_pr_status(owner, repo, pr_number).await;
        }

        let number = i64::try_from(pr_number)
            .change_context(AppError::GitHubApi)
            .attach_with(|| format!("PR #{pr_number} number is too large for GraphQL"))?;
        let payload = InspectionRequest {
            query: QUERY,
            variables: InspectionVariables {
                owner,
                repo,
                number,
                base_branch: base_ref_name,
            },
        };
        let data: InspectionData = self
            .octocrab
            .graphql(&payload)
            .await
            .change_context(AppError::GitHubApi)
            .attach(format!(
                "Failed to query merge queue status for PR #{pr_number}"
            ))?;
        let repository = data
            .repository
            .ok_or_else(|| Report::new(AppError::GitHubApi))
            .attach(format!(
                "Repository missing in GraphQL response for PR #{pr_number}"
            ))?;
        let pull_request = repository
            .pull_request
            .ok_or_else(|| Report::new(AppError::GitHubApi))
            .attach(format!(
                "Pull request missing in GraphQL response for PR #{pr_number}"
            ))?;

        Ok(MergeQueueStatus {
            pull_request_id: pull_request.id,
            head_oid: pull_request.head_ref_oid,
            uses_merge_queue: repository.merge_queue.is_some(),
            review: ReviewStatus {
                ci: CiStatus::from_merge_state(
                    &pull_request.merge_state_status,
                    pull_request.is_draft,
                ),
                has_failures: matches!(
                    pull_request
                        .status_check_rollup
                        .as_ref()
                        .map(|rollup| rollup.state.as_str()),
                    Some("ERROR" | "FAILURE")
                ),
                queue_entry: pull_request.merge_queue_entry,
                auto_merge_enabled: pull_request.auto_merge_request.is_some(),
            },
        })
    }
}

impl MergeQueueStatus {
    pub(super) fn plan(&self, include_failing_ci: bool) -> ApprovalMode {
        if self.review.queue_entry.is_some()
            || (self.uses_merge_queue && self.review.auto_merge_enabled)
        {
            return ApprovalMode::Watch;
        }

        if !self.review.allows_approval(include_failing_ci) {
            return ApprovalMode::Skip;
        }

        ApprovalMode::Approve(if self.review.auto_merge_enabled {
            MergeAction::RefreshApproval
        } else if self.uses_merge_queue {
            MergeAction::Enqueue
        } else {
            MergeAction::Direct
        })
    }
}

#[derive(Serialize)]
struct InspectionRequest<'a, T> {
    query: &'a str,
    variables: T,
}

#[derive(Serialize)]
struct InspectionVariables<'a> {
    owner: &'a str,
    repo: &'a str,
    number: i64,
    #[serde(rename = "baseBranch")]
    base_branch: &'a str,
}

#[derive(Deserialize)]
struct InspectionData {
    repository: Option<InspectionRepository>,
}

#[derive(Deserialize)]
struct InspectionRepository {
    #[serde(rename = "mergeQueue")]
    merge_queue: Option<serde::de::IgnoredAny>,
    #[serde(rename = "pullRequest")]
    pull_request: Option<InspectionPullRequest>,
}

#[derive(Deserialize)]
struct CheckRollup {
    state: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct InspectionPullRequest {
    is_draft: bool,
    merge_state_status: String,
    status_check_rollup: Option<CheckRollup>,
    id: String,
    head_ref_oid: String,
    merge_queue_entry: Option<QueueEntry>,
    auto_merge_request: Option<serde::de::IgnoredAny>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_mergeable_pull_requests_are_eligible_for_approval() {
        for uses_merge_queue in [false, true] {
            for (ci, by_default, with_override) in [
                (Some(CiStatus::Passing), true, true),
                (Some(CiStatus::OptionalFailures), false, true),
                (Some(CiStatus::Blocked), false, false),
                (None, false, false),
            ] {
                let status = MergeQueueStatus {
                    pull_request_id: String::new(),
                    head_oid: String::new(),
                    uses_merge_queue,
                    review: ReviewStatus {
                        ci,
                        ..ReviewStatus::default()
                    },
                };

                for (include_failing, eligible) in [(false, by_default), (true, with_override)] {
                    let expected = if !eligible {
                        ApprovalMode::Skip
                    } else if uses_merge_queue {
                        ApprovalMode::Approve(MergeAction::Enqueue)
                    } else {
                        ApprovalMode::Approve(MergeAction::Direct)
                    };

                    assert_eq!(status.plan(include_failing), expected, "{ci:?}");
                }
            }
        }
    }
}
