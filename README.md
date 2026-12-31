# gh-arriba

[![Build](https://github.com/arriba-tools/gh-arriba/actions/workflows/build.yml/badge.svg)](https://github.com/arriba-tools/gh-arriba/actions/workflows/build.yml)
[![Lint](https://github.com/arriba-tools/gh-arriba/actions/workflows/lint.yml/badge.svg)](https://github.com/arriba-tools/gh-arriba/actions/workflows/lint.yml)
[![codecov](https://codecov.io/gh/arriba-tools/gh-arriba/graph/badge.svg)](https://codecov.io/gh/arriba-tools/gh-arriba)

A GitHub CLI extension for the chores `gh` doesn't cover: review threads, pending reviews,
CI retries, signed rebases, releases, and Dependabot.

```
gh arriba pr threads                                              # unresolved review comments
gh arriba pr failures                                             # why CI failed
git push && gh arriba pr checks --sha HEAD --wait --fail-fast     # push, then wait for CI
```

- [Install](#install)
- [Commands](#commands)
  - Reviews: [pr threads](#pr-threads), [pr reply](#pr-reply), [pr resolve](#pr-resolve),
    [pr comment](#pr-comment), [pr review](#pr-review), [pr apply](#pr-apply), [pr dump](#pr-dump)
  - Pull requests: [pr checks](#pr-checks), [pr wait](#pr-wait), [pr failures](#pr-failures),
    [pr retry](#pr-retry), [pr rebase](#pr-rebase), [pr reviewers](#pr-reviewers),
    [pr labels](#pr-labels), [upload](#upload)
  - Actions: [run logs](#run-logs), [run watch](#run-watch), [run dispatch](#run-dispatch),
    [run artifacts](#run-artifacts), [run caches](#run-caches), [run stats](#run-stats),
    [release](#release), [runners](#runners)
  - Waiting on others: [issue watch](#issue-watch), [repo watch](#repo-watch)
  - Upkeep: [dependabot](#dependabot), [worktree](#worktree), [branch prune](#branch-prune),
    [inbox clean](#inbox-clean)
  - Notifications: [notify](#notify), [notify watch](#notify-watch)
- [Options for every command](#options-for-every-command)
- [Exit status](#exit-status)
- [Authentication](#authentication)
- [Use with Claude](#use-with-claude)
- [Development](#development)

## Install

```
gh extension install arriba-tools/gh-arriba
```

Upgrade with `gh extension upgrade arriba`.

## Commands

| Command | Does |
|---------|------|
| [`pr threads`](#pr-threads) | Lists unresolved review threads |
| [`pr reply`](#pr-reply) | Replies to a review comment |
| [`pr resolve`](#pr-resolve) | Resolves review threads, or reopens them |
| [`pr comment`](#pr-comment) | Shows or edits one comment |
| [`pr review`](#pr-review) | Builds up a review with inline comments, then submits it |
| [`pr apply`](#pr-apply) | Applies reviewers' suggestions to your files |
| [`pr dump`](#pr-dump) | Writes the whole discussion as text |
| [`pr checks`](#pr-checks) | Shows a PR's state and checks, and can wait for them |
| [`pr wait`](#pr-wait) | Waits for a merge, a close, or a review |
| [`pr failures`](#pr-failures) | Shows why checks failed |
| [`pr retry`](#pr-retry) | Reruns failed checks |
| [`pr rebase`](#pr-rebase) | Rebases a PR, signed |
| [`pr reviewers`](#pr-reviewers) | Suggests reviewers, and requests them |
| [`pr labels`](#pr-labels) | Suggests labels, and adds or removes them |
| [`upload`](#upload) | Uploads images to show in comments, or any file to a gist |
| [`run logs`](#run-logs) | Downloads job logs |
| [`run watch`](#run-watch) | Follows runs until they finish |
| [`run dispatch`](#run-dispatch) | Starts a workflow |
| [`run artifacts`](#run-artifacts) | Lists, downloads, or deletes artifacts |
| [`run caches`](#run-caches) | Shows what fills the Actions cache, or deletes it |
| [`run stats`](#run-stats) | Shows how often each job passes, and how long it takes |
| [`release`](#release) | Runs the repo's release workflow with a new version |
| [`runners`](#runners) | Lists self-hosted runners and what they run |
| [`issue watch`](#issue-watch) | Waits for comments on an issue, or for issues with a label |
| [`repo watch`](#repo-watch) | Waits for files to land on a branch |
| [`dependabot`](#dependabot) | Merges and rebases Dependabot's PRs, and handles its alerts |
| [`worktree`](#worktree) | Lists, adds, and removes worktrees by PR |
| [`branch prune`](#branch-prune) | Deletes branches of merged and closed PRs |
| [`inbox clean`](#inbox-clean) | Clears finished PRs and issues out of your inbox |
| [`notify`](#notify) | Shows a desktop notification |
| [`notify watch`](#notify-watch) | Shows one for each new thread in your GitHub inbox |

`PR` is a number, URL, `owner/repo#N`, or branch. It is the current branch's PR when left out.

`config` has moved to [gh roam](https://github.com/arriba-tools/gh-roam).

### pr threads

```
gh arriba pr threads [PR] [OPTIONS]
```

| Option | Shows |
|--------|-------|
| `--humans` | Only threads people started |
| `--bots` | Only those of Copilot, CodeRabbit, and other bots |
| `--author <LOGIN>` | Only this reviewer's, or yours with `@me` |
| `--since-last-review` | Only threads opened or updated since your last review |
| `--resolved` | Resolved threads too |
| `--review-bodies` | CodeRabbit's findings that are in a review's text too |

### pr reply

```
gh arriba pr reply <ID> [BODY] [--resolve]
```

| Option | Does |
|--------|------|
| `--resolve` | Resolves the thread after replying |

`ID` is a comment's ID or link, or a thread's `PRRT_` ID. Without `BODY`, the text comes from stdin.

```
gh arriba pr reply 1234567890 "Fixed." --resolve
```

### pr resolve

```
gh arriba pr resolve <ID>... [--undo]
```

| Option | Does |
|--------|------|
| `--undo` | Reopens the threads instead |

### pr comment

| Command | Does |
|---------|------|
| `pr comment show <URL\|ID>` | Prints a review comment, an issue comment, or a review |
| `pr comment edit <URL\|ID> [BODY]` | Replaces the text of one you posted, from stdin without `BODY` |

### pr review

| Command | Does |
|---------|------|
| `pr review lines [PR]` | Prints the lines that accept comments |
| `pr review add [PR] <PATH:LINE[-END]> [BODY]` | Adds a comment to your pending review, on the new side or with `--side left` the old one |
| `pr review show [PR]` | Prints your pending review |
| `pr review submit [PR]` | Submits it, with `--event` as `comment`, `approve`, or `request-changes`, and a `--body` |
| `pr review discard [PR]` | Deletes it |

```
gh arriba pr review lines 42
gh arriba pr review add 42 src/inflate.c:120-124 "This drops the window check."
gh arriba pr review submit 42 --event request-changes --body "See inline comments."
```

### pr apply

```
gh arriba pr apply [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--thread <ID>` | Applies only the suggestions of this thread |
| `--dry-run` | Prints the changes, and writes nothing |

### pr dump

```
gh arriba pr dump [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `-o`, `--out <FILE>` | Writes to this file instead of stdout |
| `--artifacts` | Includes the reports on the PR's [Artifacts tab](https://docs.github.com/en/pull-requests/reference/pull-request-artifacts) |

Markdown reports print in full, and HTML ones as links. Each says whether it is for the PR's head
commit. For the files a workflow uploaded, use [`run artifacts --pr`](#run-artifacts).

### pr checks

```
gh arriba pr checks [PR]... [OPTIONS]
```

| Option | Does |
|--------|------|
| `--wait` | Waits until no check is pending, and prints each as it finishes |
| `--sha <SHA>` | First waits until this commit is the PR's head, as after a push |
| `--fail-fast` | Stops waiting as soon as a check fails |
| `--timeout <MINS>` | Gives up after this long, 30 by default |
| `--interval <SECS>` | Seconds between polls, 20 by default |
| `--notify` | Shows a desktop notification when the wait ends |

```
git push && gh arriba pr checks --sha HEAD --wait --fail-fast
```

| Exit | Meaning |
|------|---------|
| 0 | No check failed |
| 1 | A check failed |
| 3 | `--timeout` passed with checks pending |
| 5 | The PR was merged or closed with checks pending, or at another head than `--sha` |

A PR that was merged or closed before the wait is still waited on, so you can follow its last checks.

### pr wait

```
gh arriba pr wait [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--for <EVENT>` | Waits only for `merged`, `closed`, or `review`, comma-separated |
| `--timeout <MINS>` | Gives up after this long and exits 3, 110 by default |
| `--interval <SECS>` | Seconds between polls, 15 by default |
| `--offline <MINS>` | Exits 4 once GitHub is out of reach for this long, 15 by default |

- Prints what happened. A PR that is already merged or closed ends the wait at once.
- Only a review that arrives during the wait counts, and never your own.
- A merge counts as a close.

### pr failures

```
gh arriba pr failures [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--job <PATTERN>` | Only checks whose name contains this. Can be repeated |
| `--grep <REGEX>` | Shows the lines that match instead of the error lines |
| `--context <N>` | Lines to show before each, 8 by default |
| `--max <N>` | Errors to show per job, 5 by default |
| `-o`, `--out <DIR>` | Where to save the full logs, the temp directory by default |
| `--refresh` | Downloads logs again even when a saved copy exists |

```
gh arriba pr failures --grep 'undefined reference|LNK2019'
```

### pr retry

```
gh arriba pr retry [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--mine` | Retries every open PR of yours in the repo |
| `--all` | Retries every open PR in the repo, whoever opened it |
| `--job <PATTERN>` | Reruns only failed jobs whose name contains this. Can be repeated |
| `--dry-run` | Prints the runs, and reruns none |

| Example | Reruns |
|---------|--------|
| `pr retry 123 --job ubuntu` | One flaky job, and leaves the other failures alone |
| `pr retry --mine` | Every failed check on your open PRs |
| `pr retry owner/repo --all` | Every failed check on the repo's open PRs, after confirming |

Runs on `main` or from a schedule belong to no PR, so they are left alone.

### pr rebase

```
gh arriba pr rebase [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--check` | Lists the files that conflict, and rebases nothing |
| `--remote` | Rebases on GitHub, where commits are not signed |
| `--no-comment` | Posts no "Rebased." comment |

Without `--remote` it rebases here, and signs the commits.

### pr reviewers

```
gh arriba pr reviewers [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--limit <N>` | Contributors to suggest, 10 by default |
| `--add <LOGIN>` | Requests a review from this user. Can be repeated |

### pr labels

```
gh arriba pr labels [PR] [OPTIONS]
```

| Option | Does |
|--------|------|
| `--suggest` | Ranks labels by the words they share with the PR |
| `--add <NAME>` | Adds the label closest to this name. Can be repeated |
| `--remove <NAME>` | Removes the label closest to this name. Can be repeated |

Without an option, it lists the repo's labels.

### upload

```
gh arriba upload <FILE[#ALT]>... [OPTIONS]
```

| Option | Does |
|--------|------|
| `--gist <ID\|URL>` | Pushes the files, images or not, into this gist of yours, replacing files of the same name |
| `--check-public` | Fails when a signed-out visitor cannot open a file |

Prints the markdown that shows each image:

```
img=$(gh arriba upload './login.png#The login error')
gh arriba pr reply 1234567890 "Fixed, it now renders like this. $img"
```

- Takes PNG, JPEG, GIF, WebP, and SVG up to 10 MiB.
- A gist takes any file up to 100 MiB. One that is not an image prints as a link, such as `[test.zip](…)`.
- Needs write access to the repo, and cannot be undone. GitHub Enterprise Server has no upload.

| Stored in | Who can see it |
|-----------|-----------------------|
| A public repo | Everyone |
| A private repo | Those who can read the repo |
| A gist | Anyone with the gist's link. A new upload of the same name shows up within five minutes |

### run logs

```
gh arriba run logs <RUN_OR_JOB> [OPTIONS]
```

| Option | Does |
|--------|------|
| `--failed` | Only jobs that failed |
| `--job <PATTERN>` | Only jobs whose name contains this. Can be repeated |
| `--errors` | Prints each job's error lines too |
| `--grep <REGEX>` | Prints the lines that match instead |
| `--context <N>`, `--max <N>` | Lines before each, 8 by default, and how many per job, 5 by default |
| `-o`, `--out <DIR>` | Where to save the logs, the temp directory by default |
| `--refresh` | Downloads logs again even when a saved copy exists |

```
gh arriba run logs https://github.com/owner/repo/actions/runs/123456 --failed -o logs
```

### run watch

```
gh arriba run watch [RUN]... [OPTIONS]
```

| Option | Does |
|--------|------|
| `--sha <SHA>` | Follows every run for this commit |
| `--branch <BRANCH>` | Follows the runs of this branch's newest commit that has any |
| `-w`, `--workflow <NAME>` | Only runs of this workflow |
| `--job <PATTERN>` | Waits only for jobs whose name contains this |
| `--timeout <MINS>` | Gives up after this long and exits 3, 60 by default |
| `--interval <SECS>` | Seconds between polls, 20 by default |
| `--notify` | Shows a desktop notification when the runs finish |

Prints each job as it finishes, and exits 1 when one fails. Without a run, it follows every run for
your latest commit:

```
git push && gh arriba run watch --notify
```

### run dispatch

```
gh arriba run dispatch <WORKFLOW> [OPTIONS]
```

| Option | Does |
|--------|------|
| `--ref <BRANCH>` | The branch or tag to run on, the default branch otherwise |
| `-f`, `--field <KEY=VALUE>` | Sets a workflow input. Can be repeated |
| `--watch` | Follows the run until it finishes |

With `--watch` it takes the `--job`, `--timeout`, `--interval`, and `--notify` of
[`run watch`](#run-watch) too.

```
gh arriba run dispatch release.yaml --ref feature/self-update -f version=99.0.16 --watch
```

### run artifacts

```
gh arriba run artifacts [RUN]... [OPTIONS]
```

| Option | Chooses |
|--------|---------|
| `--pr <PR>` | Runs for this PR's head commit |
| `--sha <SHA>` | Runs for this commit |
| `--branch <BRANCH>` | Runs for this branch's newest commit that has any |
| `--success` | The newest green run with artifacts, on the default branch or `--branch` |
| `-w`, `--workflow <NAME>` | Only runs of this workflow |
| `-n`, `--name <NAME>` | Only artifacts with this name. Can be repeated |
| `-p`, `--pattern <GLOB>` | Only artifacts whose name matches. Can be repeated |

| Option | Does |
|--------|------|
| `--download` | Downloads and extracts them, into `-D` or `--dir <DIR>` or the current folder |
| `--prune` | Deletes old artifacts across the repo, or of the runs chosen |
| `--older-than <AGE>` | With `--prune`, only those older than this, `7d` by default |
| `--keep-latest <N>` | With `--prune`, keeps this many of each name, 1 by default |
| `--dry-run` | With `--prune`, prints what would go, and deletes nothing |

| Example | Does |
|---------|------|
| `run artifacts --pr 42` | Lists what a PR built, with sizes and when they expire |
| `run artifacts --success -w build --download -p 'linux-*' -D dist` | Fetches the latest green build |
| `run artifacts --prune --older-than 7d --dry-run` | Shows what pruning would free |

### run caches

```
gh arriba run caches [OPTIONS]
```

| Option | Does |
|--------|------|
| `--ref <REF>` | Only caches of this branch, PR, or full ref |
| `-k`, `--key <PREFIX>` | Only caches whose key starts with this |
| `--prune` | Deletes the caches chosen |
| `--unused-for <AGE>` | With `--prune`, only those not used for this long, as in `12h` or `7d` |
| `--older-than <AGE>` | With `--prune`, only those created longer ago than this |
| `--closed` | With `--prune`, only those of merged and closed PRs |
| `--dry-run` | With `--prune`, prints what would go, and deletes nothing |

| Example | Does |
|---------|------|
| `run caches` | Shows use against the repo's 10 GB limit, by ref and key |
| `run caches --prune --unused-for 7d --dry-run` | Shows what nobody used for a week |
| `run caches --prune --closed` | Deletes what finished PRs left behind |

### run stats

```
gh arriba run stats [OPTIONS]
```

| Option | Does |
|--------|------|
| `-w`, `--workflow <NAME>` | Only runs of this workflow |
| `--branch <BRANCH>` | The branch to measure, the default branch otherwise |
| `--limit <N>` | Finished runs to measure, 50 by default |

Shows each job's pass rate, flaky reruns, and median and p90 run time.

### release

```
gh arriba release [OPTIONS]
```

| Option | Does |
|--------|------|
| `--bump <PART>` | Raises the `patch`, `minor`, or `major` version. `patch` by default |
| `--version <X.Y.Z>` | Uses this version instead |
| `-w`, `--workflow <NAME>` | The workflow to run, the one named release by default |
| `--ref <BRANCH>` | The branch to run on, the default branch otherwise |
| `-f`, `--field <KEY=VALUE>` | Sets a workflow input. Can be repeated |
| `--watch` | Follows the run. Exits 1 when it fails, and 3 when it still runs after an hour |
| `--dry-run` | Prints the plan, and starts nothing |

```
gh arriba release --bump minor --dry-run
gh arriba release --bump minor --watch
```

### runners

```
gh arriba runners [OPTIONS]
```

| Option | Does |
|--------|------|
| `--org <ORG>` | Lists an organization's runners instead |
| `--queued` | Lists the jobs that wait for a runner too |
| `--from-jobs` | Works out the runners from recent jobs, which needs no admin access |
| `--runs <N>` | With `--from-jobs`, the runs to read per repo, 30 by default |
| `--repos <N>` | With `--from-jobs`, the organization's repos to read, 10 by default |

Listing runners needs admin access, and `--from-jobs` is used without it. For an organization, run
`gh auth refresh -s admin:org` first.

### issue watch

```
gh arriba issue watch <NUMBER | --label <LABEL>> [OPTIONS]
```

| Option | Does |
|--------|------|
| `--label <LABEL>` | Waits for open issues with this label instead. Repeat it to require several |
| `--not-label <LABEL>` | Skips issues that also have this one |
| `--match <REGEX>` | Only comments that match |
| `--not-match <REGEX>` | Skips comments that match |
| `--state <KEY>` | [Picks up where it stopped](#picking-up-where-it-stopped) under this name |
| `--ack <ID>` | Marks comments up to this one as handled |
| `--timeout <MINS>` | Gives up after this long and exits 3, 110 by default |
| `--interval <SECS>` | Seconds between polls, 15 by default |
| `--offline <MINS>` | Exits 4 once GitHub is out of reach for this long, 15 by default |

| Example | Waits for |
|---------|-----------|
| `issue watch 42 --not-match '^/skip'` | A comment on issue or PR 42 |
| `issue watch --label win2 --not-label running` | An issue queued for this machine and not yet taken |

An issue that has not changed costs nothing against the rate limit.

#### Picking up where it stopped

With `--state`, a watch remembers which comments were handled, so none is lost when it stops:

```
gh arriba issue watch 42 --state me
gh arriba issue watch 42 --state me --ack 1234567890
```

- Printing a comment does not mark it as handled. Start again with the `--ack` it printed once you
  have handled it.
- The first run under a name looks back 24 hours.
- Without `--state`, a watch reports only what arrives while it waits.

### repo watch

```
gh arriba repo watch [OPTIONS]
```

| Option | Does |
|--------|------|
| `-b`, `--branch <BRANCH>` | The branch to watch, the default branch otherwise |
| `--path <PATH>` | Only files under this path |
| `--match <REGEX>` | Only files whose contents match |
| `--not-match <REGEX>` | Skips files whose contents match |
| `--re <PATH>` | Only files with a `re:` line that names this path, as replies to it. Can be repeated |
| `--state <KEY>`, `--ack <SHA>` | [Picks up where it stopped](#picking-up-where-it-stopped), by commit |
| `--timeout`, `--interval`, `--offline` | As for [`issue watch`](#issue-watch) |

Wait for a file addressed to this machine, or for the replies to one:

```
gh arriba repo watch -R owner/inbox --path queue/ --state win2 --match '(?m)^to: win2$'
gh arriba repo watch -R owner/inbox --path queue/ --re queue/2026-11-10/163104Z-mac-cfbe.md
```

It prints the files that commits add or change. GitHub lists at most 300 of them between two commits.

### dependabot

| Command | Does |
|---------|------|
| `dependabot list` | Groups open PRs into ready, needs rebase, and blocked |
| `dependabot merge [PR]...` | Approves and merges PRs. Asks about each ready one without `PR` |
| `dependabot rebase [PR]...` | Asks Dependabot to rebase PRs, or every one with `--all` |
| `dependabot alerts` | Lists open security alerts with the PR that fixes each |
| `dependabot dismiss <ALERT>... --reason <REASON>` | Dismisses alerts, with a `--comment` if you like |

| Option of `list` and `alerts` | Does |
|-------------------------------|------|
| `--org <ORG>` | Covers every repo in an organization |
| `--security` | With `list`, only PRs that fix a security alert |

| Option of `merge` | Does |
|-------------------|------|
| `--all-ready` | Merges every ready PR without asking |
| `--auto` | Turns on auto-merge, and asks for a rebase where a PR conflicts |
| `--method <METHOD>` | `rebase`, `merge`, or `squash`. `rebase` by default |
| `--comment <TEXT>` | Posts this before approving |

- PRs that must go in together are merged as a group.
- A reason is `fix_started`, `inaccurate`, `no_bandwidth`, `not_used`, or `tolerable_risk`.

### worktree

| Command | Does |
|---------|------|
| `worktree list` | Lists worktrees with their PR, its checks, and work not committed or pushed |
| `worktree add <PR> [DIR]` | Checks a PR of yours out into a new worktree, or prints the one it has |
| `worktree prune` | Removes the worktrees and branches of your merged and closed PRs |

| Option of `prune` | Does |
|-------------------|------|
| `--dry-run` | Prints what would go, and removes nothing |
| `--merged` | Removes worktrees with no PR too, when the default branch on GitHub has all their changes |
| `--force` | Removes worktrees with work not committed or pushed too. They are kept otherwise |

`--merged` decides as [`branch prune --merged`](#branch-prune) does, and takes worktrees with a
detached HEAD too, unless a rebase, bisect, or merge is in progress there. A new worktree with no
commits yet counts, so look at `--dry-run` first, and use `git worktree lock` on any to keep. Files
git ignores go with a worktree, as with `git worktree remove`.

### branch prune

```
gh arriba branch prune [OPTIONS]
```

| Option | Does |
|--------|------|
| `--dry-run` | Prints what would go, and deletes nothing |
| `--remote` | Deletes the branches on GitHub too, including ones with no local copy |
| `--merged` | Deletes branches with no PR too, when the default branch on GitHub has all their changes |
| `--force` | Deletes branches with commits not pushed, or changed on GitHub since the PR, too. They are kept otherwise |

Deletes local branches of your merged and closed PRs. The default branch stays, and so do branches
checked out in a worktree, which are for [`worktree prune`](#worktree).

On GitHub, protected branches and the head or base of an open PR stay too, even with `--force`. A
branch that moves after the check is left alone. `-R you/fork` prunes your fork, going by the PRs you
opened from it.

`--merged` counts commits that were rebased or cherry-picked unchanged, or squashed into one commit
that changes exactly what they do together. Squashed work that includes a merge doesn't count. With
`--remote` it takes only branches whose last commit is yours. A marker branch such as
`stable` counts too unless it is protected, so look at `--dry-run` first.

### inbox clean

```
gh arriba inbox clean [--dry-run]
```

| Option | Does |
|--------|------|
| `--dry-run` | Lists the threads, and changes none |

Marks a thread done when its PR or issue is merged or closed, or its repo is gone. You stay
subscribed, and new activity brings it back. `-R owner/repo` cleans one repo's threads.

### notify

```
gh arriba notify <MESSAGE> [OPTIONS]
```

| Option | Does |
|--------|------|
| `--title <TITLE>` | The title, `gh arriba` by default |
| `--subtitle <SUBTITLE>` | The line under it, the repo's folder by default |
| `--group <GROUP>` | Replaces the last notification of this group, the repo's folder by default |
| `--sound <SOUND>` | A sound to play, such as `Submarine` on macOS |
| `--hook` | Reads the message from the JSON a Claude Code or Codex hook gets on stdin |

```
make test; gh arriba notify "tests done"
```

It uses `terminal-notifier` or `osascript` on macOS, `notify-send` on Linux, and a toast on Windows.

#### Notifications on macOS

- With [terminal-notifier](https://github.com/julienXX/terminal-notifier), a click returns to where it
  ran: the Ghostty 1.3+ terminal, the Terminal tab, or the VS Code window. Other apps only come to the
  front.
- macOS asks once to allow a copy of it named gh arriba, kept in
  `~/Library/Application Support/gh-arriba`. It is what gives notifications the GitHub mark.
- To keep notifications up until dismissed, set gh arriba to Persistent in System Settings >
  Notifications. Older versions call it Alerts.

### notify watch

Shows a desktop notification for each new thread in your GitHub inbox, until stopped.

```
gh arriba notify watch [OPTIONS]
```

| Option | Does |
|--------|------|
| `--reason <REASON>` | Only threads sent for this, such as `review_requested` or `mention`. Can be repeated |
| `--participating` | Only threads you take part in or are mentioned in |
| `--all` | Also shows what is already unread |
| `--interval <SECS>` | Seconds between polls, 60 by default and never less than GitHub asks for |
| `--install` | Starts this watch now and at every login, on macOS and Linux |
| `--uninstall` | Stops the watch that starts at login |

```
gh arriba notify watch --reason review_requested --reason mention
gh arriba notify watch --reason review_requested --reason mention --install
```

- `-R owner/repo` watches one repo.
- `--install` sets up a LaunchAgent on macOS, which logs to
  `~/Library/Logs/gh-arriba-notify-watch.log`, or a systemd user service on Linux, which logs to the
  journal. It restarts a minute after it exits.
- Run `--install` again to change the options.

#### Claude Code notifications

`notify watch --install` offers to add a hook to `~/.claude/settings.json` that tells you when Claude
Code needs you, and `--uninstall` offers to remove it.

#### Codex notifications

They offer the same for Codex in `~/.codex/hooks.json`, for when it needs your approval or finishes a
turn. Then:

- Open `/hooks` in Codex and trust them, since it runs no hook before that.
- Use Codex 0.148.0 or later. Earlier ones skip these hooks.

## Options for every command

| Option | Does |
|--------|------|
| `-R`, `--repo <OWNER/REPO>` | The repository, the current one by default |
| `--json` | Prints JSON |
| `-y`, `--yes` | Skips confirmation prompts |

## Exit status

| Status | Meaning |
|--------|---------|
| 0 | Done |
| 1 | It failed, as when a check or a job failed |
| 2 | Bad arguments |
| 3 | A wait reached its `--timeout` first |
| 4 | GitHub stayed out of reach, from `issue watch`, `repo watch`, and `pr wait` |
| 5 | The PR was merged or closed while [`pr checks`](#pr-checks) waited on its checks |

## Authentication

Uses the token from `gh auth token`, falling back to `GH_TOKEN` or `GITHUB_TOKEN`. Set
`GH_HOST` to target GitHub Enterprise Server.

## Use with Claude

`gh arriba --skill` prints a guide written for coding agents: the commands, how to wait on CI
without polling, and what each exit status means. It always describes the installed version.

Longer procedures ship as skills of their own, served through the flags of the
[Skillflag](https://github.com/osolmaz/skillflag) convention:

| Command | Prints |
|---------|--------|
| `gh arriba --skill list` | Each skill's ID and summary, or with `--json` its version and digest too |
| `gh arriba --skill show <ID>` | One skill's `SKILL.md` |
| `gh arriba --skill export <ID>` | One skill's directory as a tar stream |

| Skill | Use |
|-------|-----|
| `gh-arriba` | The guide to the commands, which `--skill` alone prints |
| `dependabot-merge` | Review and merge Dependabot PRs with the user, one at a time |
| `dependabot-triage` | Triage Dependabot security alerts with the user, one at a time |

An agent reads a skill with `show`. To install one instead, unpack an export into the agent's
skills directory, or pipe it to a Skillflag installer:

```
mkdir -p ~/.claude/skills
gh arriba --skill export dependabot-merge | tar -x -C ~/.claude/skills
```

An installed copy does not follow the extension, so export it again after an upgrade.

Add this line to `~/.claude/CLAUDE.md` so Claude Code reaches for `gh arriba` where `gh` falls
short:

```
* Use `gh arriba` for what `gh` lacks, such as waiting on CI, PR review threads, pending reviews, CI reruns, job logs, releases, and Dependabot. Run `gh arriba --skill` for a guide to the commands.
```

To hear when Claude Code needs you, see [Claude Code notifications](#claude-code-notifications).

## Development

```
git clone https://github.com/arriba-tools/gh-arriba.git
cd gh-arriba
cargo build --release
cp target/release/gh-arriba .
gh extension install .
```

The copied binary is ignored by git. Rebuild and copy it again to pick up changes.

## License

MIT
