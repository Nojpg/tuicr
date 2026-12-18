# GitCode

tuicr reviews GitCode pull requests through the [GitCode CLI](https://gitcode.com/atomgit-cli/cli) (`gc`).

## Setup

Install `gc` and authenticate with GitCode.

```bash
gc auth login
```

tuicr uses the account logged into `gc` and stores no tokens of its own. Only `gitcode.com` is
supported.

## Open a pull request

```bash
tuicr pr                             # the PR for the branch checked out here
tuicr pr 125                         # a PR on this checkout's repository
tuicr pr gitcode.com/owner/repo#125  # a PR on another repository
tuicr pr https://gitcode.com/owner/repo/merge_requests/125
tuicr pr 125 --remote upstream       # a PR on a fork's upstream repository
```

`tuicr` with no arguments opens the review target selector. Its Pull Requests tab lists open PRs
([KEYBINDINGS.md](KEYBINDINGS.md#commit-selection--review-target-selector)).

Outside a checkout, use the full PR URL, `gitcode.com/owner/repo#125` or
`tuicr pr 125 --repo-url https://gitcode.com/owner/repo` ([CLI.md](CLI.md#flags)).
A bare `owner/repo#125` selects GitHub.

## Submit a review

Select all commits in the [inline commit selector](KEYBINDINGS.md#inline-commit-selector).
`:submit` opens a picker with two events.

| Event | Result |
|-------|--------|
| Comment | Posts your inline and review-level comments without changing approval state. |
| Approve | Posts your comments and approves the pull request. |

`:submit comment` and `:submit approve` skip the picker. GitCode posts each comment separately.
If submission stops midway, confirmed comments stay published and tuicr skips them on retry.

Press `c` on a single added or unchanged line to draft an inline comment. The line must appear in
GitCode's diff, even when tuicr can reconstruct a missing patch for display. For file comments,
ranges and deleted lines, choose **Move to summary** to include them in the review body or
**Omit** to keep them local. For a single verified deletion, **Move to summary** includes a link
to the original line at the merge base.

### Approval

You can approve without comments. Check the head SHA and comment counts, then press `y` to
confirm or `n` to cancel. Approval always asks for confirmation, even from the picker.

`gc` cannot bind an approval to a particular commit. tuicr checks the revision and your approval
status before and after voting. It skips the vote if you already approved. If the head changes
during the vote, tuicr can detect the change but cannot undo the approval.

## Existing comments

Unresolved GitCode threads show inline in the diff when all commits are selected.
`:comments all` also shows resolved and outdated threads. Use `:comments hide` to hide all threads
or `:e` to reload the PR after someone edits or deletes a comment.

### Reply to an existing discussion

With all commits selected, move the diff cursor onto the original comment or a reply.
`:reply Looks good` previews a reply to the discussion. To write a longer reply, use `:reply`
and press `Ctrl+s` in the editor (`:w` in Vim mode) to preview it. Press `y` to post or `n` to cancel.

`:resolve` resolves the entire inline thread after confirmation. General PR discussions accept
replies only. Both commands take effect immediately on confirmation and leave local drafts alone.

## Troubleshooting

- **`GitCode CLI gc was not found on PATH`** — install the GitCode CLI and run `gc auth login`.
- **`GitCode CLI flags are unsupported`** — check `gc version` and `gc api --help` in case another
  program named `gc` is on PATH. Use GitCode CLI 0.19.0 or a compatible version.
- **`GitCode login required`** — run `gc auth login`.
- **`GitCode denied access (HTTP 403)`** — check the account shown by `gc auth status`. For a PR
  from a private fork, you may also need read access to that fork.
- **`GitCode could not verify the complete commit range`** — select all commits to return to the
  full PR diff.
- **`GitCode rejected the approval (HTTP 403)`** — check that your account can approve the PR.
  Merge permission alone is insufficient.
- **`GitCode could not confirm the thread update`** — check the discussion on GitCode before
  retrying `:reply` or `:resolve`.
- **`GitCode comment needs reconciliation`** or **`GitCode approval needs reconciliation`** —
  reopen the PR so tuicr can check the result. If it is still uncertain, inspect the PR on
  GitCode. Use `:submit assume-posted` only if you see your comment or approval. If you have
  verified it never went through, use `:submit retry-pending` and submit again. Neither command
  sends a comment or vote on its own.
