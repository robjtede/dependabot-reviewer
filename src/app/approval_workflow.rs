use error_stack::{Report, ResultExt as _};
use serde::{Deserialize, Serialize};

use crate::{error::AppError, github::CiStatus};

pub(crate) struct MergeQueueStatus {
    pub(crate) pull_request_id: String,
    pub(crate) head_oid: String,
    pub(crate) uses_merge_queue: bool,
    pub(crate) already_queued: bool,
    pub(crate) auto_merge_enabled: bool,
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
    EnableAutoMerge,
    RefreshApproval,
}

impl super::App {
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
                  mergeQueueEntry { id }
                  autoMergeRequest { enabledAt }
                }
              }
            }
        "#;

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
            already_queued: pull_request.merge_queue_entry.is_some(),
            auto_merge_enabled: pull_request.auto_merge_request.is_some(),
        })
    }
}

impl MergeQueueStatus {
    pub(super) fn plan(
        &self,
        ci_status: CiStatus,
        allow_auto_merge: bool,
        allow_non_passing_ci: bool,
    ) -> ApprovalMode {
        use ApprovalMode::{Approve, Skip, Watch};
        use MergeAction::{Direct, EnableAutoMerge, Enqueue, RefreshApproval};

        if ci_status.blocks_approval(allow_non_passing_ci) {
            return Skip;
        }

        if self.already_queued || (self.uses_merge_queue && self.auto_merge_enabled) {
            return Watch;
        }

        if self.auto_merge_enabled {
            return Approve(RefreshApproval);
        }

        let queued = self.uses_merge_queue;
        match ci_status {
            CiStatus::Passing | CiStatus::NoChecks => {
                Approve(if queued { Enqueue } else { Direct })
            }
            CiStatus::Pending | CiStatus::Failing if allow_non_passing_ci => {
                Approve(if queued { EnableAutoMerge } else { Direct })
            }
            CiStatus::Pending if !queued && allow_auto_merge => Approve(EnableAutoMerge),
            CiStatus::Pending | CiStatus::Failing | CiStatus::Unavailable => Skip,
        }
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
struct InspectionPullRequest {
    id: String,
    #[serde(rename = "headRefOid")]
    head_ref_oid: String,
    #[serde(rename = "mergeQueueEntry")]
    merge_queue_entry: Option<serde::de::IgnoredAny>,
    #[serde(rename = "autoMergeRequest")]
    auto_merge_request: Option<serde::de::IgnoredAny>,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue_status(uses_merge_queue: bool) -> MergeQueueStatus {
        MergeQueueStatus {
            pull_request_id: String::new(),
            head_oid: String::new(),
            uses_merge_queue,
            already_queued: false,
            auto_merge_enabled: false,
        }
    }

    #[test]
    fn unavailable_ci_always_blocks_approval_even_with_the_override() {
        for queued in [false, true] {
            let status = queue_status(queued);
            assert_eq!(
                status.plan(CiStatus::Unavailable, true, true),
                ApprovalMode::Skip
            );
            assert_eq!(
                status.plan(CiStatus::Failing, true, false),
                ApprovalMode::Skip
            );
            assert!(matches!(
                status.plan(CiStatus::Failing, true, true),
                ApprovalMode::Approve(_)
            ));
        }
    }

    #[test]
    fn queues_passing_ci_when_a_merge_queue_exists() {
        assert!(matches!(
            queue_status(true).plan(CiStatus::Passing, false, false),
            ApprovalMode::Approve(MergeAction::Enqueue)
        ));
    }

    #[test]
    fn enables_auto_merge_for_pending_ci_without_a_queue() {
        assert!(matches!(
            queue_status(false).plan(CiStatus::Pending, true, false),
            ApprovalMode::Approve(MergeAction::EnableAutoMerge)
        ));
    }

    #[test]
    fn allows_repositories_with_no_checks() {
        assert!(matches!(
            queue_status(false).plan(CiStatus::NoChecks, false, false),
            ApprovalMode::Approve(MergeAction::Direct)
        ));
    }
}
