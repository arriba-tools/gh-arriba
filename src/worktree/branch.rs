//! Delete the branches of your finished PRs, local ones that no worktree has checked out and, with
//! `--remote`, the ones on GitHub.

use anyhow::{Result, bail};
use serde::Serialize;
use std::collections::BTreeSet;
use std::path::Path;

use super::landed::{Landed, fetch_commits};
use super::remote::{Remote, RemoteReport, push_remote};
use super::{
    Local, finished, origins, parse_list, parse_track, pick_pr, remote_for, repo_root, unsaved,
};
use crate::api::pulls::{self, BranchPr};
use crate::api::{branch_head, default_branch};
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
pub(super) struct Candidate {
    pub branch: String,
    /// The commit the branch pointed at when checked.
    pub head: String,
    /// Why the branch is done with, as in `PR #42 merged` or `all commits in main`.
    pub reason: String,
    /// Why it stays anyway, such as unpushed commits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kept: Option<String>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    remote: Option<RemoteReport>,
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

/// The branches no worktree has checked out that belong to the viewer's own merged or closed PRs,
/// or that have no PR and whose commits `landed` has. A PR's branch is kept when it holds commits
/// the remote lacks, unless `force` is set. `on_remote` tells whether a commit is reachable from a
/// remote branch.
fn plan(
    branches: &[Branch],
    viewer: &str,
    force: bool,
    landed: &Landed,
    on_remote: impl Fn(&str) -> bool,
) -> Vec<Candidate> {
    branches
        .iter()
        .filter(|b| !b.in_worktree)
        .filter_map(|b| {
            let (reason, kept) = match &b.pr {
                Some(p) => {
                    let pushed = || p.head_oid == b.head || on_remote(&b.head);
                    (finished(p, viewer)?, unsaved(&b.local, force, pushed))
                }
                None => (landed.reason(&b.head)?, None),
            };
            Some(Candidate {
                branch: b.name.clone(),
                head: b.head.clone(),
                reason,
                kept,
            })
        })
        .collect()
}

/// `1 local branch`, `3 remote branches`, or both joined by `and`.
fn branches_text(local: usize, remote: usize) -> String {
    let text = |n: usize, kind: &str| match n {
        1 => format!("1 {kind} branch"),
        _ => format!("{n} {kind} branches"),
    };
    match (local, remote) {
        (_, 0) => text(local, "local"),
        (0, _) => text(remote, "remote"),
        _ => format!("{} and {}", text(local, "local"), text(remote, "remote")),
    }
}

fn prune_at(ctx: &Ctx, root: &Path, args: &BranchPruneArgs) -> Result<()> {
    if !args.dry_run {
        // Release the branches of worktrees whose directories were already deleted.
        git_in(root, &["worktree", "prune"])?;
    }
    let repo = ctx.repo()?;
    let default = default_branch(&ctx.client, &repo)?;
    let branches = branches(ctx, root, &default)?;
    let viewer = ctx.client.viewer()?;
    let github = match args.remote {
        true => Some(Remote::load(ctx, root, &default)?),
        false => None,
    };
    let landed = if args.merged {
        let base = branch_head(&ctx.client, &repo, &default)?;
        let mut on_github = vec![base.as_str()];
        if let Some(g) = &github {
            on_github.extend(g.unclaimed_heads(viewer));
        }
        let source = match push_remote(root, &repo) {
            Ok(r) => r.url,
            Err(_) => remote_for(root, &repo),
        };
        fetch_commits(root, &source, &on_github)?;
        let no_pr = branches.iter().filter(|b| b.pr.is_none() && !b.in_worktree);
        let heads = no_pr.map(|b| b.head.as_str()).chain(on_github).collect();
        Landed::find(root, &default, &base, &heads)
    } else {
        Landed::default()
    };
    let on_remote = |oid: &str| {
        git_in(root, &["branch", "-r", "--contains", oid]).is_ok_and(|s| !s.trim().is_empty())
    };
    let (kept, removed): (Vec<Candidate>, Vec<Candidate>) =
        plan(&branches, viewer, args.force, &landed, on_remote)
            .into_iter()
            .partition(|c| c.kept.is_some());
    let in_worktrees = branches
        .iter()
        .filter(|b| b.in_worktree && b.pr.as_ref().is_some_and(|p| finished(p, viewer).is_some()))
        .map(|b| b.name.clone())
        .collect();
    // Decided before any deletion, since a remote branch is what makes some local ones safe to drop.
    let remote = github.map(|g| g.plan(viewer, args.force, &landed));
    let mut report = PruneReport {
        removed,
        kept,
        in_worktrees,
        dry_run: args.dry_run,
        failed: Vec::new(),
        remote,
    };

    let say = |line: &str| {
        if ctx.json {
            eprintln!("{line}");
        } else {
            println!("{line}");
        }
    };
    let list = |prefix: &str, kept: &[Candidate], removed: &[Candidate]| {
        for c in kept {
            say(&format!(
                "keep    {prefix}{} ({}, {})",
                c.branch,
                c.reason,
                c.kept.as_deref().unwrap_or_default()
            ));
        }
        for c in removed {
            say(&format!("remove  {prefix}{} ({})", c.branch, c.reason));
        }
    };
    list("", &report.kept, &report.removed);
    if let Some(r) = &report.remote {
        list(&format!("{}/", r.name), &r.kept, &r.removed);
    }
    if !report.in_worktrees.is_empty() {
        say(&format!(
            "Checked out in worktrees, so left to worktree prune: {}",
            report.in_worktrees.join(", ")
        ));
    }
    let local_count = report.removed.len();
    let remote_count = report.remote.as_ref().map_or(0, |r| r.removed.len());
    if local_count + remote_count == 0 {
        say("Nothing to prune");
        return finish(ctx, &report);
    }
    if args.dry_run {
        return finish(ctx, &report);
    }
    let question = format!("Delete {}?", branches_text(local_count, remote_count));
    if !prompt::confirm(&question, ctx.yes)? {
        say("Cancelled");
        return Ok(());
    }
    for c in &report.removed {
        if let Err(e) = delete(root, c) {
            eprintln!("failed to delete {}: {e:#}", c.branch);
            report.failed.push(c.branch.clone());
        }
    }
    let mut failed = report.failed.clone();
    let mut remote_failed = 0;
    if let Some(r) = &mut report.remote {
        r.delete(root);
        remote_failed = r.failed.len();
        failed.extend(r.failed.iter().map(|b| format!("{}/{b}", r.name)));
    }
    say(&format!(
        "Deleted {}",
        branches_text(
            local_count - report.failed.len(),
            remote_count - remote_failed
        )
    ));
    finish(ctx, &report)?;
    if !failed.is_empty() {
        bail!("{} could not be deleted", failed.join(", "));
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
    use mockito::{Matcher, Server};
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
        let none = Landed::default();
        assert_eq!(
            summary(plan(&branches, "Me", false, &none, |_| false)),
            [
                (s("done"), None),
                (s("moved"), Some(s("commits on no remote branch"))),
                (s("ahead"), Some(s("1 unpushed commits"))),
            ]
        );
        // A remote branch holding the commit, and --force, each let more go.
        let plan_of =
            |force, on_remote: bool| summary(plan(&branches, "me", force, &none, |_| on_remote));
        assert!(plan_of(false, true).contains(&(s("moved"), None)));
        assert!(plan_of(true, false).contains(&(s("ahead"), None)));
        // Landed commits free only the branch with no PR.
        let landed = Landed {
            branch: "main".into(),
            heads: [pr_head.to_string()].into(),
        };
        let plan = plan(&branches, "me", false, &landed, |_| false);
        let freed: Vec<&Candidate> = plan.iter().filter(|c| !c.reason.contains("PR")).collect();
        assert_eq!(freed.len(), 1);
        assert_eq!(
            (freed[0].branch.as_str(), freed[0].reason.as_str()),
            ("no-pr", "all commits in main")
        );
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
        s.git(&["branch", "wip/none"]);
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
            remote: false,
            merged: false,
            force: false,
        };
        let listed = |b: &str| !s.git(&["branch", "--list", b]).is_empty();

        prune_at(&ctx(&server, true), &s.root(), &args(true)).unwrap();
        assert!(listed("fix/old"));
        prune_at(&ctx(&server, false), &s.root(), &args(false)).unwrap();
        assert!(!listed("fix/old"));
        assert!(listed("main") && listed("wip/none"));
    }

    #[test]
    fn prune_with_remote_deletes_branches_on_both_sides() {
        let s = Scratch::new("branch-prune-remote");
        s.serve_as_github();
        s.git(&["checkout", "--quiet", "-b", "fix/old"]);
        s.commit("old.txt", "old\n");
        let head = s.git(&["rev-parse", "HEAD"]);
        s.git(&[
            "push",
            "--quiet",
            "origin",
            "HEAD:refs/heads/fix/remote-only",
        ]);
        s.git(&["checkout", "--quiet", "main"]);
        let main = s.git(&["rev-parse", "main"]);
        s.git(&["branch", "wip/none", "main"]);
        s.git(&["push", "--quiet", "origin", "main:refs/heads/wip/landed"]);
        let done = json!({
            "number": 42, "state": "MERGED", "headRefOid": head,
            "author": {"login": "me"}, "commits": {"nodes": []}
        });
        let mut server = Server::new();
        mock_lookup(&mut server, json!([done]));
        server
            .mock("GET", "/repos/o/r")
            .with_body(r#"{"default_branch": "main"}"#)
            .create();
        server
            .mock("GET", "/repos/o/r/branches/main")
            .with_body(json!({"commit": {"sha": main}}).to_string())
            .create();
        server
            .mock("GET", "/repos/o/r/branches?protected=true&per_page=100")
            .with_body(r#"[{"name": "main"}]"#)
            .create();
        let page = |field: &str, nodes: serde_json::Value| {
            json!({"data": {"repository": {field: {
                "pageInfo": {"hasNextPage": false}, "nodes": nodes
            }}}})
            .to_string()
        };
        server
            .mock("POST", "/graphql")
            .match_body(Matcher::Regex("states: OPEN, first: 100".into()))
            .with_body(page("pullRequests", json!([])))
            .create();
        server
            .mock("POST", "/graphql")
            .match_body(Matcher::Regex("refPrefix".into()))
            .with_body(page(
                "refs",
                json!([{
                    "name": "fix/remote-only", "target": {"oid": head},
                    "open": {"nodes": []}, "associatedPullRequests": {"nodes": [done]}
                }, {
                    "name": "wip/landed",
                    "target": {"oid": main, "author": {"user": {"login": "me"}}},
                    "open": {"nodes": []}, "associatedPullRequests": {"nodes": []}
                }]),
            ))
            .create();
        let args = |dry_run| BranchPruneArgs {
            dry_run,
            remote: true,
            merged: true,
            force: false,
        };
        let left = || {
            let format = "--format=%(refname:lstrip=2)";
            let local = s.git(&["for-each-ref", format, "refs/heads"]);
            let remote = s.git(&["ls-remote", "--heads", "origin"]);
            let remote = remote.lines().filter_map(|l| l.split_once("refs/heads/"));
            (
                local.lines().map(str::to_string).collect::<Vec<_>>(),
                remote.map(|(_, b)| b.to_string()).collect::<Vec<_>>(),
            )
        };
        let all = left();
        assert_eq!((all.0.len(), all.1.len()), (3, 3));

        prune_at(&ctx(&server, true), &s.root(), &args(true)).unwrap();
        assert_eq!(left(), all);
        prune_at(&ctx(&server, false), &s.root(), &args(false)).unwrap();
        assert_eq!(left(), (vec!["main".to_string()], vec!["main".to_string()]));
    }

    #[test]
    fn branches_text_names_only_the_sides_with_branches() {
        assert_eq!(branches_text(1, 0), "1 local branch");
        assert_eq!(branches_text(0, 2), "2 remote branches");
        assert_eq!(branches_text(3, 1), "3 local branches and 1 remote branch");
        assert_eq!(branches_text(0, 0), "0 local branches");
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
