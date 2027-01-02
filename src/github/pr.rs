use semver::Version;

use crate::github::CiStatus;

/// Dependabot also uses short versions such as `v4` and `0.17`.
pub(crate) fn version(raw: &str) -> Option<Version> {
    let raw = raw.trim().trim_start_matches('v');
    let suffix = match raw.matches('.').count() {
        0 => ".0.0",
        1 => ".0",
        _ => return Version::parse(raw).ok(),
    };

    Version::parse(&format!("{raw}{suffix}")).ok()
}

#[derive(Debug, Clone)]
pub struct DepUpdate {
    pub dep_type: String,
    pub dep_name: String,
    pub from_version: String,
    pub to_version: String,
}

#[derive(Debug, Clone)]
pub struct PrInfo {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub api_url: String,
    pub head_sha: String,
    pub base_ref_name: String,
    pub status: ReviewStatus,
    pub dep_update: Option<DepUpdate>,
}

#[derive(Debug, Clone, serde::Deserialize)]
pub(crate) struct QueueEntry {
    pub position: u64,
    pub state: String,
}

impl std::fmt::Display for QueueEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = match self.state.as_str() {
            "AWAITING_CHECKS" => "waiting for queue CI to pass",
            "LOCKED" => "locked",
            "MERGEABLE" => "ready to merge",
            "UNMERGEABLE" => "blocked by queue requirements",
            _ => "queued",
        };

        write!(f, "In merge queue (position {}) · {state}", self.position)
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ReviewStatus {
    pub ci: Option<CiStatus>,
    pub has_failures: bool,
    pub queue_entry: Option<QueueEntry>,
    pub auto_merge_enabled: bool,
}

impl ReviewStatus {
    pub(crate) fn allows_approval(&self, include_failing_ci: bool) -> bool {
        self.ci
            .is_some_and(|ci| ci.allows_approval(include_failing_ci))
    }

    pub(crate) fn description(&self) -> String {
        if let Some(entry) = &self.queue_entry {
            return entry.to_string();
        }

        self.ci.map_or_else(
            || "merge status unavailable".to_owned(),
            |ci| ci.to_string(),
        )
    }
}

pub fn parse_dep_update(title: &str, head_ref: &str) -> Option<DepUpdate> {
    let lower = title.to_ascii_lowercase();
    let (subject, versions_part_lower) = lower.split_once(" from ")?;
    let name_after = |prefix: &str, verb: &str| {
        let start = prefix.find(verb)? + verb.len();
        title.get(start..prefix.len())
    };
    let dep_name = subject
        .strip_suffix(" requirement")
        .and_then(|prefix| name_after(prefix, "update "))
        .or_else(|| name_after(subject, "bump "))?
        .trim();

    let versions_part = title.get(subject.len() + " from ".len()..)?;

    let to_index = versions_part_lower.find(" to ")?;
    let from_version = versions_part.get(..to_index)?.trim();
    let to_version_part = versions_part.get(to_index + " to ".len()..)?;
    let to_version_part_lower = versions_part_lower.get(to_index + " to ".len()..)?;
    let to_version = strip_dependabot_location_suffix(to_version_part, to_version_part_lower)
        .trim()
        .to_string();

    if dep_name.is_empty() || from_version.is_empty() || to_version.is_empty() {
        return None;
    }

    let dep_type = infer_dep_type(head_ref)?.to_owned();

    Some(DepUpdate {
        dep_type,
        dep_name: dep_name.to_owned(),
        from_version: from_version.to_owned(),
        to_version,
    })
}

fn infer_dep_type(head_ref: &str) -> Option<&str> {
    let (ecosystem, _) = head_ref.strip_prefix("dependabot/")?.split_once('/')?;

    match ecosystem {
        "" => None,
        "github_actions" => Some("actions"),
        "npm_and_yarn" | "yarn" | "pnpm" => Some("npm"),
        _ => Some(ecosystem),
    }
}

fn strip_dependabot_location_suffix<'a>(to_version: &'a str, to_version_lower: &str) -> &'a str {
    if let Some(path_index) = to_version_lower.find(" in /") {
        to_version.get(..path_index).unwrap_or(to_version)
    } else {
        to_version
    }
}

#[cfg(test)]
mod tests {
    use super::parse_dep_update;

    #[test]
    fn separates_ecosystems_and_leaves_unidentified_updates_for_manual_review() {
        let title = "Bump foo from 1 to 2";
        for ecosystem in ["pip", "bundler", "gomod"] {
            let update = parse_dep_update(title, &format!("dependabot/{ecosystem}/foo-2"))
                .expect("dependency update");
            assert_eq!(update.dep_type, ecosystem);
        }

        assert!(parse_dep_update(title, "other-branch").is_none());
    }

    #[test]
    fn parses_standard_cargo_title() {
        let parsed = parse_dep_update(
            "build(deps): bump tokio from 1.49.0 to 1.50.0",
            "dependabot/cargo/tokio-1.50.0",
        )
        .expect("expected dependency update to parse");

        assert_eq!(parsed.dep_type, "cargo");
        assert_eq!(parsed.dep_name, "tokio");
        assert_eq!(parsed.to_version, "1.50.0");
    }

    #[test]
    fn parses_cargo_requirement_update() {
        let parsed = parse_dep_update(
            "chore(deps): update hashbrown requirement from 0.13 to 0.17",
            "dependabot/cargo/hashbrown-0.17",
        )
        .expect("expected requirement update to parse");

        assert_eq!(parsed.dep_name, "hashbrown");
        assert_eq!(parsed.from_version, "0.13");
        assert_eq!(parsed.to_version, "0.17");
    }

    #[test]
    fn strips_workspace_suffix_from_to_version() {
        let parsed = parse_dep_update(
            "chore(deps): bump quinn-proto from 0.11.9 to 0.11.14 in /examples",
            "dependabot/cargo/quinn-proto-0.11.14",
        )
        .expect("expected dependency update to parse");

        assert_eq!(parsed.dep_type, "cargo");
        assert_eq!(parsed.dep_name, "quinn-proto");
        assert_eq!(parsed.to_version, "0.11.14");
    }

    #[test]
    fn maps_github_actions_to_actions_type() {
        let parsed = parse_dep_update(
            "Bump actions/setup-node from 4 to 5",
            "dependabot/github_actions/actions/setup-node-5",
        )
        .expect("expected dependency update to parse");

        assert_eq!(parsed.dep_type, "actions");
        assert_eq!(parsed.dep_name, "actions/setup-node");
        assert_eq!(parsed.to_version, "5");
    }

    #[test]
    fn maps_npm_and_yarn_to_npm_type() {
        let parsed = parse_dep_update(
            "build(deps): bump vite from 5.4.19 to 5.4.20",
            "dependabot/npm_and_yarn/vite-5.4.20",
        )
        .expect("expected dependency update to parse");

        assert_eq!(parsed.dep_type, "npm");
        assert_eq!(parsed.dep_name, "vite");
        assert_eq!(parsed.to_version, "5.4.20");
    }

    #[test]
    fn returns_none_for_non_bump_titles() {
        let parsed = parse_dep_update(
            "docs: update changelog for release",
            "dependabot/cargo/tokio-1.50.0",
        );

        assert!(parsed.is_none());
    }
}
