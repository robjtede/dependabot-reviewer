use std::time::Duration;

use error_stack::{Report, ResultExt as _};
use futures_util::{stream, StreamExt as _};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Semaphore};

use super::{status_rows::PrStatusRows, ReviewItem};
use crate::{app::merge_results::retryable_poll_error, error::AppError};

#[derive(Debug)]
pub(super) struct PendingUpdate {
    owner: String,
    repo: String,
    number: u64,
    head: String,
    comment_id: String,
}

impl PendingUpdate {
    pub(super) async fn post(
        octocrab: &octocrab::Octocrab,
        item: &ReviewItem,
        head: &str,
        command: &str,
    ) -> Result<Self, Report<AppError>> {
        let comment = octocrab
            .issues(&item.owner, &item.repo_name)
            .create_comment(item.pr.number, command)
            .await
            .change_context(AppError::Comment)
            .attach_with(|| format!("Failed to comment on {}#{}", item.repo, item.pr.number))?;

        Ok(Self {
            owner: item.owner.clone(),
            repo: item.repo_name.clone(),
            number: item.pr.number,
            head: head.to_owned(),
            comment_id: comment.node_id,
        })
    }

    async fn watch(
        self,
        octocrab: &octocrab::Octocrab,
        permits: &Semaphore,
        rows: Option<&PrStatusRows>,
    ) -> Result<(), Report<AppError>> {
        let repo = format!("{}/{}", self.owner, self.repo);
        let number = self.number;
        let waiting = "Waiting for a new commit or Dependabot reply (Ctrl+C to stop)";
        if let Some(rows) = rows {
            rows.update(&repo, number, waiting);
        } else {
            println!("  {repo}#{number}: {waiting}");
        }

        let result = tokio::select! {
            result = self.wait(octocrab, permits) => result.map(Some),
            result = tokio::signal::ctrl_c() => result.change_context(AppError::Interactive).map(|()| None),
        };
        let message = match &result {
            Ok(Some(Outcome::Updated(sha))) => {
                format!("✓ New commit {sha}. Review it before merging.")
            }
            Ok(Some(Outcome::Declined(body))) => format!(
                "Dependabot: {}",
                body.split_whitespace().collect::<Vec<_>>().join(" ")
            ),
            Ok(Some(Outcome::Closed)) => "PR closed".to_owned(),
            Ok(None) => "Stopped waiting for Dependabot".to_owned(),
            Err(_) => "Failed to check for a Dependabot update".to_owned(),
        };

        if let Some(rows) = rows {
            rows.complete(&repo, number, &message);
        } else {
            println!("  {repo}#{number}: {message}");
        }

        result
            .map(|_| ())
            .attach_with(|| format!("Checking {repo}#{number} for a Dependabot update"))
    }

    async fn wait(
        &self,
        octocrab: &octocrab::Octocrab,
        permits: &Semaphore,
    ) -> Result<Outcome, Report<AppError>> {
        let mut delay = Duration::from_secs(2);
        loop {
            let result = {
                let _permit = permits
                    .acquire()
                    .await
                    .change_context(AppError::GitHubApi)?;
                tokio::time::timeout(Duration::from_secs(30), self.poll(octocrab)).await
            };

            match result {
                Ok(Ok(Some(outcome))) => return Ok(outcome),
                Ok(Err(error)) if !retryable_poll_error(&error) => return Err(error),
                _ => {}
            }

            tokio::time::sleep(delay).await;
            delay = (delay * 2).min(Duration::from_secs(15));
        }
    }

    async fn poll(
        &self,
        octocrab: &octocrab::Octocrab,
    ) -> Result<Option<Outcome>, Report<AppError>> {
        #[derive(Serialize)]
        struct Query<'a> {
            query: &'static str,
            variables: Variables<'a>,
        }

        #[derive(Serialize)]
        struct Variables<'a> {
            owner: &'a str,
            repo: &'a str,
            number: u64,
        }

        #[derive(Deserialize)]
        struct Data {
            repository: Repository,
        }

        #[derive(Deserialize)]
        struct Repository {
            #[serde(rename = "pullRequest")]
            pull_request: Snapshot,
        }

        let data: Data = octocrab
            .graphql(&Query {
                query: r#"
                query DependabotUpdate($owner: String!, $repo: String!, $number: Int!) {
                  repository(owner: $owner, name: $repo) {
                    pullRequest(number: $number) {
                      headRefOid
                      closed
                      comments(last: 100) {
                        nodes { id author { login } bodyText }
                      }
                    }
                  }
                }
            "#,
                variables: Variables {
                    owner: &self.owner,
                    repo: &self.repo,
                    number: self.number,
                },
            })
            .await
            .change_context(AppError::GitHubApi)?;

        Ok(data
            .repository
            .pull_request
            .outcome(&self.head, &self.comment_id))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Snapshot {
    head_ref_oid: String,
    closed: bool,
    comments: Comments,
}

#[derive(Deserialize)]
struct Comments {
    nodes: Vec<Comment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Comment {
    id: String,
    author: Option<Author>,
    body_text: String,
}

#[derive(Deserialize)]
struct Author {
    login: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Outcome {
    Updated(String),
    Declined(String),
    Closed,
}

impl Snapshot {
    fn outcome(self, head: &str, comment_id: &str) -> Option<Outcome> {
        if self.head_ref_oid != head {
            return Some(Outcome::Updated(self.head_ref_oid));
        }

        // A previous request on this PR may already have a refusal.
        let mut comments = self.comments.nodes.into_iter();
        if comments.any(|comment| comment.id == comment_id) {
            for comment in comments {
                if matches!(
                    comment.author.as_ref().map(|author| author.login.as_str()),
                    Some("dependabot" | "dependabot[bot]")
                ) && cannot_update(&comment.body_text)
                {
                    return Some(Outcome::Declined(comment.body_text));
                }
            }
        }

        self.closed.then_some(Outcome::Closed)
    }
}

fn cannot_update(body: &str) -> bool {
    let text = body.to_ascii_lowercase().replace('’', "'");

    if text.contains("already up to date") || text.contains("already up-to-date") {
        return true;
    }

    let refers_to_update = [
        "rebase",
        "recreate",
        "update",
        "conflict",
        "this pr",
        "this pull request",
    ]
    .iter()
    .any(|phrase| text.contains(phrase));

    refers_to_update
        && [
            "can't",
            "cannot",
            "couldn't",
            "could not",
            "unable to",
            "failed to",
            "wasn't able to",
            "won't",
            "not able to",
            "don't have permission",
            "has been edited",
            "no longer possible",
        ]
        .iter()
        .any(|phrase| text.contains(phrase))
}

pub(super) async fn monitor_updates(
    octocrab: &octocrab::Octocrab,
    receiver: mpsc::UnboundedReceiver<PendingUpdate>,
    rows: Option<&PrStatusRows>,
) -> Result<(), Report<AppError>> {
    let permits = &Semaphore::new(5);
    let updates = stream::unfold(receiver, async |mut receiver| {
        receiver.recv().await.map(|item| (item, receiver))
    });

    // Limit requests in flight, not the number of PRs waiting between polls.
    let watches = updates
        .map(|update| update.watch(octocrab, permits, rows))
        .buffer_unordered(usize::MAX);
    tokio::pin!(watches);

    let mut result = Ok(());
    while let Some(outcome) = watches.next().await {
        result = result.and(outcome);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::process::test_support::*;

    #[tokio::test]
    async fn waits_for_a_new_dependabot_refusal() {
        let comments = r#"{"id":"old","author":{"login":"dependabot"},"bodyText":"I can't rebase this PR."},
            {"id":"comment","author":{"login":"tester"},"bodyText":"@dependabot rebase"},
            {"id":"other","author":{"login":"tester"},"bodyText":"I can't rebase this PR."},
            {"id":"ack","author":{"login":"dependabot"},"bodyText":"I'll rebase this PR now."}"#;
        let refusal = "Sorry, I couldn’t update this pull request.";
        let snapshot = |nodes: &str| {
            format!(
                r#"{{"data":{{"repository":{{"pullRequest":{{"headRefOid":"head","closed":false,"comments":{{"nodes":[{nodes}]}}}}}}}}}}"#
            )
        };

        let (octocrab, server) = rebase_test_client(vec![
            (201, POSTED_COMMENT.to_owned()),
            (200, snapshot(comments)),
            (200, snapshot(&format!(r#"{comments},{{"id":"new","author":{{"login":"dependabot"}},"bodyText":"{refusal}"}}"#))),
        ]).await;
        let update = PendingUpdate::post(&octocrab, &merge_info(), "head", "@dependabot rebase")
            .await
            .expect("post request");

        assert_eq!(update.poll(&octocrab).await.expect("first poll"), None);
        assert_eq!(
            update.poll(&octocrab).await.expect("second poll"),
            Some(Outcome::Declined(refusal.to_owned()))
        );
        assert_eq!(server.await.expect("test server").len(), 3);
    }

    #[test]
    fn recognizes_update_failures_and_no_changes() {
        for message in [
            "I can't rebase this PR because of conflicts.",
            "Dependabot was unable to recreate this pull request.",
            "Looks like this PR is already up to date.",
        ] {
            assert!(cannot_update(message), "{message}");
        }

        assert!(!cannot_update("I couldn't find the release notes."));
    }
}
