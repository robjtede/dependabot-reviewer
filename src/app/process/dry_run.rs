use error_stack::Report;
use octocrab::params::pulls::MergeMethod;

use super::{App, ReviewItem};
use crate::{
    app::approval_workflow::{ApprovalMode, MergeAction},
    error::AppError,
};

impl App {
    pub(super) async fn preview_approval(
        &self,
        item: &ReviewItem,
        method: MergeMethod,
        allow_non_passing_ci: bool,
    ) -> Result<(), Report<AppError>> {
        let (mode, status) = self.approval_plan(item, allow_non_passing_ci).await?;
        if !self.authenticated {
            match mode {
                ApprovalMode::Skip => {
                    item.preview(&format!("skip ({})", status.review.description()))
                }
                _ => item.preview("approve and merge (sign in to check the merge queue)"),
            }
            return Ok(());
        }

        let pr = &item.pr;
        self.debug(&format!(
            "PR #{} merge queue: {}",
            pr.number,
            if status.uses_merge_queue {
                "used"
            } else {
                "not used"
            }
        ));

        let action = match mode {
            ApprovalMode::Skip => format!("skip ({})", status.review.description()),
            ApprovalMode::Watch => "watch the existing merge request".to_owned(),
            ApprovalMode::Approve(action) => match action {
                MergeAction::Direct => format!("approve and merge with {method:?}"),
                MergeAction::Enqueue => "approve and add to the merge queue".to_owned(),
                MergeAction::RefreshApproval => "approve (auto-merge already enabled)".to_owned(),
            },
        };

        item.preview(&action);
        Ok(())
    }
}
