use std::{assert_matches, time::Duration};

use super::*;
use crate::{
    app::{
        merge_results::{fetch_merge_progress, monitor_merge_results, MergeWaitCancelled},
        process::{merge_batch::finish_merge_batch, test_support::*},
        state::ReviewState,
    },
    github::CiStatus,
};

fn queue_snapshot(uses_queue: bool, queued: bool) -> String {
    inspection_snapshot(uses_queue, queued, "CLEAN", None)
}

fn inspection_snapshot(uses_queue: bool, queued: bool, state: &str, ci: Option<&str>) -> String {
    let queue = if uses_queue {
        r#"{"id":"queue-id"}"#
    } else {
        "null"
    };
    let entry = if queued {
        r#"{"position":1,"state":"AWAITING_CHECKS"}"#
    } else {
        "null"
    };

    let rollup = ci.map_or_else(|| "null".to_owned(), |ci| format!(r#"{{"state":"{ci}"}}"#));

    format!(
        r#"{{"data":{{"repository":{{"mergeQueue":{queue},"pullRequest":{{"id":"pull-request-id","headRefOid":"head","mergeStateStatus":"{state}","isDraft":false,"statusCheckRollup":{rollup},"mergeQueueEntry":{entry},"autoMergeRequest":null}}}}}}}}"#
    )
}

fn approval_review() -> String {
    r#"{"id":1,"node_id":"review-id","html_url":"https://example.com/review/1"}"#.to_owned()
}

const REPO: &str = r#"{"id":1,"name":"repo","url":"https://api.github.com/repos/example/repo","allow_merge_commit":true}"#;

#[tokio::test]
async fn batch_distinguishes_blocked_prs_from_authentication_errors() {
    let closed = r#"{"data":{"repository":{"pullRequest":{"state":"CLOSED","mergeable":"UNKNOWN","mergeStateStatus":"UNKNOWN","commits":{"nodes":[]}}}}}"#;
    for (queued, status, body) in [
        (false, 422, r#"{"message":"Review cannot be submitted"}"#),
        (true, 200, closed),
        (false, 401, r#"{"message":"Bad credentials"}"#),
    ] {
        let (octocrab, server) = rebase_test_client(vec![
            (200, REPO.to_owned()),
            (200, queue_snapshot(queued, queued)),
            (status, body.to_owned()),
        ])
        .await;
        let app = merge_test_app(octocrab);
        let mut urls = std::collections::HashSet::new();
        let result = app
            .approve_batch(
                &[merge_info()],
                false,
                &mut ReviewState::default(),
                camino::Utf8Path::new("unused"),
                &mut urls,
            )
            .await;

        if status == 401 {
            let error = result.expect_err("authentication failure");
            assert!(format!("{error:?}").contains("Bad credentials"));
        } else {
            result.expect("PR needs manual attention");
        }

        assert!(urls.is_empty());
        assert_eq!(server.await.expect("test server").len(), 3);
    }
}

#[tokio::test]
async fn batch_skips_unavailable_merge_methods_and_changed_commits_without_approving() {
    for dry_run in [false, true] {
        let (octocrab, server) = rebase_test_client(vec![
            (200, REPO.replace("true", "false")),
            (200, REPO.to_owned()),
            (200, queue_snapshot(false, false)),
        ])
        .await;
        let mut app = merge_test_app(octocrab);
        app.cli.dry_run = dry_run;

        let mut changed = merge_info();
        changed.repo = "example/other".to_owned();
        changed.repo_name = "other".to_owned();
        changed.pr.head_sha = "old-head".to_owned();

        let mut urls = std::collections::HashSet::new();
        app.approve_batch(
            &[merge_info(), changed],
            false,
            &mut ReviewState::default(),
            camino::Utf8Path::new("unused"),
            &mut urls,
        )
        .await
        .expect("skip both PRs");

        assert!(urls.is_empty());
        let requests = server.await.expect("test server");
        assert!(requests
            .last()
            .expect("inspection")
            .contains("MergeQueueStatus"));
    }
}

#[tokio::test]
async fn a_batch_continues_after_a_rejected_merge_and_records_only_successful_updates() {
    use crate::github::parse_dep_update;
    let merged = r#"{"data":{"repository":{"pullRequest":{"state":"MERGED","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","mergeQueueEntry":null,"autoMergeRequest":null,"commits":{"nodes":[]}}}}}"#;
    let (octocrab, server) = rebase_test_client(vec![
        (200, REPO.to_owned()),
        (200, queue_snapshot(false, false)),
        (200, approval_review()),
        (
            400,
            r#"{"status":"failed","details":{"message":"Required review is missing"}}"#.to_owned(),
        ),
        (200, queue_snapshot(false, false)),
        (200, approval_review()),
        (
            200,
            r#"{"status":"merged","details":{"sha":"merge"}}"#.to_owned(),
        ),
        (
            200,
            inspection_snapshot(false, false, "BLOCKED", Some("FAILURE")),
        ),
        (
            200,
            inspection_snapshot(true, true, "BLOCKED", Some("PENDING")),
        ),
        (200, merged.to_owned()),
    ])
    .await;
    let app = merge_test_app(octocrab);
    let dir = tempfile::tempdir().expect("temporary review state");
    let path = camino::Utf8Path::from_path(dir.path())
        .expect("path")
        .join("state.toml");
    let items = [
        (13, "blocked", CiStatus::Passing),
        (12, "foo", CiStatus::Passing),
        (11, "bar", CiStatus::Blocked),
        (10, "baz", CiStatus::Blocked),
    ]
    .map(|(number, name, ci)| {
        let title = format!("Bump {name} from 1 to 2");
        let mut item = review_item(number, &title, ci);
        item.pr.dep_update = parse_dep_update(&title, "dependabot/cargo/pkg");
        item
    });

    let mut urls = std::collections::HashSet::new();
    app.approve_batch(&items, false, &mut ReviewState::default(), &path, &mut urls)
        .await
        .expect("batch");
    let requests = server.await.expect("server");
    assert_eq!(
        requests
            .iter()
            .filter(|request| request.contains("/reviews "))
            .count(),
        2
    );

    let saved = ReviewState::load_from_path(&path).expect("saved approvals");
    assert_eq!(saved.highest_approved_for("cargo", "blocked"), None);
    assert_eq!(saved.highest_approved_for("cargo", "foo"), Some("2"));
    assert_eq!(saved.highest_approved_for("cargo", "bar"), None);
    assert_eq!(saved.highest_approved_for("cargo", "baz"), None);
    assert_eq!(
        urls,
        [12, 10]
            .map(|number| format!("https://api.github.com/repos/example/repo/pulls/{number}"))
            .into_iter()
            .collect()
    );
}

#[tokio::test]
async fn public_preview_reads_the_merge_state_without_graphql() {
    let response = r#"{"node_id":"pr","head":{"ref":"dependabot/test","sha":"head"},"draft":false,"mergeable_state":"unstable"}"#;
    let (octocrab, server) = rebase_test_client(vec![(200, response.to_owned())]).await;
    let mut app = merge_test_app(octocrab);
    app.authenticated = false;
    app.cli.dry_run = true;

    let status = app
        .fetch_merge_queue_status("example", "repo", 12, "main")
        .await
        .expect("public PR status");

    assert_eq!(status.review.ci, Some(CiStatus::OptionalFailures));
    let requests = server.await.expect("inspection");
    assert!(requests
        .first()
        .expect("query")
        .starts_with("GET /repos/example/repo/pulls/12 "));
}

#[tokio::test]
async fn inspection_distinguishes_optional_failures_from_blocking_rules() {
    for (state, ci, expected) in [
        ("CLEAN", None, Some(CiStatus::Passing)),
        ("HAS_HOOKS", Some("SUCCESS"), Some(CiStatus::Passing)),
        (
            "UNSTABLE",
            Some("FAILURE"),
            Some(CiStatus::OptionalFailures),
        ),
        (
            "UNSTABLE",
            Some("PENDING"),
            Some(CiStatus::OptionalFailures),
        ),
        ("BLOCKED", Some("FAILURE"), Some(CiStatus::Blocked)),
        ("BLOCKED", Some("PENDING"), Some(CiStatus::Blocked)),
        ("BLOCKED", None, Some(CiStatus::Blocked)),
        ("BEHIND", Some("SUCCESS"), Some(CiStatus::Blocked)),
        ("DIRTY", Some("SUCCESS"), Some(CiStatus::Blocked)),
        ("UNKNOWN", Some("SUCCESS"), None),
    ] {
        let body = inspection_snapshot(false, false, state, ci);
        let (octocrab, server) = rebase_test_client(vec![(200, body)]).await;
        let app = merge_test_app(octocrab);
        let status = app
            .fetch_merge_queue_status("example", "repo", 12, "main")
            .await
            .expect("inspect PR");
        assert_eq!(status.review.ci, expected, "{state}");
        assert_eq!(status.review.has_failures, ci == Some("FAILURE"));

        let requests = server.await.expect("inspection");
        let request = requests.first().expect("query");
        assert!(request.contains("mergeStateStatus"));
        assert!(request.contains("statusCheckRollup"));
    }
}

#[tokio::test]
async fn unreadable_merge_status_never_authorizes_approval() {
    for (code, response) in [
        (403, r#"{"message":"No access"}"#.to_owned()),
        (
            200,
            queue_snapshot(false, false).replace(r#""mergeStateStatus":"CLEAN","#, ""),
        ),
        (
            200,
            r#"{"errors":[{"message":"Access denied"}]}"#.to_owned(),
        ),
    ] {
        let (octocrab, server) = rebase_test_client(vec![(code, response)]).await;
        let app = merge_test_app(octocrab);

        let error = app
            .approve_and_merge(&merge_info(), MergeMethod::Merge, true, None)
            .await
            .expect_err("cannot inspect PR");
        assert_matches!(error.current_context(), AppError::GitHubApi);
        assert_eq!(server.await.expect("inspection").len(), 1);
    }
}

#[tokio::test]
async fn including_failing_ci_enqueues_a_mergeable_pr_with_optional_failures() {
    let snapshot = inspection_snapshot(true, false, "UNSTABLE", Some("FAILURE"));
    let (octocrab, server) = rebase_test_client(vec![
        (200, snapshot.clone()),
        (200, snapshot),
        (200, approval_review()),
        (
            200,
            r#"{"status":"enqueued","details":{"message":"Queued"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);
    let item = review_item(12, "Bump example from 1 to 2", CiStatus::OptionalFailures);

    let skipped = app
        .approve_and_merge(&item, MergeMethod::Merge, false, None)
        .await
        .expect("default action");
    assert_matches!(skipped, ApprovalOutcome::Skipped);

    let submitted = app
        .approve_and_merge(&item, MergeMethod::Merge, true, None)
        .await
        .expect("include optional failures");
    assert_matches!(submitted, ApprovalOutcome::ApprovedAndWaiting);

    let requests = server.await.expect("test server");
    let merge = requests.last().expect("queue request");
    assert!(merge.contains(r#""merge_action":"merge_queue""#));
    assert!(merge.contains(r#""bypass_rules":false"#));
}

#[tokio::test]
async fn including_failing_ci_skips_a_newly_blocked_pr() {
    let blocked = inspection_snapshot(false, false, "BLOCKED", Some("FAILURE"));
    let (octocrab, server) = rebase_test_client(vec![(200, blocked)]).await;
    let app = merge_test_app(octocrab);

    let (mode, _) = app.approval_plan(&merge_info(), true).await.expect("plan");

    assert_eq!(mode, ApprovalMode::Skip);
    assert_eq!(server.await.expect("inspection").len(), 1);
}

#[tokio::test]
async fn approval_and_direct_merge_use_the_same_inspected_commit() {
    let (octocrab, server) = rebase_test_client(vec![
        (200, queue_snapshot(false, false)),
        (200, approval_review()),
        (
            200,
            r#"{"status":"merged","details":{"sha":"merged-head"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = app
        .approve_and_merge(&merge_info(), MergeMethod::Squash, false, None)
        .await
        .expect("approved and merged");

    assert_matches!(outcome, ApprovalOutcome::Merged);

    let requests = server.await.expect("test server");
    let approval = requests.get(1).expect("approval request");
    let merge = requests.last().expect("merge request");

    assert_eq!(requests.len(), 3);
    assert!(approval.starts_with("POST /repos/example/repo/pulls/12/reviews "));
    assert!(approval.contains(r#""commit_id":"head""#));
    assert!(approval.contains(r#""event":"APPROVE""#));
    assert!(merge.starts_with("PUT /repos/example/repo/pulls/12/merge-async "));
    assert!(merge.contains(r#""sha":"head""#));
    assert!(merge.contains(r#""merge_method":"squash""#));
}

#[tokio::test]
async fn changed_head_requires_a_new_review() {
    let (octocrab, server) = rebase_test_client(vec![(200, queue_snapshot(false, false))]).await;
    let app = merge_test_app(octocrab);
    let mut item = merge_info();
    item.pr.head_sha = "listed-head".to_owned();

    let error = app
        .approve_and_merge(&item, MergeMethod::Merge, true, None)
        .await
        .expect_err("must not approve a different commit");

    assert!(format!("{error:?}").contains("changed"));
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn queued_pr_reports_queue_progress_when_mergeability_is_unknown() {
    let snapshot = inspection_snapshot(true, true, "UNKNOWN", Some("FAILURE"));
    let (octocrab, server) = rebase_test_client(vec![(200, snapshot)]).await;
    let app = merge_test_app(octocrab);

    let (mode, status) = app
        .approval_plan(&merge_info(), false)
        .await
        .expect("inspect PR");

    assert_eq!(mode, ApprovalMode::Watch);
    assert_eq!(
        status.review.description(),
        "In merge queue (position 1) · waiting for queue CI to pass"
    );
    assert_eq!(server.await.expect("inspection").len(), 1);
}

#[tokio::test]
async fn approval_watches_an_already_queued_pull_request_without_submitting_again() {
    let (octocrab, server) = rebase_test_client(vec![(200, queue_snapshot(true, true))]).await;
    let app = merge_test_app(octocrab);
    let mut info = merge_info();
    info.pr.status.ci = Some(CiStatus::Blocked);

    let outcome = app
        .approve_and_merge(&info, MergeMethod::Merge, false, None)
        .await
        .expect("already queued");

    assert_matches!(outcome, ApprovalOutcome::AlreadySubmitted);
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn blocked_pr_skips_approval() {
    let blocked = inspection_snapshot(false, false, "BLOCKED", Some("PENDING"));
    let (octocrab, server) = rebase_test_client(vec![(200, blocked)]).await;
    let app = merge_test_app(octocrab);
    let mut info = merge_info();
    info.pr.status.ci = Some(CiStatus::Blocked);

    let outcome = app
        .approve_and_merge(&info, MergeMethod::Merge, false, None)
        .await
        .expect("blocked merge skipped");

    assert_matches!(outcome, ApprovalOutcome::Skipped);

    let requests = server.await.expect("test server");

    assert_eq!(requests.len(), 1, "a skipped PR must not be approved");
}

#[tokio::test]
async fn direct_merge_uses_async_api_and_waits_for_completion() {
    let pending = r#"{"status":"pending","details":{"uuid":"request-id","merge_method":"squash","merge_action":"direct_merge","expected_head_sha":"head","bypass_rules":false}}"#;
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending.to_owned()),
        (200, pending.to_owned()),
        (
            200,
            r#"{"status":"merged","details":{"sha":"merged-head"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = tokio::time::timeout(
        Duration::from_secs(15),
        app.submit_merge(
            &merge_info(),
            MergeOperation::Direct(MergeMethod::Squash),
            None,
        ),
    )
    .await
    .expect("merge completed within the test deadline")
    .expect("async merge completed");

    assert_matches!(outcome, MergeOutcome::Merged);

    let requests = server.await.expect("test server");
    let submit = requests.first().expect("merge request");

    assert!(submit.starts_with("PUT /repos/example/repo/pulls/12/merge-async "));
    assert!(requests.iter().all(|request| {
        let versions = request
            .lines()
            .filter(|line| {
                line.to_ascii_lowercase()
                    .starts_with("x-github-api-version:")
            })
            .collect::<Vec<_>>();

        versions == ["x-github-api-version: 2026-03-10"]
    }));
    assert!(submit.contains(r#""sha":"head""#));
    assert!(submit.contains(r#""merge_method":"squash""#));
    assert!(submit.contains(r#""merge_action":"direct_merge""#));
    assert!(submit.contains(r#""bypass_rules":false"#));
    assert!(requests.iter().skip(1).all(|request| {
        request.starts_with("GET /repos/example/repo/pulls/12/merge-async/request-id ")
    }));
}

#[tokio::test]
async fn queue_insertion_uses_async_api_without_a_merge_method() {
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending_merge("merge", "merge_queue", "head", false)),
        (
            200,
            r#"{"status":"enqueued","details":{"message":"Queued"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = app
        .enqueue_pull_request(&merge_info(), None)
        .await
        .expect("queue insertion");

    assert_matches!(outcome, EnqueuePullRequestOutcome::Queued);

    let requests = server.await.expect("test server");
    let submit = requests.first().expect("merge request");

    assert!(submit.starts_with("PUT /repos/example/repo/pulls/12/merge-async "));
    assert!(submit.contains(r#""merge_action":"merge_queue""#));
    assert!(submit.contains(r#""sha":"head""#));
    assert!(submit.contains(r#""bypass_rules":false"#));
    assert!(!submit.contains("merge_method"));
    assert_eq!(requests.len(), 2);
}

#[tokio::test]
async fn queue_insertion_preserves_auto_merge_fallback_for_expected_checks() {
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending_merge("merge", "merge_queue", "head", false)),
        (200, r#"{"status":"failed","details":{"message":"Pull request 4 of 4 required status checks are expected."}}"#.to_owned()),
        (200, r#"{"data":{"enablePullRequestAutoMerge":{"pullRequest":{"id":"pull-request-id"}}}}"#.to_owned()),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = app
        .enqueue_pull_request(&merge_info(), None)
        .await
        .expect("required checks result");

    assert_matches!(outcome, EnqueuePullRequestOutcome::AwaitingRequiredChecks);

    app.enable_auto_merge_for_pull_request("pull-request-id", "head", MergeMethod::Merge)
        .await
        .expect("auto-merge enabled");

    let requests = server.await.expect("test server");
    let auto_merge = requests.last().expect("auto-merge request");

    assert!(auto_merge.starts_with("POST /graphql "));
    assert!(auto_merge.contains("enablePullRequestAutoMerge"));
    assert!(auto_merge.contains(r#""expectedHeadOid":"head""#));
}

#[tokio::test]
async fn queue_insertion_distinguishes_already_merged_pull_requests() {
    let (octocrab, server) = rebase_test_client(vec![(
        200,
        r#"{"status":"merged","details":{"sha":"merged-head"}}"#.to_owned(),
    )])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = app
        .enqueue_pull_request(&merge_info(), None)
        .await
        .expect("already merged");

    assert_matches!(outcome, EnqueuePullRequestOutcome::Merged);
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn direct_merge_watches_a_queued_result_instead_of_reporting_it_as_merged() {
    let (octocrab, server) = rebase_test_client(vec![
        (200, queue_snapshot(false, false)),
        (200, approval_review()),
        (
            200,
            r#"{"status":"enqueued","details":{"message":"Already queued"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let outcome = app
        .approve_and_merge(&merge_info(), MergeMethod::Merge, false, None)
        .await
        .expect("queue insertion");

    assert_matches!(outcome, ApprovalOutcome::ApprovedAndWaiting);
    assert_eq!(server.await.expect("test server").len(), 3);
}

#[tokio::test]
async fn async_merge_follows_a_matching_existing_request() {
    let (octocrab, server) = rebase_test_client(vec![
        (409, pending_merge("squash", "direct_merge", "head", false)),
        (
            200,
            r#"{"status":"merged","details":{"sha":"merged-head"}}"#.to_owned(),
        ),
    ])
    .await;

    let outcome = test_merge_request(
        &octocrab,
        "example",
        "repo",
        12,
        "head",
        MergeOperation::Direct(MergeMethod::Squash),
    )
    .await
    .expect("existing merge completed");

    assert_eq!(outcome, MergeOutcome::Merged);

    let requests = server.await.expect("test server");

    assert_eq!(requests.len(), 2);
    assert!(requests
        .last()
        .expect("poll request")
        .starts_with("GET /repos/example/repo/pulls/12/merge-async/request-id "));
}

#[tokio::test]
async fn submitting_an_async_merge_returns_before_polling() {
    let (octocrab, server) = rebase_test_client(vec![(
        202,
        pending_merge("merge", "direct_merge", "head", false),
    )])
    .await;

    let status = AsyncMerge::new(&octocrab)
        .start(
            "example",
            "repo",
            12,
            "head",
            MergeOperation::Direct(MergeMethod::Merge),
        )
        .await
        .expect("accepted merge request");

    assert_matches!(status, crate::app::async_merge::MergeStatus::Pending(_));
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn temporary_poll_errors_retry_without_resubmitting_the_merge() {
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending_merge("merge", "direct_merge", "head", false)),
        (503, r#"{"message":"Service unavailable"}"#.to_owned()),
        (502, "<html>Bad Gateway</html>".to_owned()),
        (503, String::new()),
        (429, "Too many requests".to_owned()),
        (200, r#"{"status":"merged","details":{}}"#.to_owned()),
    ])
    .await;
    let status = AsyncMerge::new(&octocrab)
        .start(
            "example",
            "repo",
            12,
            "head",
            MergeOperation::Direct(MergeMethod::Merge),
        )
        .await
        .expect("accepted request");
    let mut messages = Vec::new();

    let outcome = wait_for_async_merge(
        &octocrab,
        status,
        |message| messages.push(message.to_owned()),
        std::future::pending(),
    )
    .await
    .expect("confirmed merge");

    assert_eq!(outcome, MergeOutcome::Merged);
    assert_eq!(
        messages,
        [
            "Merging",
            "Status unavailable; retrying (Ctrl+C to stop waiting)"
        ]
    );

    let requests = server.await.expect("test server");
    assert_eq!(requests.len(), 6);
    assert!(requests
        .iter()
        .skip(1)
        .all(|request| request
            .starts_with("GET /repos/example/repo/pulls/12/merge-async/request-id ")));
}

#[tokio::test]
async fn cancelling_an_async_merge_only_stops_the_local_wait() {
    let (octocrab, server) = rebase_test_client(vec![(
        202,
        pending_merge("merge", "merge_queue", "head", false),
    )])
    .await;
    let status = AsyncMerge::new(&octocrab)
        .start("example", "repo", 12, "head", MergeOperation::Queue)
        .await
        .expect("accepted request");

    let error = wait_for_async_merge(&octocrab, status, |_| {}, async { Ok(()) })
        .await
        .expect_err("cancelled wait");

    assert!(error.downcast_ref::<MergeWaitCancelled>().is_some());
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn results_screen_polls_ci_queue_and_the_actual_merge() {
    let snapshot = |state, ci, queue| {
        format!(
            r#"{{"data":{{"repository":{{"pullRequest":{{"state":"{state}","mergeable":"MERGEABLE","mergeStateStatus":"BLOCKED","mergeQueueEntry":{queue},"autoMergeRequest":{{"enabledAt":"2026-10-02T12:00:00Z"}},"commits":{{"nodes":[{{"commit":{{"statusCheckRollup":{{"state":"{ci}"}}}}}}]}}}}}}}}}}"#
        )
    };
    let (octocrab, server) = rebase_test_client(vec![
        (200, snapshot("OPEN", "PENDING", "null")),
        (
            200,
            snapshot(
                "OPEN",
                "SUCCESS",
                r#"{"position":2,"state":"AWAITING_CHECKS"}"#,
            ),
        ),
        (200, snapshot("MERGED", "SUCCESS", "null")),
    ])
    .await;
    let info = merge_info();
    let mut messages = Vec::new();

    let results = monitor_merge_results(
        &[&info],
        async |info| {
            fetch_merge_progress(&octocrab, &info.owner, &info.repo_name, info.pr.number).await
        },
        |_, progress| messages.push(progress.message().to_owned()),
        async |_, error| error,
        std::future::pending(),
    )
    .await;

    assert!(results.failures.is_empty());
    assert!(results.cancelled.is_empty());
    assert_eq!(
        messages,
        [
            "Waiting for CI to pass",
            "In merge queue (position 2) · waiting for queue CI to pass",
            "Merged"
        ]
    );

    let requests = server.await.expect("test server");
    assert_eq!(requests.len(), 3);
    assert!(requests
        .iter()
        .all(|request| request.starts_with("POST /graphql ")
            && request.contains("statusCheckRollup")
            && request.contains("mergeQueueEntry { position state }")));
}

#[tokio::test]
async fn results_screen_retries_non_json_errors_until_the_merge_is_confirmed() {
    let merged = r#"{"data":{"repository":{"pullRequest":{"state":"MERGED","mergeable":"MERGEABLE","mergeStateStatus":"CLEAN","mergeQueueEntry":null,"autoMergeRequest":null,"commits":{"nodes":[]}}}}}"#;
    let (octocrab, server) = rebase_test_client(vec![
        (503, "Service unavailable".to_owned()),
        (200, merged.to_owned()),
    ])
    .await;
    let info = merge_info();
    let mut messages = Vec::new();

    let results = monitor_merge_results(
        &[&info],
        async |info| {
            fetch_merge_progress(&octocrab, &info.owner, &info.repo_name, info.pr.number).await
        },
        |_, progress| messages.push(progress.message().to_owned()),
        async |_, error| error,
        std::future::pending(),
    )
    .await;

    assert!(
        results.failures.is_empty(),
        "{:?}",
        results.failures.first().map(|(_, error)| error)
    );
    assert!(results.cancelled.is_empty());
    assert_eq!(
        messages,
        [
            "Status unavailable; retrying (Ctrl+C to stop waiting)",
            "Merged"
        ]
    );

    let requests = server.await.expect("test server");
    assert_eq!(requests.len(), 2);
    assert!(requests
        .iter()
        .all(|request| request.starts_with("POST /graphql ")));
}

#[tokio::test]
async fn results_screen_keeps_fetch_errors_distinct_from_merge_failures() {
    for (status, body, retryable) in [
        (403, r#"{"message":"API rate limit exceeded"}"#, true),
        (403, r#"{"message":"Resource not accessible"}"#, false),
        (503, r#"{"message":"Service unavailable"}"#, true),
        (502, "<html>Bad Gateway</html>", true),
        (503, "", true),
        (429, "Too many requests", true),
        (401, "Unauthorized", false),
        (403, "Forbidden", false),
        (404, "Not found", false),
        (200, "Invalid JSON", false),
        (200, r#"{"data":{"repository":{}}}"#, false),
        (
            200,
            r#"{"errors":[{"message":"Resource not accessible"}]}"#,
            false,
        ),
    ] {
        let (octocrab, server) = rebase_test_client(vec![(status, body.to_owned())]).await;

        let error = fetch_merge_progress(&octocrab, "example", "repo", 12)
            .await
            .expect_err("unavailable status");

        assert_matches!(
            error.downcast_ref::<AsyncMergeError>(),
            Some(AsyncMergeError::Unconfirmed)
        );
        assert_eq!(
            crate::app::merge_results::retryable_poll_error(&error),
            retryable,
            "HTTP {status}: {body}"
        );
        assert_eq!(server.await.expect("test server").len(), 1);
    }
}

#[tokio::test]
async fn async_merge_rejects_existing_requests_with_different_options() {
    for (method, action, sha, bypass) in [
        ("merge", "direct_merge", "head", false),
        ("squash", "merge_queue", "head", false),
        ("squash", "direct_merge", "other-head", false),
        ("squash", "direct_merge", "head", true),
    ] {
        let (octocrab, server) =
            rebase_test_client(vec![(409, pending_merge(method, action, sha, bypass))]).await;

        let error = test_merge_request(
            &octocrab,
            "example",
            "repo",
            12,
            "head",
            MergeOperation::Direct(MergeMethod::Squash),
        )
        .await
        .expect_err("different merge options");

        assert_matches!(
            error.downcast_ref::<AsyncMergeError>(),
            Some(AsyncMergeError::Unconfirmed)
        );
        finish_merge_batch(std::iter::once((&merge_info(), error)))
            .expect("a conflicting pending request needs manual review");
        assert_eq!(server.await.expect("test server").len(), 1);
    }
}

#[tokio::test]
async fn direct_merge_does_not_resubmit_after_a_poll_failure() {
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending_merge("merge", "direct_merge", "head", false)),
        (403, r#"{"message":"Resource not accessible"}"#.to_owned()),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let error = app
        .submit_merge(
            &merge_info(),
            MergeOperation::Direct(MergeMethod::Merge),
            None,
        )
        .await
        .expect_err("unconfirmed merge result");

    assert_matches!(
        error.downcast_ref::<AsyncMergeError>(),
        Some(AsyncMergeError::Unconfirmed)
    );
    assert!(format!("{error:?}").contains("Resource not accessible"));
    assert_eq!(server.await.expect("test server").len(), 2);
}

#[tokio::test]
async fn async_merge_preserves_immediate_failed_results() {
    let (octocrab, server) = rebase_test_client(vec![(
        400,
        r#"{"status":"failed","details":{"message":"Pull request is still a draft"}}"#.to_owned(),
    )])
    .await;

    let error = test_merge_request(
        &octocrab,
        "example",
        "repo",
        12,
        "head",
        MergeOperation::Queue,
    )
    .await
    .expect_err("draft pull request");

    assert_matches!(error.downcast_ref::<AsyncMergeError>(), Some(AsyncMergeError::Failed { message }) if message == "Pull request is still a draft");
    assert_eq!(server.await.expect("test server").len(), 1);
}

#[tokio::test]
async fn queue_insertion_does_not_enable_auto_merge_for_other_failures() {
    let (octocrab, server) = rebase_test_client(vec![
        (202, pending_merge("merge", "merge_queue", "head", false)),
        (
            200,
            r#"{"status":"failed","details":{"message":"Required review is missing"}}"#.to_owned(),
        ),
    ])
    .await;
    let app = merge_test_app(octocrab);

    let error = app
        .enqueue_pull_request(&merge_info(), None)
        .await
        .expect_err("required review failure");

    assert!(format!("{error:?}").contains("Required review is missing"));
    assert_eq!(server.await.expect("test server").len(), 2);
}

#[test]
fn classifies_required_checks_expected_errors() {
    assert!(awaiting_required_checks(
        "Pull request 4 of 4 required status checks are expected."
    ));
}

#[test]
fn rejects_unrelated_or_empty_required_check_errors() {
    assert!(!awaiting_required_checks("Pull request is not mergeable"));
    assert!(!awaiting_required_checks(""));
}
