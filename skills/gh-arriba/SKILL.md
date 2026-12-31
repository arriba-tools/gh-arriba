---
name: gh-arriba
description: Wait on CI, work review threads and pending reviews, read failure logs, rebase with signatures, release, and handle Dependabot with the gh arriba extension. Use for any GitHub pull request, workflow run, or release task.
---

# gh-arriba

`gh arriba` is a `gh` extension for what `gh` lacks or gets wrong: waiting on CI, review threads,
pending reviews, failure logs, signed rebases, releases, and Dependabot. This guide is written for
AI agents and describes the version that printed it.

## Conventions

- A `PR` argument is a number, URL, `owner/repo#N`, or branch. It defaults to the PR for the
  current branch.
- `-R owner/repo` targets another repository.
- `--json` works on every command. A wait then prints its progress on stderr, and stdout holds one
  JSON document.
- Nothing waits on a prompt. Without a terminal a confirmation fails until you pass `--yes`, and a
  command that would ask you to pick fails until you name the choice, as in
  `dependabot merge --all-ready` or `dependabot rebase --all`.
- A reply or comment body is an argument, or stdin when the argument is `-` or left out.
- `pr apply`, `pr retry`, `release`, `worktree prune`, `branch prune`, `inbox clean`,
  `run artifacts --prune`, and `run caches --prune` take `--dry-run`. Run it first.
- Auth is the token from `gh auth token`, or else `GH_TOKEN` or `GITHUB_TOKEN`. `GH_HOST` targets
  GitHub Enterprise Server.

## Waiting

Never `sleep` and check again, and never write an `until ... sleep ... done` loop around `gh`. Each
poll is a turn that sends your whole context again. These commands block until the thing happens,
print progress as it comes, and return the moment it is done.

| Waiting for | Command |
|-------------|---------|
| CI on a PR after a push | `git push && gh arriba pr checks --sha HEAD --wait --fail-fast` |
| CI on several PRs | `gh arriba pr checks 12 15 owner/repo#7 --wait` |
| The runs of a commit with no PR | `git push && gh arriba run watch` |
| One job of those runs | `gh arriba run watch --job "Export Check"` |
| A workflow you dispatch | `gh arriba run dispatch build.yml --ref main --watch` |
| A release | `gh arriba release --bump minor --yes --watch` |
| A PR to be merged, closed, or reviewed | `gh arriba pr wait 42` |
| A new comment on an issue or PR | `gh arriba issue watch 42` |
| An open issue with a label | `gh arriba issue watch --label ready` |
| Files landing on a branch | `gh arriba repo watch --path queue/` |

Every wait ends with one of these exit statuses:

| Status | Meaning | Next step |
|--------|---------|-----------|
| 0 | Checks passed, runs succeeded, or the watch printed what arrived | Go on |
| 1 | A check or job failed, or the command itself failed | `gh arriba pr failures` |
| 2 | Bad arguments | Fix the command |
| 3 | The timeout passed first | Wait again, without dispatching again |
| 4 | GitHub stayed out of reach, from `issue watch`, `repo watch`, and `pr wait` | Run it again later |
| 5 | The PR was merged or closed while `pr checks` waited on it | Read the PR; nothing is left to wait for |

- `pr checks` without `--wait` reports once and exits 0 while checks are still pending, so it is
  not a wait.
- After status 3, run `pr checks`, `pr wait`, `run watch`, `issue watch`, or `repo watch` again as
  it was. Never run `run dispatch --watch` or `release --watch` again, since that starts a second
  run or a second release. The first run is still going, so wait for it with `gh arriba run watch`
  and the run URL the command printed.
- A failed check or job exits 1 even when the timeout passes with others still going.
- `--sha HEAD` first waits for GitHub to see the push, so the checks are the new commit's. It
  replaces the sleep after `git push`, and takes a single PR.
- `--fail-fast` returns at the first failed check instead of waiting for the rest.
- `pr checks --wait` stops waiting on a PR that is merged or closed while it waits, printing
  `#N merged` or `#N closed`, so a merge made while you wait ends the wait at the next poll. A PR
  already merged when the wait starts is waited on until its checks finish.
- `--timeout` is in minutes: 30 for `pr checks`, 60 for `run watch` and `run dispatch --watch`,
  110 for `issue watch`, `repo watch`, and `pr wait`. `release --watch` waits 60 and takes no
  `--timeout`.
  `--interval` is the seconds between polls.
- When your shell tool stops a command before its timeout, run the wait as a background task and
  go on when it exits, or pass a `--timeout` under the limit and run it again on status 3.
- `pr wait` ends when the PR is merged or closed or someone else submits a review, and
  `--for merged,closed,review` picks some of those. A PR already merged or closed ends it at once,
  and a review counts only when it arrives during the wait. After CI passes, it is how to wait for
  the user to merge.
- `issue watch` reads the conversation comments of an issue or PR. Inline review comments are in
  `pr threads`.
- `issue watch` and `repo watch` take `--match` and `--not-match` regexes. With `--state KEY` they
  remember what you acknowledged: printing does not acknowledge, so once you have handled the
  output, run the watch again with the `--ack` it printed.
- `--notify` on `pr checks`, `run watch`, and `run dispatch` shows a desktop notification when the
  wait ends, for when the user wants to be told.

## Checks and Failures

`gh run rerun` takes one run at a time, and `gh run view --log` is unreliable for large logs.

```bash
gh arriba pr checks 123                         # state, mergeability, reviews, and checks, once
gh arriba pr failures 123                       # failed steps with their error lines
gh arriba pr failures 123 --job windows --grep 'error C\d+'
gh arriba pr retry 123                          # reruns failed and cancelled checks
gh arriba pr retry 123 --job ubuntu             # only failed jobs whose names contain ubuntu
gh arriba pr retry --mine                       # every open PR you authored
```

`pr failures` saves each full log and reads the saved copy next time. `-o DIR` chooses where, and
`--refresh` downloads again.

## Review Threads

`gh` has no command to list, reply to, or resolve review threads.

```bash
gh arriba pr threads 123 --json                 # unresolved threads with their IDs
gh arriba pr threads --bots --review-bodies     # CodeRabbit findings in review bodies too
gh arriba pr threads --humans --since-last-review
gh arriba pr reply 2468013579 "Fixed in abc123." --resolve
gh arriba pr resolve PRRT_kwDO... 2468013580    # thread or comment IDs, --undo to reopen
gh arriba pr apply --dry-run                    # reviewers' suggestion blocks as edits
gh arriba pr dump 123 -o /tmp/pr-123.txt        # whole discussion as grep-friendly text
gh arriba pr dump 123 --artifacts               # include Markdown reports and links to HTML reports
```

Check each artifact's commit before relying on it. Only `head` matches the current PR head.

`pr threads` also takes `--author LOGIN` and `--resolved`. It marks a thread `(outdated)`, or
`"outdated": true` in JSON, when the commented lines have changed since. `pr comment show` and
`pr comment edit` take a comment's URL or ID, and edit replaces the body of one you posted.

`--review-bodies` adds the CodeRabbit findings that have no thread, under `findings` in JSON. There
is nothing to reply to or resolve, so each stays listed after it is fixed. An `architecture` finding
is about the whole change, and its `path` and `line` are null. If a warning on stderr says some
findings couldn't be read, open the review it links to, since the count is then too low.

## Pending Reviews

GitHub allows one pending review per user, so these add to it rather than starting another.

```bash
gh arriba pr review lines 123                   # line ranges that accept inline comments
gh arriba pr review add 123 src/main.rs:42-48 - <<'MD'
1. This leaks the handle when `open` fails.
MD
gh arriba pr review show 123
gh arriba pr review submit 123 --event comment --body "A few issues, numbered inline."
gh arriba pr review discard 123
```

`--event` is `comment`, `approve`, or `request-changes`. `--side left` puts the comment on the base
side of the diff.

## Rebasing

`gh pr update-branch --rebase` rebases server-side, so the commits lose their signatures.
`pr rebase` rebases locally with your signing key and pushes with a lease.

```bash
gh arriba pr rebase 123 --check                 # conflicting files, without rebasing
gh arriba pr rebase 123
gh arriba pr rebase 123 --remote                # server-side, unsigned
```

It comments "Rebased." on the PR unless `--no-comment` is passed.

## Reviewers and Labels

`gh pr edit --add-reviewer` can fail with cryptic empty-string errors. `pr reviewers` calls the REST
endpoint instead.

```bash
gh arriba pr reviewers 123                      # suggests top contributors
gh arriba pr reviewers 123 --add octocat
gh arriba pr labels 123 --suggest               # ranks the repo's labels against the PR
gh arriba pr labels 123 --add bug --remove triage
```

`--add` and `--remove` match a label loosely, so a close name is enough.

## Workflow Runs

```bash
gh arriba run logs 1234567890 --failed -o /tmp/logs --errors
gh arriba run logs 1234567890 --job windows --grep 'LNK\d+'
gh arriba run artifacts --pr 123 --download -D /tmp/out
gh arriba run stats --limit 100                 # pass rate, flaky re-runs, and run time per job
gh arriba run caches                            # Actions cache usage by ref and key
```

`run logs` takes a run ID, job ID, or Actions URL, and prints the path of each saved log. Search
the saved files rather than printing a whole log.

## Releases

`release` dispatches the repo's release workflow with the next version.

```bash
gh arriba release --dry-run --json              # previous tag, next version, workflow inputs
gh arriba release --version 1.4.0 --yes --watch
gh arriba release --bump minor --yes
```

`-f KEY=VALUE` sets another workflow input, and `-w` dispatches a workflow other than the release one.

## Dependabot

```bash
gh arriba dependabot list                       # ready, needs rebase, and blocked, with lock-step sets
gh arriba dependabot merge --all-ready
gh arriba dependabot merge 41 42 --method squash
gh arriba dependabot rebase --all               # comments @dependabot rebase on each PR
gh arriba dependabot alerts
gh arriba dependabot dismiss 42 --reason not_used --comment "Only used in tests."
```

`--auto` enables auto-merge, and requests a rebase where a PR conflicts. `--reason` is `fix_started`, `inaccurate`,
`no_bandwidth`, `not_used`, or `tolerable_risk`.

## Skills

This guide is the skill `gh-arriba`. Longer procedures are skills of their own, so read one only
when the user asks for that task.

| Task | Command |
|------|---------|
| Review and merge Dependabot PRs with the user | `gh arriba --skill show dependabot-merge` |
| Triage Dependabot security alerts with the user | `gh arriba --skill show dependabot-triage` |
| List the bundled skills | `gh arriba --skill list` |
| Write a skill as a tar stream, for a skill installer | `gh arriba --skill export gh-arriba` |

## Uploads

```bash
img=$(gh arriba upload './login.png#The login error')
gh arriba pr reply 2468013579 "Fixed, it now renders like this. $img"
```

`upload` prints the markdown that shows each image. It needs write access to the repository, and an
upload cannot be undone.

An image stored against a private repository shows only to readers of that repository, so it renders
broken in a gist. For a gist, push the image into the gist with `--gist` and embed the URL it prints.
It takes only your own gists, and replaces a file of the same name:

```bash
img=$(gh arriba upload --gist https://gist.github.com/me/0123abcd './graph.svg#Throughput')
```

A gist also takes files that are not images, such as a zip or a log, and prints a link to each.

Add `--check-public` when the markdown goes where signed-out readers see it. It fails, after printing
the markdown, when a URL does not open without signing in.

## Other Commands

| Command | Description |
|---------|-------------|
| `gh arriba worktree list` | Worktrees with their PR, its state and checks, and unpushed work |
| `gh arriba worktree add 123` | Check one of your PRs out into a new worktree |
| `gh arriba worktree prune --dry-run` | Worktrees of your merged or closed PRs that prune would remove |
| `gh arriba worktree prune --merged --dry-run` | The same, with worktrees that have no PR but whose changes are all in the default branch |
| `gh arriba branch prune --dry-run` | Local branches of your merged or closed PRs that prune would delete |
| `gh arriba branch prune --remote --dry-run` | The same, with the branches on GitHub |
| `gh arriba branch prune --merged --dry-run` | The same, with branches that have no PR but whose changes are all in the default branch |
| `gh arriba runners --queued` | Self-hosted runners, what they run, and the jobs waiting, `--org` for an organization |
| `gh arriba inbox clean --dry-run` | Notifications whose PR or issue merged or closed, which clean would mark done |
| `gh arriba notify "tests done"` | Show the user a desktop notification |

`notify watch` runs until stopped and only raises desktop notifications, so it is not a wait.

Run `gh arriba <command> --help` for every option.
