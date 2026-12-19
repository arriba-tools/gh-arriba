//! Delete the local branches of your finished PRs that no worktree has checked out.

use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

use super::{Local, finished, origins, parse_list, parse_track, pick_pr, repo_root, unsaved};
use crate::api::default_branch;
use crate::api::pulls::{self, BranchPr};
use crate::cli::{BranchCommand, BranchPruneArgs};
use crate::context::{Ctx, git_in};
use crate::{output, prompt};

pub fn run(ctx: &Ctx, cmd: BranchCommand) -> Result<()> {
    match cmd {
        BranchCommand::Prune(args) => prune_at(ctx, &repo_root()?, &args),
    }
}

/// A local branch, with the PR it is the head of.
#[derive(Debug)]
struct Branch {
    name: String,
    head: String,
    local: Local,
    pr: Option<BranchPr>,
    /// Checked out in a worktree other than the main one.
    in_worktree: bool,
}

/// A branch prune would delete, or the reason it keeps one it would otherwise delete.
#[derive(Debug, PartialEq, Serialize)]
struct Candidate {
    branch: String,
    /// The commit the branch pointed at when checked.
    head: String,
    /// Why the branch is done with, as in `PR #42 merged`.
    reason: String,
    /// Why it stays anyway, such as unpushed commits.
    #[serde(skip_serializing_if = "Option::is_none")]
    kept: Option<String>,
}

#[derive(Serialize)]
struct PruneReport {
    removed: Vec<Candidate>,
    kept: Vec<Candidate>,
    /// Branches of finished PRs that worktrees have checked out, left to worktree prune.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    in_worktrees: Vec<String>,
    dry_run: bool,
    /// Branches whose deletion failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failed: Vec<String>,
}

/// Parse `for-each-ref` lines of a branch, its commit, and its upstream tracking, split by tabs.
fn parse_refs(text: &str) -> Vec<(String, String, Local)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (name, head) = (parts.next()?, parts.next()?);
            let mut local = Local::default();
            parse_track(parts.next().unwrap_or_default(), &mut local);
            Some((name.to_string(), head.to_string(), local))
        })
        .collect()
}

/// The local branches of the repository at `root`, other than `default` and the one the main
/// worktree has checked out, with their PRs, found as for worktrees.
fn branches(ctx: &Ctx, root: &Path, default: &str) -> Result<Vec<Branch>> {
    let worktrees = parse_list(&git_in(root, &["worktree", "list", "--porcelain"])?);
    let mut in_main = None;
    let mut linked = BTreeSet::new();
    for w in &worktrees {
        match (w.branch.as_deref(), w.main) {
            (Some(b), true) => in_main = Some(b),
            // A worktree whose directory is gone holds its branch only until git worktree prune.
            (Some(b), false) if !w.prunable => {
                linked.insert(b);
            }
            _ => {}
        }
    }
    let refs = git_in(
        root,
        &[
            "for-each-ref",
            "--format=%(refname:lstrip=2)%09%(objectname)%09%(upstream:track)",
            "refs/heads",
        ],
    )?;
    let found: Vec<(String, String, Local)> = parse_refs(&refs)
        .into_iter()
        .filter(|(name, ..)| name != default && Some(name.as_str()) != in_main)
        .collect();
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let repo = ctx.repo()?;
    let names: Vec<Option<&str>> = found.iter().map(|(n, ..)| Some(n.as_str())).collect();
    let origins = origins(root, &names);
    let by_name: Vec<String> = found
        .iter()
        .zip(&origins)
        .filter(|(_, o)| o.recorded.is_none())
        .map(|((n, ..), _)| n.clone())
        .collect();
    let prs = match by_name.is_empty() {
        true => Default::default(),
        false => pulls::prs_by_branch(&ctx.client, &repo, &by_name)?,
    };
    let viewer = ctx.client.viewer()?;
    let mut out = Vec::new();
    for ((name, head, local), o) in found.into_iter().zip(origins) {
        let pr = match o.recorded {
            Some(n) => pulls::pr_by_number(&ctx.client, &repo, n)?,
            None => prs
                .get(&name)
                .and_then(|p| pick_pr(p, viewer, o.upstream_repo.as_deref(), &head)),
        };
        out.push(Branch {
            in_worktree: linked.contains(name.as_str()),
            name,
            head,
            local,
            pr,
        });
    }
    Ok(out)
}

/// The branches of the viewer's own PRs that merged or closed that no worktree has checked out.
/// Each is kept when it holds commits the remote lacks, unless `force` is set. `on_remote` tells
/// whether a commit is reachable from a remote branch.
fn plan(
    branches: &[Branch],
    viewer: &str,
    force: bool,
    on_remote: impl Fn(&str) -> bool,
) -> Vec<Candidate> {
    branches
        .iter()
        .filter(|b| !b.in_worktree)
        .filter_map(|b| {
            let p = b.pr.as_ref()?;
            let reason = finished(p, viewer)?;
            let kept = unsaved(&b.local, force, || {
                p.head_oid == b.head || on_remote(&b.head)
            });
            Some(Candidate {
                branch: b.name.clone(),
                head: b.head.clone(),
                reason,
                kept,
            })
        })
        .collect()
}

/// `1 local branch` or `3 local branches`.
fn branches_text(n: usize) -> String {
    match n {
        1 => "1 local branch".to_string(),
        _ => format!("{n} local branches"),
    }
}

fn prune_at(ctx: &Ctx, root: &Path, args: &BranchPruneArgs) -> Result<()> {
    if !args.dry_run {
        // Release the branches of worktrees whose directories were already deleted.
        git_in(root, &["worktree", "prune"])?;
    }
    let default = default_branch(&ctx.client, &ctx.repo()?)?;
    let branches = branches(ctx, root, &default)?;
    let viewer = ctx.client.viewer()?;
    let on_remote = |oid: &str| {
        git_in(root, &["branch", "-r", "--contains", oid]).is_ok_and(|s| !s.trim().is_empty())
    };
    let (kept, removed): (Vec<Candidate>, Vec<Candidate>) =
        plan(&branches, viewer, args.force, on_remote)
            .into_iter()
            .partition(|c| c.kept.is_some());
    let in_worktrees = branches
        .iter()
        .filter(|b| b.in_worktree && b.pr.as_ref().is_some_and(|p| finished(p, viewer).is_some()))
        .map(|b| b.name.clone())
        .collect();
    let mut report = PruneReport {
        removed,
        kept,
        in_worktrees,
        dry_run: args.dry_run,
        failed: Vec::new(),
    };

    let say = |line: &str| {
        if ctx.json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    };
    for c in &report.kept {
        say(&format!(
            "keep    {} ({}, {})",
            c.branch,
            c.reason,
            c.kept.as_deref().unwrap_or_default()
        ));
    }
    for c in &report.removed {
        say(&format!("remove  {} ({})", c.branch, c.reason));
    }
    if !report.in_worktrees.is_empty() {
        say(&format!(
            "Checked out in worktrees, so left to worktree prune: {}",
            report.in_worktrees.join(", ")
        ));
    }
    if report.removed.is_empty() {
        say("Nothing to prune");
        return finish(ctx, &report);
    }
    if args.dry_run {
        return finish(ctx, &report);
    }
    let count = report.removed.len();
    if !prompt::confirm(&format!("Delete {}?", branches_text(count)), ctx.yes)? {
        say("Cancelled");
        return Ok(());
    }
    for c in &report.removed {
        if let Err(e) = delete(root, c) {
            eprintln!("failed to delete {}: {e:#}", c.branch);
            report.failed.push(c.branch.clone());
        }
    }
    say(&format!(
        "Deleted {}",
        branches_text(count - report.failed.len())
    ));
    finish(ctx, &report)?;
    if !report.failed.is_empty() {
        bail!("{} could not be deleted", report.failed.join(", "));
    }
    Ok(())
}

/// Delete the branch of `c` if it still points at the commit the plan checked.
fn delete(root: &Path, c: &Candidate) -> Result<()> {
    let head = format!("refs/heads/{}", c.branch);
    if git_in(root, &["rev-parse", "--verify", "--quiet", &head])? != c.head {
        bail!("it moved since the check, so run prune again");
    }
    // The branch of a squash-merged PR isn't merged as far as git knows, so it needs -D.
    git_in(root, &["branch", "-D", &c.branch]).map(drop)
}

fn finish(ctx: &Ctx, report: &PruneReport) -> Result<()> {
    if ctx.json {
        output::print_json(report)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::{Scratch, ctx, mock_lookup, pr};
    use mockito::Server;
    use serde_json::json;

    #[test]
    fn parse_refs_reads_name_commit_and_tracking() {
        let refs =
            parse_refs("main\t1111\t\nfix/a\t2222\t[ahead 2, behind 1]\nold\t3333\t[gone]\n");
        let summary: Vec<(&str, &str, u64, bool)> = refs
            .iter()
            .map(|(n, h, l)| (n.as_str(), h.as_str(), l.ahead, l.upstream_gone))
            .collect();
        assert_eq!(
            summary,
            [
                ("main", "1111", 0, false),
                ("fix/a", "2222", 2, false),
                ("old", "3333", 0, true),
            ]
        );
    }

    #[test]
    fn plan_keeps_unsaved_work_and_leaves_worktrees_alone() {
        let pr_head = "2222222222222222222222222222222222222222";
        let branch = |name: &str, head: &str, ahead: u64, state: &str| Branch {
            name: name.into(),
            head: head.into(),
            local: Local {
                ahead,
                ..Local::default()
            },
            pr: Some(pr(42, "me", state)),
            in_worktree: false,
        };
        let mut theirs = branch("theirs", pr_head, 0, "MERGED");
        theirs.pr.as_mut().unwrap().author = "teammate".into();
        let mut checked_out = branch("checked-out", pr_head, 0, "MERGED");
        checked_out.in_worktree = true;
        let mut no_pr = branch("no-pr", pr_head, 0, "MERGED");
        no_pr.pr = None;
        let branches = vec![
            branch("done", pr_head, 0, "MERGED"),
            branch(
                "moved",
                "9999999999999999999999999999999999999999",
                0,
                "CLOSED",
            ),
            branch("ahead", pr_head, 1, "MERGED"),
            branch("open", pr_head, 0, "OPEN"),
            theirs,
            checked_out,
            no_pr,
        ];
        let summary = |plan: Vec<Candidate>| -> Vec<(String, Option<String>)> {
            plan.into_iter().map(|c| (c.branch, c.kept)).collect()
        };
        let s = |v: &str| v.to_string();
        assert_eq!(
            summary(plan(&branches, "Me", false, |_| false)),
            [
                (s("done"), None),
                (s("moved"), Some(s("commits on no remote branch"))),
                (s("ahead"), Some(s("1 unpushed commits"))),
            ]
        );
        // A remote branch holding the commit, and --force, each let more go.
        let plan_of = |force, on_remote: bool| summary(plan(&branches, "me", force, |_| on_remote));
        assert!(plan_of(false, true).contains(&(s("moved"), None)));
        assert!(plan_of(true, false).contains(&(s("ahead"), None)));
    }

    #[test]
    fn prune_deletes_finished_branches_and_keeps_the_default() {
        let s = Scratch::new("branch-prune");
        s.git(&["checkout", "--quiet", "-b", "fix/old"]);
        s.commit("old.txt", "old\n");
        s.git(&["push", "--quiet", "-u", "origin", "fix/old"]);
        let head = s.git(&["rev-parse", "HEAD"]);
        s.git(&["checkout", "--quiet", "main"]);
        // A tag of the same name makes git spell the branch heads/fix/old in short form.
        s.git(&["tag", "fix/old"]);
        let mut server = Server::new();
        mock_lookup(
            &mut server,
            json!([{
                "number": 42, "state": "MERGED", "headRefOid": head,
                "author": {"login": "me"}, "commits": {"nodes": []}
            }]),
        );
        server
            .mock("GET", "/repos/o/r")
            .with_body(r#"{"default_branch": "main"}"#)
            .create();
        let args = |dry_run| BranchPruneArgs {
            dry_run,
            force: false,
        };
        let listed = |b: &str| !s.git(&["branch", "--list", b]).is_empty();

        prune_at(&ctx(&server, true), &s.root(), &args(true)).unwrap();
        assert!(listed("fix/old"));
        prune_at(&ctx(&server, false), &s.root(), &args(false)).unwrap();
        assert!(!listed("fix/old"));
        assert!(listed("main"));
    }

    #[test]
    fn delete_refuses_a_branch_that_moved_since_the_check() {
        let s = Scratch::new("branch-moved");
        s.git(&["branch", "fix/moved"]);
        let checked = s.git(&["rev-parse", "fix/moved"]);
        s.git(&["checkout", "--quiet", "fix/moved"]);
        s.commit("new.txt", "new\n");
        s.git(&["checkout", "--quiet", "main"]);
        let candidate = |head: String| Candidate {
            branch: "fix/moved".into(),
            head,
            reason: "PR #42 merged".into(),
            kept: None,
        };
        let listed = || !s.git(&["branch", "--list", "fix/moved"]).is_empty();

        let err = delete(&s.root(), &candidate(checked)).unwrap_err();
        assert!(err.to_string().contains("moved since the check"), "{err}");
        assert!(listed());
        let now = s.git(&["rev-parse", "fix/moved"]);
        delete(&s.root(), &candidate(now)).unwrap();
        assert!(!listed());
    }
}
