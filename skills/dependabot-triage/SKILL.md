---
name: dependabot-triage
description: Triage a repository's open Dependabot security alerts with the user, one at a time, by merging the fix PR or dismissing the alert. Use when the user asks to triage, fix, or dismiss Dependabot alerts.
---

# Dependabot Triage

Handle each open Dependabot security alert with the user, one at a time. Do not batch them.

The examples use `owner/repo`, alert 7, and PR 41. Put the repository the user named and the real
numbers in their place. Without `-R`, a command uses the current repository. The comments name
Claude Code, so another agent puts its own name there.

## Step 1: List the Open Alerts

```bash
gh arriba dependabot alerts -R owner/repo --json
```

The output is an array, most severe first. Each alert has `number`, `package`, `ecosystem`,
`severity`, `cve` (null when the advisory has none), `ghsa`, `summary`, `manifest`, `patched` (the
first fixed version), `url`, and `fix_pr`. `fix_pr` is the open Dependabot PR for the same package,
with its `number`, `title`, and `url`, or null when there is none.

When the command warns that it couldn't match alerts to Dependabot PRs, every `fix_pr` is null
whether or not a fix PR exists. Run the command again before going on.

When there are no open alerts, tell the user and stop.

## Step 2: Present an Alert

Give a brief summary of the alert:

- Alert number
- Package name
- Severity (critical, high, medium, or low)
- CVE ID, or the GHSA ID when there is no CVE
- One-line description of the vulnerability
- The fix PR's number, title, and URL, when `fix_pr` is set

Then ask the user to choose:

1. **Merge PR**: merge the fix PR. Offer this only when `fix_pr` is set.
2. **Dismiss: fix_started**: a fix has already been started.
3. **Dismiss: inaccurate**: the alert is inaccurate or incorrect.
4. **Dismiss: no_bandwidth**: there is no bandwidth to fix it.
5. **Dismiss: not_used**: the vulnerable code is not used.
6. **Dismiss: tolerable_risk**: the risk is tolerable to this project.
7. **Skip**: leave the alert open and go to the next one.

Ask with your question tool, such as AskUserQuestion, when you have one.

## Step 3: Merge the Fix PR

When the user chose **Merge PR**, comment on the PR, approve it as branch protection requires,
merge it with a rebase, and delete its branch:

```bash
gh arriba dependabot merge 41 -R owner/repo --yes \
  --comment "Approved and merged via Claude Code dependabot-triage."
```

GitHub then resolves the alert on its own. Check the alert's state:

```bash
gh api repos/owner/repo/dependabot/alerts/7 --jq '.state'
```

When the alert is still open, GitHub marks it fixed once the dependency graph picks up the merge,
usually within minutes. Report it as pending. The API cannot set an alert to fixed.

Confirm success or report the failure before moving on.

## Step 4: Dismiss the Alert

When the user chose a dismissal, pass its reason:

```bash
gh arriba dependabot dismiss 7 -R owner/repo --reason not_used --yes \
  --comment "Dismissed via Claude Code triage"
```

The comment can be at most 280 characters. Confirm success or report the failure before moving on.

## Step 5: Repeat and Summarize

Go to the next open alert and repeat from Step 2. After the last one, print a summary table with
each alert's number and package and the action taken: PR merged, dismissed with its reason, or
skipped.
