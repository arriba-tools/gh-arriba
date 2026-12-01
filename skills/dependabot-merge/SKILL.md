---
name: dependabot-merge
description: Review and merge a repository's open Dependabot pull requests with the user, one at a time, with lock-step groups handled together. Use when the user asks to review, merge, or clear Dependabot PRs.
---

# Dependabot Merge

Review each mergeable Dependabot PR with the user, one at a time, like `yarn upgrade-interactive`.

The examples use `owner/repo` and PRs 41 to 43. Put the repository the user named and the real
numbers in their place. Without `-R`, a command uses the current repository. The comments name
Claude Code, so another agent puts its own name there.

## Step 1: List the Open PRs

```bash
gh arriba dependabot list -R owner/repo --json
```

- `counts` has the `total`, `ready`, `needs_rebase`, and `blocked` totals.
- `ready`, `needs_rebase`, and `blocked` list the PRs outside any lock-step group. Each PR has
  `number`, `title`, `url`, `created_at`, `additions`, `deletions`, `changed_files`, `reason` (why
  it is blocked), and `update` with `package`, `from`, `to`, and `change` (`patch`, `minor`,
  `major`, or `other`).
- `groups` lists the lock-step groups, described below.

Each PR is in one of three states:

- **Ready**: mergeable, with every check passing.
- **Needs rebase**: checks passing, but conflicting with or behind its base.
- **Blocked**: checks failing or pending, with the `reason`.

Tell the user how many Dependabot PRs are open, how many are ready, and how many need a rebase.
When none are ready and none need a rebase, list the blocked ones with their reasons and stop.
Go on with the lock-step groups, then the ready PRs, then the PRs that need a rebase.

### Lock-Step Groups

Some packages must be updated together. A group holds PRs whose packages share a name prefix or
scope, as `@typescript-eslint/parser` and `@typescript-eslint/eslint-plugin` share
`@typescript-eslint/`, and that move from the same version to the same version. Each entry in
`groups` has `prefix`, `from`, `to`, `change`, `status`, and `members`, the full PRs oldest first.
The members touch the same lock file, so once one merges, the rest usually conflict and wait for
Dependabot to rebase them. Any member can merge first. Present the groups before the individual PRs.

- `status` is `blocked` when any member has failing or pending checks, so the group is not ready.
- Otherwise `status` is the state of the oldest member, `ready` or `needs_rebase`. Mark a group
  that needs a rebase with 🔄.

## Step 2: Present an Upgrade Summary

### A Lock-Step Group

Present every PR of the group together:

```
📦 **Lock-step group: <common-prefix>** (X packages)
   `<old-version>` → `<new-version>`  (<semver-change: patch | minor | major>)

   Packages:
   - <package-1> (PR #<number>) — Ready ✅
   - <package-2> (PR #<number>) — Needs rebase 🔄
   - ...

   Changes (combined):
   - <bullet summary of notable changes across all packages>

   Impact Analysis:
   - Semver: <colored-impact-text>
   - Total files changed: <count> (<additions> additions, <deletions> deletions)
```

When the group's `status` is `ready`, ask the user to choose **Merge all**, **Skip all**, or
**Stop**. When it is `needs_rebase`, ask them to choose **Rebase & auto-merge all**, **Skip all**,
or **Stop**.

### An Individual PR

Read the PR body, which holds Dependabot's release notes and changelog:

```bash
gh pr view 41 --repo owner/repo --json body
```

The package name, versions, semver change, and file counts come from the PR's entry in Step 1.
From the body, pull out the new features, bug fixes, breaking changes, security updates, and
performance improvements.

```
📦 **<package-name>**
   `<old-version>` → `<new-version>`  (<semver-change: patch | minor | major>)
   PR #<number> — opened <date>

   Changes:
   - <bullet summary of what changed, extracted from the PR body / changelog>

   Impact Analysis:
   - Semver: <colored-impact-text>
   - Files changed: <count> (<additions> additions, <deletions> deletions)
   - <any notable observations: breaking changes, new dependencies, deprecations>
```

Follow these formatting rules:

1. Show the package name in **bold**.
2. Show the version numbers in `backticks`.
3. Open the semver line of the Impact Analysis with the risk of the change:
   - **Patch** (0.0.x): 🟢 "Low risk — bug fixes and security patches"
   - **Minor** (0.x.0): 🟡 "Medium risk — new features, backward compatible"
   - **Major** (x.0.0): 🔴 "High risk — potential breaking changes, review carefully"

Then ask the user to choose:

1. **Merge**: approve the PR, then rebase and merge it.
2. **Skip**: leave the PR open and go to the next one.
3. **Stop**: skip every remaining PR.

For a PR that needs a rebase, say so, and offer **Rebase & auto-merge** in place of **Merge**.

Ask with your question tool, such as AskUserQuestion, when you have one.

## Step 3: Merge

Each `gh arriba dependabot merge` call comments, approves unless the PR is already approved, merges
with a rebase, and deletes the branch. It prints what it did for each PR and exits non-zero when
any PR failed.

### A Ready Group

Merge the first PR, then the rest. Run the second command only after the first finishes, so it sees
the conflicts the first merge caused:

```bash
gh arriba dependabot merge 41 -R owner/repo --yes \
  --comment "Reviewed and approved with the help of Claude Code. (Lock-step update of @typescript-eslint 8.1.0 → 8.2.0)"
gh arriba dependabot merge 42 43 -R owner/repo --auto --yes \
  --comment "Reviewed and approved with the help of Claude Code. (Lock-step update of @typescript-eslint 8.1.0 → 8.2.0)"
```

Each remaining PR that still merges cleanly merges right away. Each that now conflicts on the shared
lock file gets auto-merge enabled and an `@dependabot rebase` comment. Report the status of each
merge, then the overall result.

### A Group That Needs a Rebase

When the user chose **Rebase & auto-merge all**, approve every PR in the group in one call. A member
that can merge right away does, ahead of the older ones. Each of the rest gets auto-merge enabled,
and a rebase request when it conflicts:

```bash
gh arriba dependabot merge 41 42 43 -R owner/repo --auto --yes \
  --comment "Reviewed and approved with the help of Claude Code. (Lock-step update of @typescript-eslint 8.1.0 → 8.2.0)"
```

Tell the user which PRs merged, that auto-merge is on for the rest, and that a rebase was requested
where needed. Once Dependabot rebases and CI passes, those PRs merge on their own, each one rebased
by Dependabot as the one before it merges. When the command reports that auto-merge is disabled in
the repository settings, tell the user.

### An Individual PR

```bash
gh arriba dependabot merge 41 -R owner/repo --yes \
  --comment "Reviewed and approved with the help of Claude Code."
```

For **Rebase & auto-merge**, add `--auto`. The PR is approved, auto-merge is enabled, and Dependabot
is asked to rebase it, so it merges on its own once the rebased PR passes CI:

```bash
gh arriba dependabot merge 41 -R owner/repo --auto --yes \
  --comment "Reviewed and approved with the help of Claude Code."
```

Confirm success or report the failure before moving on. Then go to the next PR or group and repeat
from Step 2. When the user chose **Stop**, skip the rest and go to the summary.

## Step 4: Summarize

After the last PR, print a summary table:

```
Dependabot PR Merge Summary — <owner>/<repo>
━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━━

Lock-step groups:
Group            PRs                   Version Change        Action
─────            ───                   ──────────────        ──────
<prefix>         #<n1>, #<n2>, ...     <old> → <new>         Merged all / Rebase & auto-merge / Skipped all

Individual PRs:
PR#   Package              Version Change        Action
───   ───────              ──────────────        ──────
<#>   <package>            <old> → <new>         Merged (rebase) / Rebase & auto-merge / Skipped

Not ready (blocked):
<#>   <package>            <reason: failing checks / merge conflict>
```
