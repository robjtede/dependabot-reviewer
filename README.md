# dependabot-reviewer

Review each Dependabot update once, then approve and merge it across repositories.

![Three pull requests across two repositories need just one review. Both Tokio updates target 1.50.0, and the Serde update was already reviewed.](docs/review.svg)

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

1. **Start the reviewer.** Open a terminal and run these commands. First run setup will begin before prompting for repository selection.

   ```sh
   dependabot-reviewer
   ```

2. **Choose how to authenticate.** The reviewer runs `gh auth status`. If your login is valid, you’ll see a confirmation. The reviewer then asks whether to use GitHub CLI now and on future runs.

   - Choose **Yes** to use GitHub CLI. The reviewer saves your preference when you confirm your organizations. It never saves your token.
   - Choose **No** to use the `GITHUB_TOKEN` environment variable. Read the authentication requirements and type `OK` to acknowledge them. If you haven’t set `GITHUB_TOKEN`, the reviewer exits without saving anything. You can still preview public repositories with `--dry-run`.

   To use GitHub CLI just this once, run `dependabot-reviewer --use-gh-auth-token`. To change your preference later, see [Settings](#settings).

3. **Choose organizations to track.** Press Space to select each organization. If one is missing, select **Enter other organization names**. Press Enter to confirm. If prompted, type the names separated by commas.

4. **Choose repositories to review.** The reviewer saves your organizations and lists repositories with open Dependabot pull requests. Press Space to select repositories, then Enter to continue.

### Preview one repository

Replace `owner/repository` with the repository name, including its owner. If you use `GITHUB_TOKEN`, omit `--use-gh-auth-token`. This command skips setup and shows what the reviewer would do without changing any pull requests.

```sh
dependabot-reviewer --use-gh-auth-token --repo owner/repository --action approve-merge --dry-run
```

To search an entire organization for one run, replace `--repo owner/repository` with `--org owner`. Repeat `--org` to search more organizations.

## Review updates

**Open Unreviewed in Browser** skips versions you’ve already approved. When several pull requests update the same package to the same version, it opens the one with the oldest starting version.

**Approve + Merge** applies to all eligible pull requests in the selected repositories, including those you didn’t open. Use `--dry-run` to preview the action.

The reviewer skips pull requests with failing checks by default and can enable auto-merge while checks are pending. If GitHub can’t report the results, approval stays blocked even with `--allow-non-passing-ci`.

Check the summary to see which pull requests merged. Ctrl+C stops waiting, but GitHub can still process requests you’ve submitted.

## Settings

| Option                            | Effect                                                                        |
| --------------------------------- | ----------------------------------------------------------------------------- |
| `--use-gh-auth-token=always`      | Use GitHub CLI by default.                                                    |
| `--use-gh-auth-token=never`       | Use `GITHUB_TOKEN` and skip the GitHub CLI prompt.                            |
| `--org owner --save-default-orgs` | Replace your saved organizations. Repeat `--org` to save more than one.       |
| `--edit-config`                   | Open the settings file in `$EDITOR`, or print its path if `$EDITOR` is unset. |

These options exit without starting a review. For a one-time override, use `--use-gh-auth-token` or `--use-gh-auth-token=once`.

Use a temporary file to try setup without changing your settings or review history.

```sh
DEPENDABOT_REVIEWER_CONFIG="$(mktemp -d)/state.toml" dependabot-reviewer --dry-run
```

## License

Choose either the [Apache License 2.0](LICENSE-APACHE) or the [MIT License](LICENSE-MIT).
