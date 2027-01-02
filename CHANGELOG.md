# Changelog

All notable changes to this project will be documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.0.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

## [0.2.1](https://github.com/robjtede/dependabot-reviewer/compare/v0.2.0...v0.2.1) - 2027-01-02

### Added

- improve Dependabot review workflows

### Other

- *(deps)* bump tokio from 1.54.2 to 1.55.0
- Merge pull request #141 from robjtede/dependabot/cargo/impl-more-0.3.12
- *(deps)* bump tokio from 1.54.1 to 1.54.2
- *(deps)* bump impl-more from 0.3.11 to 0.3.12

## [0.2.0](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.14...v0.2.0) - 2026-12-19

### Added

- improve authentication setup guidance
- add interactive setup and saved GitHub auth preferences
- track Dependabot rebase and recreate requests

### Other

- clarify how Dependabot updates are reviewed
- add Homebrew tap installation instructions

## [0.1.14](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.13...v0.1.14) - 2026-12-19

### Added

- default to yes for post-review merging and notification cleanup
- report blocked PRs without failing the batch
- streamline dependency update reviews
- open the widest duplicate dependency update

### Fixed

- parse Cargo requirement update titles
- retry stalled merge status requests

### Other

- Merge pull request #137 from robjtede/dependabot/cargo/console-0.16.8
- *(deps)* bump dialoguer from 0.12.0 to 0.12.1
- *(deps)* bump console from 0.16.6 to 0.16.8
- Merge pull request #135 from robjtede/dependabot/cargo/http-1.6.0
- *(deps)* bump impl-more from 0.3.10 to 0.3.11
- *(deps)* bump http from 1.5.0 to 1.6.0
- *(deps)* bump toml from 1.2.1+spec-1.1.0 to 1.2.3+spec-1.1.0
- Merge pull request #121 from robjtede/dependabot/cargo/toml-1.2.1spec-1.1.0
- *(deps)* bump futures-buffered from 0.2.13 to 0.2.14
- *(deps)* bump toml from 1.2.0+spec-1.1.0 to 1.2.1+spec-1.1.0
- Merge pull request #115 from robjtede/dependabot/cargo/octocrab-0.54.9
- *(deps)* bump toml from 1.1.8+spec-1.1.0 to 1.2.0+spec-1.1.0
- *(deps)* bump octocrab from 0.54.6 to 0.54.9
- *(deps)* bump octocrab from 0.54.5 to 0.54.6

## [0.1.13](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.12...v0.1.13) - 2026-11-02

### Other

- _(deps)_ update locked Rust dependencies

## [0.1.12](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.11...v0.1.12) - 2026-11-02

### Added

- refine interactive rebase scope choices
- select pull requests for interactive rebasing

### Fixed

- clear notifications only for merged pull requests
- retry temporary merge polling errors
- treat successful rebase recovery as non-fatal

### Other

- clarify config file creation behavior
- _(deps)_ bump octocrab from 0.54.4 to 0.54.5
- Merge pull request #96 from robjtede/dependabot/cargo/toml-1.1.8spec-1.1.0
- Merge pull request #97 from robjtede/dependabot/cargo/octocrab-0.54.4
- Merge pull request #98 from robjtede/dependabot/cargo/impl-more-0.3.10
- _(deps)_ bump impl-more from 0.3.8 to 0.3.10
- _(deps)_ bump octocrab from 0.54.2 to 0.54.4
- _(deps)_ bump toml from 1.1.6+spec-1.1.0 to 1.1.8+spec-1.1.0

## [0.1.11](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.10...v0.1.11) - 2026-10-23

### Fixed

- allow Actions updates with actions.lock
- offer rebases for outdated pull request branches

### Other

- Merge pull request #94 from robjtede/dependabot/cargo/tempfile-3.27.0
- split pull request processing into modules

## [0.1.10](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.9...v0.1.10) - 2026-10-02

### Added

- offer to clear notifications for processed PRs ([#88](https://github.com/robjtede/dependabot-reviewer/pull/88))
- add configuration editor option ([#89](https://github.com/robjtede/dependabot-reviewer/pull/89))

## [0.1.9](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.8...v0.1.9) - 2026-10-02

### Added

- wait for GitHub async merge results ([#86](https://github.com/robjtede/dependabot-reviewer/pull/86))

### Fixed

- mark actions.lock PRs as unmergeable
- skip Actions approvals and merges when actions.lock exists

### Other

- _(deps)_ bump console from 0.16.4 to 0.16.6
- Merge pull request #71 from robjtede/dependabot/cargo/toml-1.1.6spec-1.1.0
- Merge pull request #72 from robjtede/dependabot/cargo/camino-1.2.6
- Merge pull request #73 from robjtede/dependabot/cargo/impl-more-0.3.8
- Merge pull request #74 from robjtede/dependabot/cargo/octocrab-0.54.2
- _(deps)_ bump clap from 4.6.6 to 4.6.7

## [0.1.8](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.7...v0.1.8) - 2026-09-17

### Fixed

- show keyboard controls when selecting repositories

## [0.1.7](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.6...v0.1.7) - 2026-09-17

### Added

- offer Dependabot rebase after conflicted merges

### Fixed

- explain PR discovery failures and rate limit retry times
- continue processing PRs after approval or merge failures
- hide non-passing CI action when all checks pass

## [0.1.6](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.5...v0.1.6) - 2026-09-17

### Added

- add distinct merge action for non-passing CI

### Other

- _(deps)_ bump impl-more from 0.3.5 to 0.3.7 ([#66](https://github.com/robjtede/dependabot-reviewer/pull/66))

## [0.1.5](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.4...v0.1.5) - 2026-09-10

### Fixed

- stop progress rows when processing fails

### Other

- _(deps)_ bump toml from 1.1.4+spec-1.1.0 to 1.1.5+spec-1.1.0

## [0.1.4](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.3...v0.1.4) - 2026-08-18

### Added

- Option to close PRs.

## [0.1.3](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.2...v0.1.3) - 2026-08-03

No significant changes since `0.1.2`.

## [0.1.2](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.1...v0.1.2) - 2026-08-03

### Added

- Show the current action for each pull request while processing it. ([#37](https://github.com/robjtede/dependabot-reviewer/pull/37))

## [0.1.1](https://github.com/robjtede/dependabot-reviewer/compare/v0.1.0...v0.1.1) - 2026-08-01

### Added

- Guide first-time setup with GitHub CLI authentication, one-off repository runs, and saved default organizations.
- Document prebuilt-binary installation with cargo-binstall.

## [0.1.0](https://github.com/robjtede/dependabot-reviewer/compare/v0.0.0...v0.1.0) - 2026-08-01

### Added

- Review Dependabot pull requests across GitHub organizations.
- Open unreviewed pull requests in a browser.
- Approve and merge updates, including auto-merge and merge queues.
- Request that Dependabot rebases or recreates updates.
- Support interactive selection, saved default organizations, dry runs, and `gh` authentication.
