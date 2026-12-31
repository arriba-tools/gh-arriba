//! Find commits the default branch already has, for `branch prune --merged` and
//! `worktree prune --merged`.

use anyhow::{Context, Result, bail};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;

use super::remote::push_remote;
use super::remote_for;
use crate::api::{Repo, branch_head};
use crate::context::{Ctx, git_in, run_with_env};
use crate::parallel;

/// Commits per fetch, which keeps the command line within the Windows limit.
const FETCH_BATCH: usize = 500;

/// A fixed author and date, so that repeated checks make the same commit and add no objects.
const SQUASH_ENV: [(&str, &str); 6] = [
    ("GIT_AUTHOR_NAME", "gh-arriba"),
    ("GIT_AUTHOR_EMAIL", "gh-arriba@localhost"),
    ("GIT_AUTHOR_DATE", "2000-01-01T00:00:00Z"),
    ("GIT_COMMITTER_NAME", "gh-arriba"),
    ("GIT_COMMITTER_EMAIL", "gh-arriba@localhost"),
    ("GIT_COMMITTER_DATE", "2000-01-01T00:00:00Z"),
];

/// Fetch commits that are on `remote`, by commit rather than by branch name, so no ref changes.
fn fetch_commits(root: &Path, remote: &str, commits: &[&str]) -> Result<()> {
    for batch in commits.chunks(FETCH_BATCH) {
        let mut fetch = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            remote,
        ];
        fetch.extend(batch);
        git_in(root, &fetch)?;
    }
    Ok(())
}

/// Fetch the head of `default` on GitHub, and the commits `also` names there, and return that head.
pub(super) fn fetch_base(
    ctx: &Ctx,
    root: &Path,
    repo: &Repo,
    default: &str,
    also: &[&str],
) -> Result<String> {
    let base = branch_head(&ctx.client, repo, default)?;
    let source = match push_remote(root, repo) {
        Ok(r) => r.url,
        Err(_) => remote_for(root, repo),
    };
    let mut commits = vec![base.as_str()];
    commits.extend(also);
    fetch_commits(root, &source, &commits)?;
    Ok(base)
}

/// Heads whose commits the default branch on GitHub already has.
#[derive(Debug, Default)]
pub(super) struct Landed {
    /// The default branch.
    pub branch: String,
    pub heads: BTreeSet<String>,
}

impl Landed {
    /// Find which of `heads` have every change in `branch`, whose head is `base`.
    pub fn find(root: &Path, branch: &str, base: &str, heads: &BTreeSet<&str>) -> Self {
        let heads: Vec<&str> = heads.iter().copied().collect();
        let landed = parallel::map(&heads, |head| has_all(root, base, head).unwrap_or(false));
        Landed {
            branch: branch.to_string(),
            heads: heads
                .iter()
                .zip(landed)
                .filter(|(_, landed)| *landed)
                .map(|(head, _)| head.to_string())
                .collect(),
        }
    }

    pub fn reason(&self, head: &str) -> Option<String> {
        self.heads
            .contains(head)
            .then(|| format!("all changes in {}", self.branch))
    }
}

/// Whether `base` has everything `head` does, commit by commit or squashed into one commit.
fn has_all(root: &Path, base: &str, head: &str) -> Result<bool> {
    if has_commits(root, base, head)? {
        return Ok(true);
    }
    match squash(root, base, head)? {
        Some(squashed) => has_commits(root, base, &squashed),
        None => Ok(false),
    }
}

/// Make one commit of everything `head` changes since it left `base`, on no branch. There is none
/// when the changes cancel out, since that would match any empty commit, or when they include a
/// merge, which can drop the work of a side it merged.
fn squash(root: &Path, base: &str, head: &str) -> Result<Option<String>> {
    let range = format!("{base}..{head}");
    if !git_in(root, &["rev-list", "--merges", "--max-count=1", &range])?.is_empty() {
        return Ok(None);
    }
    let from = git_in(root, &["merge-base", base, head])?;
    let tree = git_in(root, &["rev-parse", &format!("{head}^{{tree}}")])?;
    if tree == git_in(root, &["rev-parse", &format!("{from}^{{tree}}")])? {
        return Ok(None);
    }
    let args = ["commit-tree", &tree, "-p", &from, "-m", "squash"];
    run_with_env("git", &args, Some(root), &SQUASH_ENV).map(Some)
}

/// Whether `base` has every commit of `head`, either the commit itself or one making the same
/// change, as after a rebase or cherry-pick.
fn has_commits(root: &Path, base: &str, head: &str) -> Result<bool> {
    let extra = git_in(root, &["rev-list", &format!("{base}..{head}")])?;
    if extra.is_empty() {
        return Ok(true);
    }
    let extra: BTreeSet<&str> = extra.lines().collect();
    let range = format!("{base}...{head}");
    let marked = git_in(root, &["rev-list", "--cherry-mark", "--left-right", &range])?;
    // Unlike git cherry, this also lists merges, whose conflict fixes may be nowhere else.
    if marked.lines().any(|l| l.starts_with('>')) {
        return Ok(false);
    }
    // Git ignores whitespace when it marks two commits as equal, so compare the patches as well.
    let (ours, theirs): (Vec<&str>, Vec<&str>) = marked
        .lines()
        .filter_map(|l| l.strip_prefix('='))
        .partition(|c| extra.contains(c));
    let theirs = theirs
        .iter()
        .map(|c| patch(root, c))
        .collect::<Result<BTreeSet<_>>>()?;
    for commit in ours {
        if !theirs.contains(&patch(root, commit)?) {
            return Ok(false);
        }
    }
    Ok(true)
}

/// The change a commit makes, without the lines that depend on where in the history it sits.
fn patch(root: &Path, commit: &str) -> Result<Vec<u8>> {
    let output = Command::new("git")
        .args(["diff-tree", "-p", "--root", "--binary", "--no-ext-diff"])
        .args(["--no-commit-id", commit])
        .current_dir(root)
        .output()
        .context("Failed to run git")?;
    if !output.status.success() {
        bail!("{}", String::from_utf8_lossy(&output.stderr).trim());
    }
    Ok(output
        .stdout
        .split_inclusive(|b| *b == b'\n')
        .filter(|l| !l.starts_with(b"index ") && !l.starts_with(b"@@ "))
        .collect::<Vec<_>>()
        .concat())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worktree::tests::Scratch;

    #[test]
    fn landed_finds_heads_whose_commits_the_default_branch_has() {
        let s = Scratch::new("landed");
        let head = |r: &str| s.git(&["rev-parse", r]);
        let ancestor = head("main");
        s.git(&["checkout", "--quiet", "-b", "picked"]);
        s.commit("a.txt", "a\n");
        s.git(&["checkout", "--quiet", "-b", "partly"]);
        s.commit("b.txt", "b\n");
        s.git(&["checkout", "--quiet", "-b", "merge", "picked"]);
        s.git(&[
            "merge", "--quiet", "--no-ff", "-s", "ours", "-m", "m", "partly",
        ]);
        s.git(&["checkout", "--quiet", "-b", "spaced", "main"]);
        s.commit("d.txt", "a b\n");
        s.git(&["checkout", "--quiet", "main"]);
        s.commit("d.txt", "ab\n");
        s.commit("c.txt", "c\n");
        s.git(&["cherry-pick", "picked"]);
        let base = head("main");
        let (picked, partly) = (head("picked"), head("partly"));
        // Only on the remote, so finding it takes a fetch.
        let elsewhere = s.0.join("elsewhere");
        git_in(&s.0, &["clone", "--quiet", "remote.git", "elsewhere"]).unwrap();
        let there = |args: &[&str]| git_in(&elsewhere, args).unwrap();
        there(&[
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@example.com",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "far",
        ]);
        there(&["push", "--quiet", "origin", "HEAD:refs/heads/far"]);
        let far = there(&["rev-parse", "HEAD"]);
        s.git(&[
            "push", "--quiet", "origin", "main", "picked", "partly", "merge",
        ]);
        s.git(&["cherry-pick", "partly"]);
        let refs = s.git(&["for-each-ref"]);

        let (merge, spaced) = (head("merge"), head("spaced"));
        assert!(s.git(&["cherry", "main", "spaced"]).starts_with('-'));
        let heads: BTreeSet<&str> = [&ancestor, &picked, &partly, &merge, &spaced, &far]
            .map(String::as_str)
            .into();
        let found = |base: &str| Landed::find(&s.root(), "main", base, &heads).heads;
        fetch_commits(&s.root(), "origin", &[&base, &far]).unwrap();
        assert!(git_in(&s.root(), &["cat-file", "-e", &far]).is_ok());
        assert_eq!(found(&base), [ancestor.clone(), picked.clone()].into());
        assert_eq!(s.git(&["for-each-ref"]), refs);
        // The merge stays out even once main has both of its sides.
        assert_eq!(
            found(&head("main")),
            [ancestor.clone(), picked.clone(), partly.clone()].into()
        );
    }

    #[test]
    fn landed_finds_heads_squashed_into_one_commit() {
        let s = Scratch::new("squashed");
        let head = |r: &str| s.git(&["rev-parse", r]);
        s.git(&["checkout", "--quiet", "-b", "done"]);
        s.commit("a.txt", "draft\n");
        s.commit("a.txt", "final\n");
        s.commit("b.txt", "b\n");
        s.git(&["checkout", "--quiet", "-b", "more"]);
        s.commit("c.txt", "c\n");
        s.git(&["checkout", "--quiet", "-b", "undone", "main"]);
        s.commit("d.txt", "d\n");
        s.git(&["revert", "--no-edit", "HEAD"]);
        s.git(&["checkout", "--quiet", "main"]);
        s.commit("other.txt", "other\n");
        s.git(&["commit", "--quiet", "--allow-empty", "-m", "empty"]);
        s.git(&["merge", "--quiet", "--squash", "done"]);
        s.git(&["commit", "--quiet", "-m", "squashed"]);

        let (done, more, undone) = (head("done"), head("more"), head("undone"));
        let heads: BTreeSet<&str> = [&done, &more, &undone].map(String::as_str).into();
        let refs = s.git(&["for-each-ref"]);
        let found = Landed::find(&s.root(), "main", &head("main"), &heads);
        assert_eq!(found.heads, [done].into());
        assert_eq!(s.git(&["for-each-ref"]), refs);
    }
}
