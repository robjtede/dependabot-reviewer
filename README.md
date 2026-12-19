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

1. **Start the reviewer.** Open a terminal and run these commands. Skip `gh auth login` if you already signed in or set `GITHUB_TOKEN`.

   ```sh
   gh auth login
   dependabot-reviewer
   ```

2. **Choose how to sign in.** If GitHub CLI confirms that you’re signed in, the reviewer asks whether to use it now and on future runs.

   - **Yes** uses GitHub CLI. The reviewer saves your preference when you confirm your organizations. It never saves your token.
   - **No** uses `GITHUB_TOKEN`. If you haven’t set it, the reviewer exits without saving anything. To use GitHub CLI just this once, run `dependabot-reviewer --use-gh-auth-token`.

   You can change your preference later. See [Settings](#settings).

3. **Choose organizations to track.** Press Space to select each organization. If one is missing, select **Enter other organization names**. Press Enter to confirm. If prompted, type the names separated by commas.

4. **Choose repositories to review.** The reviewer saves your organizations and lists repositories with open Dependabot pull requests. Press Space to select repositories, then Enter to continue.

### Preview one repository

Replace `owner/repository` with the repository name, including its owner. This command skips setup and previews which pull requests the reviewer would approve and merge. It makes no changes to pull requests.

```sh
dependabot-reviewer --use-gh-auth-token --repo owner/repository --action approve-merge --dry-run
```

To search an entire organization for one run, replace `--repo owner/repository` with `--org owner`. Repeat `--org` to search more organizations.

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

Set `DEPENDABOT_REVIEWER_CONFIG` to the file path for settings and review history. To try setup without changing your usual file, run the following command in a terminal. The dry run saves your choices in the temporary file and makes no changes to pull requests.

```sh
DEPENDABOT_REVIEWER_CONFIG="$(mktemp -d)/state.toml" dependabot-reviewer --dry-run
```

Choose when to use GitHub CLI for authentication.

- `--use-gh-auth-token` or `--use-gh-auth-token=once` uses GitHub CLI for this run only.
- `--use-gh-auth-token=always` saves `use_gh_auth_token = true` under `[settings]` and exits. Future runs use GitHub CLI, including runs with `--org` or `--repo`.
- `--use-gh-auth-token=never` saves `use_gh_auth_token = false` and exits. Future runs use `GITHUB_TOKEN` and skip the GitHub CLI prompt. You can still override this choice for one run.

Save the default organizations with `dependabot-reviewer --org owner --save-default-orgs`. Run `dependabot-reviewer` to use them.

`dependabot-reviewer --edit-config` opens `state.toml` with `$EDITOR` and creates it if needed. If `EDITOR` is unset, the command prints the path without creating the file. No GitHub login is needed.

## License

Licensed under either of:

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE))
- MIT license ([LICENSE-MIT](LICENSE-MIT))

at your option.
