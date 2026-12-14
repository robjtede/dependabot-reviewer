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
        (method, allow_auto_merge): (MergeMethod, bool),
        allow_non_passing_ci: bool,
    ) -> Result<(), Report<AppError>> {
        let (mode, status) = self
            .approval_plan(item, allow_auto_merge, allow_non_passing_ci)
            .await?;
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
            ApprovalMode::Skip => format!("skip (CI {})", pr.ci_status),
            ApprovalMode::Watch => "watch the existing merge request".to_owned(),
            ApprovalMode::Approve(action) => match action {
                MergeAction::Direct => format!("approve and merge with {method:?}"),
                MergeAction::Enqueue => "approve and add to the merge queue".to_owned(),
                MergeAction::EnableAutoMerge => "approve and enable auto-merge".to_owned(),
                MergeAction::RefreshApproval => "approve (auto-merge already enabled)".to_owned(),
            },
        };

        item.preview(&action);
        Ok(())
    }
}
