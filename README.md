# dependabot-reviewer

Review a dependency update once across GitHub repositories. Choose which repositories to include, open the unreviewed changes, then approve and merge from the same list.

## Install

Install a prebuilt binary with [`cargo-binstall`](https://github.com/cargo-bins/cargo-binstall):

```sh
cargo binstall dependabot-reviewer
```

Install from the [x52dev Homebrew tap](https://github.com/x52dev/homebrew-tap).

```sh
brew install x52dev/tap/dependabot-reviewer
```

Or build and install from source:

```sh
cargo install dependabot-reviewer
```

## First run

Authenticate with GitHub CLI and preview one repository.

```sh
gh auth login
dependabot-reviewer --use-gh-auth-token --repo owner/repository --action approve-merge --dry-run
```

For an interactive review, run `dependabot-reviewer --org owner`. Repeat `--org` to include more organizations. Press Space to select repositories and Enter to continue. You can also set `GITHUB_TOKEN`.

## Review updates

1. **Open Unreviewed in Browser** opens one PR per dependency, ecosystem and target version. If several PRs update the same package to the same version, the one with the oldest starting version opens. PRs without a recognizable update open separately.
2. **Approve + Merge** acts on the selected PRs, including previously reviewed updates. If you open tabs at the approval prompt, press Enter after review to start approval and merging, or press `n` to stop without submitting approvals. The tool checks the listed commit before approval and uses that commit for the merge request. If the commit changed, refresh and review it again.
3. **Refresh PR State** reloads the list. Use it to check the latest CI results.

The review history remembers the highest approved version of each dependency in each ecosystem. This controls which tabs open. It does not authorize a merge.

### CI and merge queues

The default action skips failing CI. Pending PRs can use auto-merge where available. The separate override (`--allow-non-passing-ci`) lets you try pending or failing PRs after manual review. Repositories with no checks are eligible. If GitHub cannot return the check results, approval is blocked even with the override.

The tool watches queued PRs and reports the merge result. Press Ctrl+C to stop waiting and skip outstanding submissions. GitHub can still process submitted requests. If a direct merge cannot be confirmed, check the PR before trying again.

If a PR needs a new review, a rebase, or another manual action, the tool prints the reason and lists the PR at the end of the run. A blocked PR alone does not cause a nonzero exit status. Check the output to see which PRs merged.

Interactive runs offer to mark notifications as done only for confirmed merges. Press Enter to mark them as done or `n` to leave them unchanged. Dry runs and non-interactive runs leave notifications alone.

### Other actions

**Rebase** lets you select all PRs, failing PRs, repositories or individual PRs. **Recreate** asks Dependabot to rebuild the PRs. Use `--confirm` to approve each comment.

After posting either command, the tool watches the PR for a new commit or a reply from Dependabot that it cannot update the PR. This also applies when you request a rebase after a blocked merge. Press Ctrl+C to stop waiting. Review the new commit before you approve and merge it.

**Close** closes the selected PRs. Preview any action with `--dry-run`. See `--help` for the command-line options.

## Settings

Save the default organizations with `dependabot-reviewer --org owner --save-default-orgs`. Run `dependabot-reviewer` to use them.

`dependabot-reviewer --edit-config` opens `state.toml` with `$EDITOR` and creates it if needed. If `EDITOR` is unset, the command prints the path without creating the file. No GitHub login is needed.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
