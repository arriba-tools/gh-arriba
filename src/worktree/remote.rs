//! Delete the branches on GitHub of your finished PRs, for `branch prune --remote`.

use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::process::Command;

use super::branch::Candidate;
use super::landed::Landed;
use super::{finished, repo_of_url};
use crate::api::pulls::{self, RemoteBranch};
use crate::api::{Repo, github_host, protected_branches};
use crate::context::{Ctx, git_in, run};

/// Branches deleted per push, which keeps the command line within the Windows limit.
const BATCH: usize = 50;

/// What prune does on GitHub.
#[derive(Debug, Serialize)]
pub(super) struct RemoteReport {
    /// The git remote the branches are deleted through.
    pub name: String,
    pub removed: Vec<Candidate>,
    pub kept: Vec<Candidate>,
    /// Branches whose deletion failed.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

/// Branches that stay whatever their PRs say.
#[derive(Debug, Default)]
struct Guards {
    default: String,
    protected: BTreeSet<String>,
    /// The branches open PRs merge into, each with the number of one.
    bases: HashMap<String, u64>,
}

/// The branches of the viewer's own PRs that merged or closed, for a repo on GitHub, and those with
/// no PR whose commits `landed` has. Each is kept when a guard covers it, or when it no longer
/// points at the PR's last commit, unless `force` is set.
fn plan(
    branches: &[RemoteBranch],
    viewer: &str,
    force: bool,
    guards: &Guards,
    landed: &Landed,
) -> Vec<Candidate> {
    branches
        .iter()
        .filter(|b| b.name != guards.default && !b.open)
        .filter_map(|b| {
            let mine: Vec<_> = b
                .prs
                .iter()
                .filter_map(|p| Some((p.head_oid == b.head, finished(p, viewer)?)))
                .collect();
            // A reused branch has several PRs, and the one that ended at this commit covers it.
            let (unchanged, reason) = match mine.iter().find(|(same, _)| *same).or(mine.first()) {
                Some((unchanged, reason)) => (*unchanged, reason.clone()),
                None if unclaimed(b, viewer) => (true, landed.reason(&b.head)?),
                None => return None,
            };
            let kept = if guards.protected.contains(&b.name) {
                Some("protected".to_string())
            } else if let Some(n) = guards.bases.get(&b.name) {
                Some(format!("base of open PR #{n}"))
            } else {
                (!unchanged && !force).then(|| "changed since the PR".to_string())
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

/// Whether a branch has no PR to go by but its last commit is the viewer's.
fn unclaimed(b: &RemoteBranch, viewer: &str) -> bool {
    let theirs = |a: &str| a.eq_ignore_ascii_case(viewer);
    b.prs.is_empty() && !b.open && b.author.as_deref().is_some_and(theirs)
}

/// The repository's branches on GitHub, and what decides which of them stay.
pub(super) struct Remote {
    /// The git remote that pushes to the repository.
    pub name: String,
    branches: Vec<RemoteBranch>,
    guards: Guards,
}

impl Remote {
    pub fn load(ctx: &Ctx, root: &Path, default: &str) -> Result<Self> {
        let repo = ctx.repo()?;
        let name = push_remote(root, &repo)?.name;
        let guards = Guards {
            default: default.to_string(),
            protected: protected_branches(&ctx.client, &repo)?,
            bases: pulls::open_prs(&ctx.client, &repo)?
                .into_iter()
                .map(|p| (p.base_ref, p.number))
                .collect(),
        };
        Ok(Remote {
            name,
            branches: pulls::remote_branches(&ctx.client, &repo)?,
            guards,
        })
    }

    /// The commits of the viewer's branches that have no PR.
    pub fn unclaimed_heads(&self, viewer: &str) -> impl Iterator<Item = &str> {
        self.branches
            .iter()
            .filter(move |b| unclaimed(b, viewer))
            .map(|b| b.head.as_str())
    }

    /// Decide which branches go, deleting nothing.
    pub fn plan(self, viewer: &str, force: bool, landed: &Landed) -> RemoteReport {
        let (kept, removed) = plan(&self.branches, viewer, force, &self.guards, landed)
            .into_iter()
            .partition(|c| c.kept.is_some());
        RemoteReport {
            name: self.name,
            removed,
            kept,
            failed: Vec::new(),
        }
    }
}

impl RemoteReport {
    /// Delete the removed branches, recording the ones that fail.
    pub fn delete(&mut self, root: &Path) {
        let mut batches = self.removed.chunks(BATCH);
        while let Some(batch) = batches.next() {
            match push_deletes(root, &self.name, batch) {
                Ok(stayed) => {
                    for (branch, why) in stayed {
                        eprintln!("failed to delete {}/{branch}: {why}", self.name);
                        self.failed.push(branch);
                    }
                }
                // Nothing got through, as without network or access, so later batches won't either.
                Err(e) => {
                    eprintln!("failed to delete from {}: {e:#}", self.name);
                    let rest = batch.iter().chain(batches.by_ref().flatten());
                    self.failed.extend(rest.map(|c| c.branch.clone()));
                }
            }
        }
    }
}

/// Delete branches on `remote` in one push, each only while it points at the commit the plan
/// checked. Returns the ones that stayed, with the reason.
fn push_deletes(root: &Path, remote: &str, batch: &[Candidate]) -> Result<Vec<(String, String)>> {
    let leases = batch
        .iter()
        .map(|c| format!("--force-with-lease=refs/heads/{}:{}", c.branch, c.head));
    let deletes = batch.iter().map(|c| format!(":refs/heads/{}", c.branch));
    let output = Command::new("git")
        .args(["push", "--porcelain"])
        .args(leases)
        .arg(remote)
        .args(deletes)
        .current_dir(root)
        .output()
        .context("Failed to run git")?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let results = parse_push(&stdout);
    if results.is_empty() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(batch
        .iter()
        .filter_map(|c| {
            let why = match results.get(c.branch.as_str()) {
                Some(('-', _)) => return None,
                Some((_, why)) if why.contains("stale info") => {
                    "it changed since the check, so run prune again"
                }
                Some((_, why)) => why,
                None => "git did not report on it",
            };
            Some((c.branch.clone(), why.to_string()))
        })
        .collect())
}

/// Each branch in `git push --porcelain` output, with its flag, `-` when deleted, and its summary.
fn parse_push(text: &str) -> HashMap<&str, (char, &str)> {
    text.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let flag = parts.next()?.chars().next()?;
            let (_, to) = parts.next()?.rsplit_once(':')?;
            Some((to.strip_prefix("refs/heads/")?, (flag, parts.next()?)))
        })
        .collect()
}

/// A git remote that pushes to the repository and nowhere else.
#[derive(Debug)]
pub(super) struct PushRemote {
    pub name: String,
    /// The push URL, since the remote may fetch from somewhere else.
    pub url: String,
}

/// The remote of the repository at `root` to delete branches of `repo` through.
pub(super) fn push_remote(root: &Path, repo: &Repo) -> Result<PushRemote> {
    let host = github_host();
    pick_push_remote(&git_in(root, &["remote", "-v"])?, repo, &host, ssh_host)
        .with_context(|| format!("No git remote pushes only to {repo} on {host}"))
}

/// The remote in `git remote -v` output that pushes to `repo` on `host` and nowhere else, since git
/// pushes to every push URL a remote has. `ssh_host` gives the host an SSH alias stands for.
fn pick_push_remote(
    remotes: &str,
    repo: &Repo,
    host: &str,
    ssh_host: impl Fn(&str) -> Option<String>,
) -> Option<PushRemote> {
    let want = repo.to_string();
    let pushes: Vec<(&str, &str)> = remotes
        .lines()
        .filter_map(|line| {
            let mut parts = line.split_whitespace();
            let (name, url) = (parts.next()?, parts.next()?);
            (parts.next()? == "(push)").then_some((name, url))
        })
        .collect();
    pushes
        .iter()
        .find(|(name, url)| {
            pushes.iter().filter(|(n, _)| n == name).count() == 1
                && repo_of_url(url).is_some_and(|r| r.eq_ignore_ascii_case(&want))
                && leads_to(url, host, &ssh_host)
        })
        .map(|(name, url)| PushRemote {
            name: name.to_string(),
            url: url.to_string(),
        })
}

/// Whether a remote URL, as in `https://host/o/r` or `git@host:o/r`, leads to `host`.
fn leads_to(url: &str, host: &str, ssh_host: impl Fn(&str) -> Option<String>) -> bool {
    let (ssh, authority) = match url.split_once("://") {
        Some((scheme, rest)) => (scheme.contains("ssh"), rest.split('/').next()),
        None => (true, url.split_once(':').map(|(authority, _)| authority)),
    };
    let Some(name) = authority
        .and_then(|a| a.rsplit('@').next())
        .and_then(|a| a.split(':').next())
    else {
        return false;
    };
    // GitHub also takes SSH on port 443, at a host of its own.
    let matches =
        |h: &str| h.eq_ignore_ascii_case(host) || h.eq_ignore_ascii_case(&format!("ssh.{host}"));
    matches(name) || (ssh && ssh_host(name).is_some_and(|h| matches(&h)))
}

/// The host SSH connects to for `alias`, by the user's SSH config.
fn ssh_host(alias: &str) -> Option<String> {
    if alias.is_empty() || alias.starts_with('-') {
        return None;
    }
    let config = run("ssh", &["-G", alias], None).ok()?;
    config
        .lines()
        .find_map(|l| l.strip_prefix("hostname "))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::{Scratch, pr};

    const TIP: &str = "2222222222222222222222222222222222222222";

    fn branch(name: &str, head: &str, state: &str) -> RemoteBranch {
        RemoteBranch {
            name: name.into(),
            head: head.into(),
            author: Some("me".into()),
            prs: vec![pr(42, "me", state)],
            open: state == "OPEN",
        }
    }

    fn candidate(branch: &str, head: &str) -> Candidate {
        Candidate {
            branch: branch.into(),
            head: head.into(),
            reason: "PR #42 merged".into(),
            kept: None,
        }
    }

    #[test]
    fn plan_takes_finished_branches_and_respects_guards() {
        let mut theirs = branch("theirs", TIP, "MERGED");
        theirs.prs[0].author = "teammate".into();
        let no_pr = |name: &str, head: &str| {
            let mut b = branch(name, head, "MERGED");
            b.prs.clear();
            b
        };
        let mut teammates = no_pr("teammates", TIP);
        teammates.author = Some("teammate".into());
        let mut unknown = no_pr("unknown", TIP);
        unknown.author = None;
        let mut reopened = branch("reopened", TIP, "MERGED");
        reopened.open = true;
        let mut reused = branch("reused", TIP, "MERGED");
        let mut other = pr(50, "me", "CLOSED");
        other.head_oid = "8888".into();
        reused.prs.insert(0, other);
        let branches = [
            branch("main", TIP, "MERGED"),
            branch("done", TIP, "MERGED"),
            branch("pushed-after", "9999", "CLOSED"),
            branch("stable", TIP, "MERGED"),
            branch("stack", TIP, "MERGED"),
            branch("open", TIP, "OPEN"),
            theirs,
            reopened,
            reused,
            no_pr("landed", TIP),
            no_pr("landed-stable", TIP),
            no_pr("unique", "9999"),
            teammates,
            unknown,
        ];
        let guards = Guards {
            default: "main".into(),
            protected: ["stable".to_string(), "landed-stable".to_string()].into(),
            bases: [("stack".to_string(), 7)].into(),
        };
        let summary = |force, landed: &Landed| -> Vec<(String, String, Option<String>)> {
            plan(&branches, "Me", force, &guards, landed)
                .into_iter()
                .map(|c| (c.branch, c.reason, c.kept))
                .collect()
        };
        let row = |b: &str, reason: &str, kept: Option<&str>| {
            (b.to_string(), reason.to_string(), kept.map(str::to_string))
        };
        let mut want = vec![
            row("done", "PR #42 merged", None),
            row(
                "pushed-after",
                "PR #42 closed",
                Some("changed since the PR"),
            ),
            row("stable", "PR #42 merged", Some("protected")),
            row("stack", "PR #42 merged", Some("base of open PR #7")),
            row("reused", "PR #42 merged", None),
        ];
        assert_eq!(summary(false, &Landed::default()), want);
        // Force lets the changed branch go, but not the guarded ones.
        want[1].2 = None;
        assert_eq!(summary(true, &Landed::default()), want);
        // Branches with no PR go once the default branch has their commits.
        let landed = Landed {
            branch: "main".into(),
            heads: [TIP.to_string()].into(),
        };
        want.push(row("landed", "all changes in main", None));
        want.push(row(
            "landed-stable",
            "all changes in main",
            Some("protected"),
        ));
        assert_eq!(summary(true, &landed), want);
    }

    #[test]
    fn push_remote_leads_only_to_the_repo_on_the_host() {
        let repo = Repo::parse("o/r").unwrap();
        let ssh = |alias: &str| match alias {
            "work" | "github.com-work" => Some("github.com".to_string()),
            other => Some(other.to_string()),
        };
        let find = |remotes: &str| {
            pick_push_remote(remotes, &repo, "github.com", ssh).map(|r| (r.name, r.url))
        };
        let line = |name: &str, url: &str| format!("{name}\t{url} (fetch)\n{name}\t{url} (push)\n");
        let others: String = [
            "git@gitlab.com:o/r.git",
            "git@github.com:me/r.git",
            "git@github.com.backup.example:o/r.git",
            "https://github.com.backup.example/o/r",
            "https://work/o/r",
            "/backups/o/r.git",
            "../o/r.git",
            "file:///backups/o/r.git",
        ]
        .iter()
        .enumerate()
        .map(|(i, url)| line(&format!("a{i}"), url))
        .collect();

        assert_eq!(find(&others), None);
        for url in [
            "git@github.com:O/R.git",
            "https://token@github.com/o/r",
            "ssh://git@ssh.github.com:443/o/r.git",
            "git@github.com-work:o/r.git",
            "work:o/r.git",
        ] {
            let remotes = others.clone() + &line("origin", url);
            assert_eq!(find(&remotes), Some(("origin".into(), url.into())));
        }
        // Fetches from o/r but pushes to a fork, so deleting through it would hit the fork.
        let triangular = "origin\tgit@github.com:o/r (fetch)\norigin\tgit@github.com:me/r (push)\n";
        assert_eq!(find(triangular), None);
        let doubled = line("origin", "git@github.com:o/r") + "origin\t/backups/o/r.git (push)\n";
        assert_eq!(find(&doubled), None);
    }

    #[test]
    fn delete_spares_branches_that_moved_or_went_since_the_check() {
        let s = Scratch::new("remote-delete");
        let old = s.git(&["rev-parse", "HEAD"]);
        s.git(&[
            "push",
            "--quiet",
            "origin",
            "main:refs/heads/fix/done",
            "main:refs/heads/fix/moved",
        ]);
        s.commit("new.txt", "new\n");
        s.git(&["push", "--quiet", "origin", "main:refs/heads/fix/moved"]);
        let mut report = RemoteReport {
            name: "origin".into(),
            removed: vec![
                candidate("fix/done", &old),
                candidate("fix/moved", &old),
                candidate("fix/gone", &old),
            ],
            kept: Vec::new(),
            failed: Vec::new(),
        };

        report.delete(&s.root());
        assert_eq!(report.failed, ["fix/moved", "fix/gone"]);
        let left = s.git(&["ls-remote", "--heads", "origin"]);
        assert!(
            !left.contains("fix/done") && left.contains("fix/moved"),
            "{left}"
        );
    }

    #[test]
    fn delete_stops_at_a_remote_it_cannot_reach() {
        let s = Scratch::new("remote-unreachable");
        s.git(&["remote", "set-url", "origin", "../missing.git"]);
        let names: Vec<String> = (0..BATCH + 1).map(|i| format!("fix/{i}")).collect();
        let mut report = RemoteReport {
            name: "origin".into(),
            removed: names.iter().map(|n| candidate(n, TIP)).collect(),
            kept: Vec::new(),
            failed: Vec::new(),
        };
        report.delete(&s.root());
        assert_eq!(report.failed, names);
    }
}
