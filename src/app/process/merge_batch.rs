use std::{
    future::Future,
    io::{self, IsTerminal as _},
};

use derive_more::Display;
use dialoguer::{theme::ColorfulTheme, Confirm};
use error_stack::{Report, ResultExt as _};
use octocrab::models::pulls::MergeableState;

use super::{status_rows::PrStatusRows, updates::PendingUpdate, App, ReviewItem};
use crate::{
    app::{async_merge::AsyncMergeError, merge_results::MergeWaitCancelled},
    error::AppError,
};

#[derive(Debug, Display)]
pub(super) enum MergeSkipped {
    #[display("The commit changed. Refresh and review the new commit.")]
    HeadChanged,
    #[display("No merge method is available. Check the repository settings.")]
    NoMergeMethod,
    #[display("Skipped because an earlier merge result is not confirmed. Check the pull request before trying again.")]
    Unconfirmed,
    #[display("Skipped because waiting for merge results was cancelled")]
    Cancelled,
}

#[derive(Debug, Display)]
#[display("Dependabot rebase requested; PR is not merged")]
struct RebaseRequested;

impl App {
    pub(super) async fn handle_merge_failure(
        &self,
        info: &ReviewItem,
        error: Report<AppError>,
        statuses: Option<&PrStatusRows>,
        updates: &tokio::sync::mpsc::UnboundedSender<PendingUpdate>,
    ) -> Report<AppError> {
        if error.downcast_ref::<MergeWaitCancelled>().is_some() {
            finish_cancelled_merge(info, statuses);
            return error;
        }

        if let Some(skipped) = error.downcast_ref::<MergeSkipped>() {
            let message = skipped.to_string();
            if let Some(statuses) = statuses {
                statuses.finish_skipped(&info.repo, info.pr.number, &message);
            } else {
                println!("  {}#{}: {message}", info.repo, info.pr.number);
            }

            return error;
        }

        let message = if let Some(reason) = pr_blocker(&error) {
            format!("Blocked: {reason}")
        } else if matches!(
            error.downcast_ref::<AsyncMergeError>(),
            Some(AsyncMergeError::Unconfirmed)
        ) {
            "Merge result unconfirmed. Check the pull request before retrying.".to_owned()
        } else {
            "Approval or merge failed; check the pull request".to_owned()
        };

        if let Some(statuses) = statuses {
            statuses.update(&info.repo, info.pr.number, &message);
        } else {
            println!("  {}#{}: {message}", info.repo, info.pr.number);
        }

        let rebase_result = offer_rebase(&self.octocrab, info, &error, || {
            let prompt = || {
                if !std::io::stdin().is_terminal() || !std::io::stdout().is_terminal() {
                    println!(
                        "  {}#{} needs a rebase. Comment `@dependabot rebase` on {} to request it.",
                        info.repo, info.pr.number, info.pr.url
                    );
                    return Ok(false);
                }

                Confirm::with_theme(&ColorfulTheme::default())
                    .with_prompt(format!(
                        "{}#{} needs a rebase. Post `@dependabot rebase`?",
                        info.repo, info.pr.number
                    ))
                    .default(false)
                    .interact()
                    .change_context(AppError::Interactive)
                    .attach("Rebase confirmation failed")
            };

            match statuses {
                Some(statuses) => statuses.suspend(prompt),
                None => prompt(),
            }
        })
        .await;

        if !matches!(rebase_result, Ok(Some(_))) {
            if let Some(statuses) = statuses {
                statuses.complete(&info.repo, info.pr.number, &format!("✗ {message}"));
            }
        }

        finish_rebase_recovery(error, updates, rebase_result)
    }
}

fn finish_rebase_recovery(
    error: Report<AppError>,
    updates: &tokio::sync::mpsc::UnboundedSender<PendingUpdate>,
    rebase_result: Result<Option<PendingUpdate>, Report<AppError>>,
) -> Report<AppError> {
    match rebase_result {
        Ok(Some(update)) => match updates.send(update) {
            Ok(()) => error.attach(RebaseRequested),
            Err(_) => Report::new(AppError::Comment).attach("Could not track the rebase request"),
        },
        Ok(None) => error,
        Err(rebase_error) => rebase_error.attach("Could not request a Dependabot rebase"),
    }
}

fn pr_blocker(error: &Report<AppError>) -> Option<&str> {
    if !matches!(error.current_context(), AppError::ApproveMerge) {
        return None;
    }

    match error.downcast_ref::<octocrab::Error>() {
        Some(octocrab::Error::GitHub { source, .. })
            if matches!(source.status_code.as_u16(), 400 | 405 | 409 | 422) =>
        {
            Some(&source.message)
        }
        Some(octocrab::Error::Graphql { source, .. }) => {
            source.0.first().map(|error| error.message.as_str())
        }
        None if error.downcast_ref::<io::Error>().is_none() => {
            match error.downcast_ref::<AsyncMergeError>()? {
                AsyncMergeError::Failed { message } => Some(message),
                AsyncMergeError::Unconfirmed => {
                    Some("A merge is pending. Check the pull request before retrying.")
                }
            }
        }
        _ => None,
    }
}

fn is_reportable_merge_failure(error: &Report<AppError>) -> bool {
    error.downcast_ref::<RebaseRequested>().is_none()
        && error.downcast_ref::<MergeWaitCancelled>().is_none()
        && !matches!(
            error.downcast_ref::<MergeSkipped>(),
            Some(MergeSkipped::Cancelled)
        )
}

pub(super) fn finish_merge_batch<'a>(
    failures: impl Iterator<Item = (&'a ReviewItem, Report<AppError>)>,
) -> Result<(), Report<AppError>> {
    let mut attention = Vec::new();
    let mut errors = Vec::new();

    for (info, error) in failures {
        if !is_reportable_merge_failure(&error) {
            continue;
        }

        let pr = format!("{}#{}", info.repo, info.pr.number);
        if error.downcast_ref::<MergeSkipped>().is_some() || pr_blocker(&error).is_some() {
            attention.push(pr);
        } else {
            errors.push(error.attach(pr));
        }
    }

    if !attention.is_empty() {
        println!("PRs that need attention: {}", attention.join(", "));
    }

    match errors
        .into_iter()
        .reduce(|report, error| report.attach(format!("{error:?}")))
    {
        Some(report) => Err(report),
        None => Ok(()),
    }
}

async fn offer_rebase(
    octocrab: &octocrab::Octocrab,
    info: &ReviewItem,
    error: &Report<AppError>,
    confirm: impl FnOnce() -> Result<bool, Report<AppError>>,
) -> Result<Option<PendingUpdate>, Report<AppError>> {
    let message_needs_rebase = |message: &str| {
        let message = message.to_ascii_lowercase();

        message.contains("merge conflict")
            || message.contains("not mergeable")
            || message.contains("out of date")
    };
    let async_merge_needs_rebase = matches!(
        error.downcast_ref::<AsyncMergeError>(),
        Some(AsyncMergeError::Failed { message }) if message_needs_rebase(message)
    );
    let may_need_rebase = async_merge_needs_rebase
        || match error.downcast_ref::<octocrab::Error>() {
            Some(octocrab::Error::GitHub { source, .. }) => {
                source.status_code.as_u16() == 405
                    || (source.status_code.as_u16() == 409 && message_needs_rebase(&source.message))
            }
            Some(octocrab::Error::Graphql { source, .. }) => source
                .0
                .iter()
                .any(|error| message_needs_rebase(&error.message)),
            _ => false,
        };

    if !may_need_rebase {
        return Ok(None);
    }

    // The branch can change after GitHub rejects the merge. Check its current
    // state before offering a rebase.
    let pr = octocrab
        .pulls(&info.owner, &info.repo_name)
        .get(info.pr.number)
        .await
        .change_context(AppError::GitHubApi)
        .attach("Failed to check whether the pull request needs a rebase")?;

    if pr.state != Some(octocrab::models::IssueState::Open)
        || pr.merged == Some(true)
        || (pr.mergeable != Some(false) && pr.mergeable_state != Some(MergeableState::Behind))
        || !confirm()?
    {
        return Ok(None);
    }

    PendingUpdate::post(octocrab, info, &pr.head.sha, "@dependabot rebase")
        .await
        .map(Some)
}

pub(super) async fn process_merge_batch<'a, T>(
    items: &'a [T],
    mut process: impl AsyncFnMut(&'a T) -> Result<(), Report<AppError>>,
    mut on_failure: impl AsyncFnMut(&'a T, Report<AppError>) -> Report<AppError>,
    cancel: impl Future<Output = io::Result<()>>,
) -> Vec<(&'a T, Report<AppError>)> {
    let mut failures = Vec::new();
    let mut stopped = None;
    tokio::pin!(cancel);

    for item in items {
        if let Some(cancelled) = stopped {
            let reason = if cancelled {
                MergeSkipped::Cancelled
            } else {
                MergeSkipped::Unconfirmed
            };
            let error = Report::new(AppError::ApproveMerge).attach(reason);
            failures.push((item, on_failure(item, error).await));

            continue;
        }

        let result = tokio::select! {
            biased;
            result = &mut cancel => Err(crate::app::merge_results::cancelled(result)),
            result = process(item) => result,
        };

        if let Err(error) = result {
            if error.downcast_ref::<MergeWaitCancelled>().is_some() {
                stopped = Some(true);
            } else if matches!(
                error.downcast_ref::<AsyncMergeError>(),
                Some(AsyncMergeError::Unconfirmed)
            ) {
                stopped = Some(false);
            }

            failures.push((item, on_failure(item, error).await));
        }
    }

    failures
}

pub(super) fn finish_cancelled_merge(info: &ReviewItem, statuses: Option<&PrStatusRows>) {
    let message = "Stopped waiting; GitHub can still process the request";
    if let Some(statuses) = statuses {
        statuses.complete(&info.repo, info.pr.number, message);
    } else {
        println!("  {}#{}: {message}", info.repo, info.pr.number);
    }
}

#[cfg(test)]
mod tests {
    use std::assert_matches;

    use octocrab::params::pulls::MergeMethod;

    use super::*;
    use crate::app::{async_merge::MergeOperation, process::test_support::*};

    fn mergeable_pr(mergeable_state: &str, state: &str, merged: bool) -> String {
        format!(
            r#"{{"id":1,"number":12,"url":"https://example.com/pr/12","head":{{"ref":"dependabot/test","sha":"head"}},"base":{{"ref":"main","sha":"base"}},"mergeable":true,"mergeable_state":"{mergeable_state}","state":"{state}","merged":{merged}}}"#
        )
    }

    #[tokio::test]
    async fn rebase_handles_outdated_async_merge_head() {
        let (octocrab, server) = rebase_test_client(vec![
            (202, pending_merge("merge", "direct_merge", "head", false)),
            (
                200,
                r#"{"status":"failed","details":{"message":"Head branch is out of date. Review and try the merge again."}}"#
                    .to_owned(),
            ),
            (200, mergeable_pr("behind", "open", false)),
        ])
        .await;
        let error = test_merge_request(
            &octocrab,
            "example",
            "repo",
            12,
            "head",
            MergeOperation::Direct(MergeMethod::Merge),
        )
        .await
        .expect_err("outdated head branch");

        assert_matches!(error.downcast_ref::<AsyncMergeError>(), Some(AsyncMergeError::Failed { message }) if message == "Head branch is out of date. Review and try the merge again.");

        let mut prompted = false;

        let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
            prompted = true;
            Ok(false)
        })
        .await
        .expect("declined rebase");

        assert!(prompted, "an outdated head branch should offer a rebase");
        assert!(requested.is_none());
        assert_eq!(server.await.expect("test server").len(), 3);
    }

    #[tokio::test]
    async fn conflict_rebase_handles_async_merge_failures() {
        let (octocrab, server) = rebase_test_client(vec![
            (202, pending_merge("merge", "direct_merge", "head", false)),
            (
                200,
                r#"{"status":"failed","details":{"message":"Pull Request has merge conflicts"}}"#
                    .to_owned(),
            ),
            (200, conflicted_pr("false", "open")),
        ])
        .await;
        let error = test_merge_request(
            &octocrab,
            "example",
            "repo",
            12,
            "head",
            MergeOperation::Direct(MergeMethod::Merge),
        )
        .await
        .expect_err("merge conflicts");
        let mut prompted = false;

        let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
            prompted = true;
            Ok(false)
        })
        .await
        .expect("declined rebase");

        assert!(prompted);
        assert!(requested.is_none());
        assert_eq!(server.await.expect("test server").len(), 3);
    }

    #[tokio::test]
    async fn rebase_posts_only_after_confirmation() {
        for (status, message, pr) in [
            (
                405,
                "Pull Request is not mergeable",
                conflicted_pr("false", "open"),
            ),
            (
                409,
                "Head branch is out of date. Review and try the merge again.",
                mergeable_pr("behind", "open", false),
            ),
        ] {
            let (octocrab, server) = rebase_test_client(vec![
                (status, format!(r#"{{"message":"{message}"}}"#)),
                (200, pr),
                (201, POSTED_COMMENT.to_owned()),
            ])
            .await;
            let error = merge_test_error(&octocrab).await;
            let mut prompted = false;

            let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
                prompted = true;
                Ok(true)
            })
            .await
            .expect("rebase request");

            assert!(
                requested.is_some(),
                "PR should get a rebase request: {message}"
            );
            assert!(prompted);

            let (updates, mut receiver) = tokio::sync::mpsc::unbounded_channel();
            let error = finish_rebase_recovery(error, &updates, Ok(requested));
            receiver.try_recv().expect("watch the requested rebase");
            assert!(
                !is_reportable_merge_failure(&error),
                "rebase recovery must not fail the run: {error:?}"
            );

            let requests = server.await.expect("test server");
            assert_eq!(requests.len(), 3);
            assert!(requests
                .get(1)
                .expect("PR lookup")
                .starts_with("GET /repos/example/repo/pulls/12 "));
            let comment = requests.last().expect("comment request");
            assert!(comment.starts_with("POST /repos/example/repo/issues/12/comments "));
            assert!(comment.ends_with(r#"{"body":"@dependabot rebase"}"#));
        }
    }

    #[tokio::test]
    async fn tracks_recovery_from_the_head_checked_before_the_rebase() {
        let mut info = merge_info();
        info.pr.head_sha = "stale".to_owned();

        let (octocrab, server) = rebase_test_client(vec![
            (405, r#"{"message":"Pull Request is not mergeable"}"#.to_owned()),
            (200, conflicted_pr("false", "open")),
            (201, POSTED_COMMENT.to_owned()),
            (200, r#"{"data":{"repository":{"pullRequest":{"headRefOid":"head","closed":false,"comments":{"nodes":[]}}}}}"#.to_owned()),
            (200, r#"{"data":{"repository":{"pullRequest":{"headRefOid":"rebased","closed":false,"comments":{"nodes":[]}}}}}"#.to_owned()),
        ]).await;
        let error = merge_test_error(&octocrab).await;
        let requested = offer_rebase(&octocrab, &info, &error, || Ok(true)).await;

        let (updates, receiver) = tokio::sync::mpsc::unbounded_channel();
        let error = finish_rebase_recovery(error, &updates, requested);
        drop(updates);
        assert!(!is_reportable_merge_failure(&error));

        tokio::time::timeout(
            std::time::Duration::from_secs(10),
            crate::app::process::updates::monitor_updates(&octocrab, receiver, None),
        )
        .await
        .expect("finish after a new commit")
        .expect("track rebase");

        let requests = tokio::time::timeout(std::time::Duration::from_secs(1), server)
            .await
            .expect("keep polling while the head is unchanged")
            .expect("test server");
        assert_eq!(requests.len(), 5);
    }

    #[tokio::test]
    async fn outdated_rebase_requires_a_current_open_unmerged_behind_branch() {
        for (mergeable_state, state, merged) in [
            ("clean", "open", false),
            ("blocked", "open", false),
            ("unknown", "open", false),
            ("behind", "closed", false),
            ("behind", "open", true),
        ] {
            let (octocrab, server) = rebase_test_client(vec![
                (
                    400,
                    r#"{"status":"failed","details":{"message":"Head branch is out of date. Review and try the merge again."}}"#
                        .to_owned(),
                ),
                (200, mergeable_pr(mergeable_state, state, merged)),
            ])
            .await;
            let error = test_merge_request(
                &octocrab,
                "example",
                "repo",
                12,
                "head",
                MergeOperation::Direct(MergeMethod::Merge),
            )
            .await
            .expect_err("outdated head branch");
            let mut prompted = false;

            let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
                prompted = true;
                Ok(true)
            })
            .await
            .expect("ineligible PR");

            assert!(requested.is_none());
            assert!(
                !prompted,
                "mergeable_state={mergeable_state}, state={state}, merged={merged}"
            );
            assert_eq!(server.await.expect("test server").len(), 2);
        }
    }

    #[tokio::test]
    async fn conflict_rebase_does_not_comment_when_declined() {
        let (octocrab, server) = rebase_test_client(vec![
            (
                405,
                r#"{"message":"Pull Request is not mergeable"}"#.to_owned(),
            ),
            (200, conflicted_pr("false", "open")),
        ])
        .await;
        let error = merge_test_error(&octocrab).await;
        let mut prompted = false;

        let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
            prompted = true;
            Ok(false)
        })
        .await
        .expect("declined rebase");

        assert!(requested.is_none());
        assert!(prompted);
        assert_eq!(server.await.expect("test server").len(), 2);

        let (updates, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let error = finish_rebase_recovery(error, &updates, Ok(requested));
        assert!(is_reportable_merge_failure(&error));
    }

    #[tokio::test]
    async fn conflict_rebase_requires_current_open_conflicts() {
        for (mergeable, state) in [("true", "open"), ("null", "open"), ("false", "closed")] {
            let (octocrab, server) = rebase_test_client(vec![
                (
                    405,
                    r#"{"message":"Pull Request is not mergeable"}"#.to_owned(),
                ),
                (200, conflicted_pr(mergeable, state)),
            ])
            .await;
            let error = merge_test_error(&octocrab).await;
            let mut prompted = false;

            let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
                prompted = true;
                Ok(true)
            })
            .await
            .expect("ineligible PR");

            assert!(requested.is_none());
            assert!(!prompted, "mergeable={mergeable}, state={state}");
            assert_eq!(server.await.expect("test server").len(), 2);
        }
    }

    #[tokio::test]
    async fn conflict_rebase_ignores_unrelated_merge_failures() {
        for status in [403, 409, 429, 500] {
            let (octocrab, server) = rebase_test_client(vec![(
                status,
                r#"{"message":"Unrelated merge failure"}"#.to_owned(),
            )])
            .await;
            let error = merge_test_error(&octocrab).await;
            let mut prompted = false;

            let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
                prompted = true;
                Ok(true)
            })
            .await
            .expect("unrelated failure");

            assert!(requested.is_none());
            assert!(!prompted, "HTTP {status}");
            assert_eq!(server.await.expect("test server").len(), 1);
        }
    }

    #[tokio::test]
    async fn rebase_handles_graphql_branch_update_errors() {
        #[derive(serde::Serialize)]
        struct GraphqlRequest<'a> {
            query: &'a str,
            variables: (),
        }

        for (message, pr) in [
            (
                "Pull Request has merge conflicts",
                conflicted_pr("false", "open"),
            ),
            (
                "Head branch is out of date. Review and try the merge again.",
                mergeable_pr("behind", "open", false),
            ),
        ] {
            let (octocrab, server) = rebase_test_client(vec![
                (200, format!(r#"{{"errors":[{{"message":"{message}"}}]}}"#)),
                (200, pr),
            ])
            .await;
            let error = octocrab.graphql::<()>(&GraphqlRequest {
                query: "mutation { enqueuePullRequest(input: {pullRequestId: \"test\"}) { mergeQueueEntry { id } } }",
                variables: (),
            }).await.expect_err("GraphQL merge failure");
            let error = Report::new(error).change_context(AppError::ApproveMerge);
            let mut prompted = false;

            let requested = offer_rebase(&octocrab, &merge_info(), &error, || {
                prompted = true;
                Ok(false)
            })
            .await
            .expect("declined rebase");

            assert!(prompted);
            assert!(requested.is_none());
            assert_eq!(server.await.expect("test server").len(), 2);
        }
    }

    #[tokio::test]
    async fn conflict_rebase_reports_comment_failures() {
        let (octocrab, server) = rebase_test_client(vec![
            (
                405,
                r#"{"message":"Pull Request is not mergeable"}"#.to_owned(),
            ),
            (200, conflicted_pr("false", "open")),
            (403, r#"{"message":"Resource not accessible"}"#.to_owned()),
        ])
        .await;
        let error = merge_test_error(&octocrab).await;

        let error = offer_rebase(&octocrab, &merge_info(), &error, || Ok(true))
            .await
            .expect_err("failed comment");

        assert_matches!(error.current_context(), AppError::Comment);
        assert!(format!("{error:?}").contains("Resource not accessible"));
        assert_eq!(server.await.expect("test server").len(), 3);

        let (updates, _receiver) = tokio::sync::mpsc::unbounded_channel();
        let error =
            finish_rebase_recovery(Report::new(AppError::ApproveMerge), &updates, Err(error));
        assert!(is_reportable_merge_failure(&error));
        assert!(format!("{error:?}").contains("Resource not accessible"));
    }

    #[tokio::test]
    async fn merge_batch_continues_after_a_conflict() {
        let mut attempted = Vec::new();
        let mut completed = Vec::new();
        let prs = [1, 2, 3, 4];

        let failures = process_merge_batch(
            &prs,
            async |pr| {
                attempted.push(*pr);

                if *pr == 2 || *pr == 4 {
                    return Err(Report::new(AppError::ApproveMerge)
                        .attach("Pull Request has merge conflicts"));
                }

                completed.push(*pr);
                Ok(())
            },
            async |_, error| error,
            std::future::pending(),
        )
        .await;

        assert_eq!(attempted, [1, 2, 3, 4]);
        assert_eq!(completed, [1, 3]);
        assert_eq!(
            failures.iter().map(|(pr, _)| **pr).collect::<Vec<_>>(),
            [2, 4]
        );
        assert!(
            format!("{:?}", failures.first().expect("first failure").1).contains("merge conflicts")
        );
    }

    #[tokio::test]
    async fn merge_batch_returns_no_failures_when_all_prs_succeed() {
        let mut completed = Vec::new();
        let prs = [1, 2];

        let failures = process_merge_batch(
            &prs,
            async |pr| {
                completed.push(*pr);
                Ok(())
            },
            async |_, error| error,
            std::future::pending(),
        )
        .await;

        assert_eq!(completed, prs);
        assert!(failures.is_empty());
    }

    #[tokio::test]
    async fn merge_batch_skips_remaining_prs_when_a_merge_result_is_unconfirmed() {
        let mut attempted = Vec::new();
        let prs = [1, 2, 3];

        let failures = process_merge_batch(
            &prs,
            async |pr| {
                attempted.push(*pr);

                Err(Report::new(AsyncMergeError::Unconfirmed)
                    .change_context(AppError::ApproveMerge))
            },
            async |_, error| error,
            std::future::pending(),
        )
        .await;

        assert_eq!(attempted, [1]);
        assert_eq!(failures.len(), 3);
        assert!(failures.iter().skip(1).all(|(_, error)| {
            format!("{error:?}")
                .contains("Skipped because an earlier merge result is not confirmed")
        }));
    }

    #[tokio::test]
    async fn cancelling_the_batch_keeps_completed_merges_and_skips_new_submissions() {
        let prs = [1, 2, 3];
        let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel();
        let mut cancel_tx = Some(cancel_tx);
        let mut attempted = Vec::new();

        let failures = process_merge_batch(
            &prs,
            async |pr| {
                attempted.push(*pr);
                cancel_tx
                    .take()
                    .expect("one submission")
                    .send(())
                    .expect("cancel listener");
                Ok(())
            },
            async |_, error| error,
            async {
                cancel_rx.await.expect("cancel sender");
                Ok(())
            },
        )
        .await;

        assert_eq!(attempted, [1]);
        assert_eq!(
            failures.iter().map(|(pr, _)| **pr).collect::<Vec<_>>(),
            [2, 3]
        );
        assert!(failures
            .first()
            .expect("cancelled item")
            .1
            .downcast_ref::<MergeWaitCancelled>()
            .is_some());
        assert_matches!(
            failures
                .last()
                .expect("skipped item")
                .1
                .downcast_ref::<MergeSkipped>(),
            Some(MergeSkipped::Cancelled)
        );
    }

    #[tokio::test]
    async fn merge_batch_offers_recovery_before_submitting_the_next_pull_request() {
        use std::cell::RefCell;

        let prs = [1, 2];
        let events = RefCell::new(Vec::new());
        let failures = process_merge_batch(
            &prs,
            async |pr| {
                events.borrow_mut().push(format!("submit {pr}"));
                if *pr == 1 {
                    Err(crate::app::merge_results::merge_failed(
                        "Pull request has merge conflicts",
                    ))
                } else {
                    Ok(())
                }
            },
            async |pr, error| {
                events.borrow_mut().push(format!("offer recovery {pr}"));
                error
            },
            std::future::pending(),
        )
        .await;

        assert_eq!(
            *events.borrow(),
            ["submit 1", "offer recovery 1", "submit 2"]
        );
        assert_eq!(failures.len(), 1);
    }
}
