use console::style;

use super::ReviewItem;
use crate::github::ReviewStatus;

pub(super) fn review_badges(previously_reviewed: bool, status: &ReviewStatus) -> String {
    let mut badges = vec![if previously_reviewed {
        style("previously reviewed").dim().to_string()
    } else {
        style("unreviewed").red().to_string()
    }];

    if status.queue_entry.is_none() && status.auto_merge_enabled {
        badges.push(style("auto-merge enabled").green().to_string());
    }

    badges.join(", ")
}

pub(super) fn failing_ci_agent_prompt(review_items: &[ReviewItem]) -> Option<String> {
    let failing_items = review_items
        .iter()
        .filter(|item| item.pr.status.has_failures)
        .collect::<Vec<_>>();

    if failing_items.is_empty() {
        return None;
    }

    let mut prompt = String::from("Triage the failing CI for these Dependabot pull requests:\n\n");

    for item in failing_items {
        prompt.push_str(&format!(
            "- {}#{}: {}\n  {}\n",
            item.repo, item.pr.number, item.pr.title, item.pr.url
        ));
    }

    prompt.push_str(
        "\nFor each pull request, inspect the failing checks and scan the relevant logs briefly. \
Categorize the failure as a dependency regression, repository issue, CI or infrastructure \
issue, flaky failure, unrelated existing failure, or unclear. Summarize the evidence for the \
category. Suggest a fix when one is obvious from the logs or surrounding context. Group pull \
requests that share the same failure when useful. Do not make changes. State when a failure \
needs deeper investigation.",
    );

    Some(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::process::test_support::*, github::CiStatus};

    #[test]
    fn unreviewed_pr_is_not_marked_as_unmergeable_in_list() {
        let badges = review_badges(false, &ReviewStatus::default());

        assert_eq!(badges, "unreviewed");
    }

    #[test]
    fn agent_prompt_lists_only_prs_with_failing_ci() {
        let review_items = [
            review_item(
                12,
                "Bump serde from 1.0.0 to 1.0.1",
                CiStatus::OptionalFailures,
            ),
            review_item(11, "Bump tokio from 1.0.0 to 1.1.0", CiStatus::Passing),
        ];

        let prompt = failing_ci_agent_prompt(&review_items).expect("expected agent prompt");

        assert!(prompt.contains("example/repo#12"));
        assert!(prompt.contains("Bump serde from 1.0.0 to 1.0.1"));
        assert!(prompt.contains("https://github.com/example/repo/pull/12"));
        assert!(!prompt.contains("example/repo#11"));
        assert!(prompt.contains("Categorize the failure"));
        assert!(prompt.contains("Suggest a fix when one is obvious"));
    }

    #[test]
    fn agent_prompt_is_absent_without_failing_ci() {
        let review_items = [review_item(
            11,
            "Bump tokio from 1.0.0 to 1.1.0",
            CiStatus::Passing,
        )];

        assert!(failing_ci_agent_prompt(&review_items).is_none());
    }
}
