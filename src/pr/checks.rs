use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::collections::btree_map::Entry;
use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use crate::api::pulls::{self, CheckRun, StatusContext, StatusFields};
use crate::api::{Client, PrRef, is_failed};
use crate::cli::ChecksArgs;
use crate::context::{Ctx, git};
use crate::notify::{self, Note};
use crate::output;
use crate::pr::rollup::latest;
use crate::wait::{Ended, TimedOut};

/// Outcome of one check, folding check-run conclusions and commit-status states together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Pass,
    Fail,
    Pending,
    Skipped,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            State::Pass => "pass",
            State::Fail => "fail",
            State::Pending => "pending",
            State::Skipped => "skipped",
        }
    }

    /// State of an Actions or app check run.
    fn of_run(run: &CheckRun) -> Self {
        if run.status != "COMPLETED" {
            return State::Pending;
        }
        match run.conclusion.as_deref() {
            Some("SUCCESS") => State::Pass,
            // Waiting on a maintainer to approve a fork's workflow blocks the PR like a failure.
            Some("ACTION_REQUIRED") => State::Fail,
            c if is_failed(c) => State::Fail,
            _ => State::Skipped,
        }
    }

    /// State of a commit status from an external service.
    fn of_status(state: &str) -> Self {
        match state {
            "SUCCESS" => State::Pass,
            "FAILURE" | "ERROR" => State::Fail,
            _ => State::Pending,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
struct Check {
    /// `Workflow / job` for Actions, the check or status name otherwise.
    name: String,
    state: State,
    url: Option<String>,
    /// Run time of a completed check run. Commit statuses carry none.
    #[serde(skip_serializing_if = "Option::is_none")]
    seconds: Option<i64>,
}

impl Check {
    /// Identity across polls. Names repeat when a workflow runs for several events.
    fn key(&self) -> String {
        format!("{}\t{}", self.name, self.url.as_deref().unwrap_or_default())
    }
}

#[derive(Debug, Default, PartialEq, Serialize)]
struct Counts {
    pass: usize,
    fail: usize,
    pending: usize,
    skipped: usize,
}

#[derive(Debug, Serialize)]
struct PrStatus {
    repo: String,
    number: u64,
    title: String,
    url: String,
    /// open, draft, closed, or merged.
    state: String,
    /// Merge state, such as clean, blocked, behind, conflicting, or unknown.
    mergeable: String,
    review: Option<String>,
    head_oid: String,
    commits: u64,
    counts: Counts,
    checks: Vec<Check>,
}

fn fetch_status(client: &Client, pr: &PrRef) -> Result<PrStatus> {
    let rollup = pulls::checks_with_status(client, pr)?;
    Ok(build(pr, &rollup.pr, rollup.runs, &rollup.statuses))
}

/// Fold the PR fields and its head's checks into one status.
fn build(
    pr: &PrRef,
    p: &StatusFields,
    runs: Vec<CheckRun>,
    statuses: &[StatusContext],
) -> PrStatus {
    let mut checks: Vec<Check> = latest(runs)
        .iter()
        .map(|r| Check {
            name: if r.workflow.is_empty() {
                r.name.clone()
            } else {
                format!("{} / {}", r.workflow, r.name)
            },
            state: State::of_run(r),
            url: r.url.clone(),
            seconds: r
                .started_at
                .zip(r.completed_at)
                .map(|(start, end)| (end - start).num_seconds()),
        })
        .collect();
    checks.extend(statuses.iter().map(|s| Check {
        name: s.context.clone(),
        state: State::of_status(&s.state),
        url: s.target_url.clone(),
        seconds: None,
    }));

    let mut counts = Counts::default();
    for c in &checks {
        match c.state {
            State::Pass => counts.pass += 1,
            State::Fail => counts.fail += 1,
            State::Pending => counts.pending += 1,
            State::Skipped => counts.skipped += 1,
        }
    }

    let state = match p.state.as_deref() {
        Some("OPEN") if p.is_draft == Some(true) => "draft".to_string(),
        Some(s) => s.to_lowercase(),
        None => "unknown".to_string(),
    };
    PrStatus {
        repo: pr.repo.to_string(),
        number: pr.number,
        title: p.title.clone(),
        url: p.url.clone(),
        state,
        mergeable: merge_state(p),
        review: p.review_decision.as_deref().map(str::to_lowercase),
        head_oid: p.head_ref_oid.clone(),
        commits: p.commits.as_ref().map_or(0, |c| c.total_count),
        counts,
        checks,
    }
}

/// Merge state in plain words. GitHub calls a conflicting PR "dirty".
fn merge_state(p: &StatusFields) -> String {
    if p.mergeable.as_deref() == Some("CONFLICTING") {
        return "conflicting".to_string();
    }
    match p.merge_state_status.as_deref() {
        Some("DIRTY") => "conflicting".to_string(),
        Some(s) => s.to_lowercase(),
        None => "unknown".to_string(),
    }
}

/// One summary line, then the failing and pending checks indented below it.
fn render(status: &PrStatus, full_ref: bool) -> String {
    let id = if full_ref {
        format!("{}#{}", status.repo, status.number)
    } else {
        format!("#{}", status.number)
    };
    let head: String = status.head_oid.chars().take(8).collect();
    let plural = if status.commits == 1 { "" } else { "s" };
    let mut line = format!(
        "{id} {}  {}  mergeable={}  head={head} ({} commit{plural})",
        status.title, status.state, status.mergeable, status.commits
    );
    if let Some(review) = &status.review {
        line.push_str(&format!("  review={review}"));
    }
    line.push_str(&format!("  checks: {}", counts_text(&status.counts)));

    let mut out = line + "\n";
    for state in [State::Fail, State::Pending] {
        for c in status.checks.iter().filter(|c| c.state == state) {
            let url = c.url.as_deref().unwrap_or_default();
            let row = format!("  {:<8} {}  {url}", state.label(), c.name);
            out.push_str(row.trim_end());
            out.push('\n');
        }
    }
    out
}

fn counts_text(c: &Counts) -> String {
    if *c == Counts::default() {
        return "none".to_string();
    }
    let mut parts = vec![
        format!("{} pass", c.pass),
        format!("{} fail", c.fail),
        format!("{} pending", c.pending),
    ];
    if c.skipped > 0 {
        parts.push(format!("{} skipped", c.skipped));
    }
    parts.join(", ")
}

pub fn run(ctx: &Ctx, args: ChecksArgs) -> Result<()> {
    let prs = resolve_prs(ctx, &args.prs)?;
    let deadline = Instant::now() + Duration::from_secs(args.timeout * 60);
    if let Some(sha) = &args.sha {
        let [pr] = prs.as_slice() else {
            bail!("--sha takes a single PR");
        };
        let status = await_head(ctx, pr, &resolve_sha(sha)?, &args, deadline)?;
        if !args.wait {
            return report(ctx, &[status]);
        }
    } else if !args.wait {
        let statuses = fetch_all(&ctx.client, &prs)?;
        return report(ctx, &statuses);
    }
    wait(ctx, &prs, &args, deadline)
}

fn fetch_all(client: &Client, prs: &[PrRef]) -> Result<Vec<PrStatus>> {
    prs.iter().map(|pr| fetch_status(client, pr)).collect()
}

/// Each PR argument, or the current branch's PR when there are none.
fn resolve_prs(ctx: &Ctx, args: &[String]) -> Result<Vec<PrRef>> {
    if args.is_empty() {
        return Ok(vec![ctx.pr(None)?]);
    }
    args.iter().map(|a| ctx.pr(Some(a))).collect()
}

/// Print the statuses, failing when any check failed so scripts can branch on the exit code.
fn report(ctx: &Ctx, statuses: &[PrStatus]) -> Result<()> {
    print_statuses(ctx, statuses)?;
    fail_on_failures(statuses)
}

fn print_statuses(ctx: &Ctx, statuses: &[PrStatus]) -> Result<()> {
    if ctx.json {
        return output::print_json(statuses);
    }
    let full_ref = spans_repos(statuses);
    for s in statuses {
        print!("{}", render(s, full_ref));
    }
    Ok(())
}

/// Whether the PRs live in more than one repository, so `#N` alone would be ambiguous.
fn spans_repos(statuses: &[PrStatus]) -> bool {
    let repos: HashSet<&str> = statuses.iter().map(|s| s.repo.as_str()).collect();
    repos.len() > 1
}

fn fail_on_failures(statuses: &[PrStatus]) -> Result<()> {
    let failed: usize = statuses.iter().map(|s| s.counts.fail).sum();
    if failed > 0 {
        let plural = if failed == 1 { "" } else { "s" };
        bail!("{failed} check{plural} failed");
    }
    Ok(())
}

/// How long a PR with no checks, or with unknown mergeability, still counts as settling. Checks
/// take a moment to register after a push, and GitHub computes mergeability lazily.
const SETTLE: Duration = Duration::from_secs(120);

/// What one PR looked like on the previous poll.
struct Seen {
    head: String,
    /// When this head was first seen, so a new push restarts the settle window.
    since: Instant,
    /// Keys of checks already reported complete.
    done: HashSet<String>,
}

/// Poll until every PR has settled or was merged or closed during the wait, printing checks as
/// they complete.
fn wait(ctx: &Ctx, prs: &[PrRef], args: &ChecksArgs, deadline: Instant) -> Result<()> {
    let mut seen: Vec<Option<Seen>> = prs.iter().map(|_| None).collect();
    // Whether each PR was open at the first poll. A PR already merged or closed then is waited on
    // like any other, as its checks are what the caller asked about.
    let mut was_open: Option<Vec<bool>> = None;
    // The PRs merged or closed during the wait, by index, with their checks pending at that poll.
    let mut gone: BTreeMap<usize, usize> = BTreeMap::new();
    loop {
        let statuses = fetch_all(&ctx.client, prs)?;
        let open = was_open.get_or_insert_with(|| statuses.iter().map(|s| !ended(s)).collect());
        let full_ref = spans_repos(&statuses);
        let mut settled = true;
        for (i, (status, seen)) in statuses.iter().zip(seen.iter_mut()).enumerate() {
            // A PR merged or closed under the wait holds nothing up, whatever its checks still do.
            if open[i] && ended(status) {
                if let Entry::Vacant(e) = gone.entry(i) {
                    e.insert(status.counts.pending);
                    say(ctx, &format!("{} {}", id(status, full_ref), status.state));
                }
                continue;
            }
            for line in progress(status, seen, full_ref, prs.len() > 1) {
                say(ctx, &line);
            }
            let since = seen.as_ref().map_or_else(Instant::now, |s| s.since);
            settled &= is_settled(status, since.elapsed());
        }

        let failed = statuses.iter().any(|s| s.counts.fail > 0);
        let done = settled || (args.fail_fast && failed);
        let timed_out = !done && Instant::now() >= deadline;
        if args.notify && (done || timed_out) {
            for (i, s) in statuses.iter().enumerate() {
                notify::send(&note(s, gone.contains_key(&i)));
            }
        }
        if done {
            print_statuses(ctx, &statuses)?;
            fail_on_failures(&statuses)?;
            return fail_on_ended(&statuses, &gone);
        }
        if timed_out {
            print_statuses(ctx, &statuses)?;
            fail_on_failures(&statuses)?;
            let pending: usize = (statuses.iter().enumerate())
                .filter(|(i, _)| !gone.contains_key(i))
                .map(|(_, s)| s.counts.pending)
                .sum();
            return Err(TimedOut(format!(
                "Timed out after {} minutes with {pending} checks pending",
                args.timeout
            ))
            .into());
        }
        std::thread::sleep(Duration::from_secs(args.interval));
    }
}

/// A progress line, on stderr with --json, where stdout carries only the final document.
fn say(ctx: &Ctx, line: &str) {
    if ctx.json {
        eprintln!("{line}");
    } else {
        println!("{line}");
    }
}

/// Whether the PR is merged or closed.
fn ended(status: &PrStatus) -> bool {
    matches!(status.state.as_str(), "merged" | "closed")
}

/// `#N`, or `owner/repo#N` when the PRs span repositories.
fn id(status: &PrStatus, full_ref: bool) -> String {
    if full_ref {
        format!("{}#{}", status.repo, status.number)
    } else {
        format!("#{}", status.number)
    }
}

/// Fail with `Ended` when a PR was merged or closed during the wait with checks pending at that
/// poll (gone, by index), so a caller can tell it from checks that passed.
fn fail_on_ended(statuses: &[PrStatus], gone: &BTreeMap<usize, usize>) -> Result<()> {
    let full_ref = spans_repos(statuses);
    let cut: Vec<String> = gone
        .iter()
        .filter(|&(_, &n)| n > 0)
        .map(|(&i, &n)| {
            let s = &statuses[i];
            format!(
                "{} {} with {n} {} pending",
                id(s, full_ref),
                s.state,
                plural(n)
            )
        })
        .collect();
    if cut.is_empty() {
        return Ok(());
    }
    Err(Ended(cut.join("; ")).into())
}

/// The notification for a PR when the wait ends: merged or closed when it ended during the wait,
/// else its failed or still pending checks.
fn note(status: &PrStatus, ended: bool) -> Note {
    let c = &status.counts;
    let outcome = if ended {
        status.state.clone()
    } else if c.fail > 0 {
        format!("{} {} failed", c.fail, plural(c.fail))
    } else if c.pending > 0 {
        format!("{} {} pending", c.pending, plural(c.pending))
    } else {
        "checks passed".to_string()
    };
    Note::new(
        format!("{}#{}: {outcome}", status.repo, status.number),
        status.title.clone(),
        Some(status.url.clone()),
    )
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "check" } else { "checks" }
}

/// Poll until the PR head is `sha`, since GitHub takes a moment to see a push.
fn await_head(
    ctx: &Ctx,
    pr: &PrRef,
    sha: &str,
    args: &ChecksArgs,
    deadline: Instant,
) -> Result<PrStatus> {
    let short: String = sha.chars().take(8).collect();
    let mut announced = false;
    loop {
        let status = fetch_status(&ctx.client, pr)?;
        if status.head_oid.starts_with(sha) {
            return Ok(status);
        }
        let head: String = status.head_oid.chars().take(8).collect();
        // The head no longer moves, however the PR stood when the wait started.
        if ended(&status) {
            if args.notify {
                notify::send(&note(&status, true));
            }
            return Err(Ended(format!("{pr} {} at {head}, not {short}", status.state)).into());
        }
        if Instant::now() >= deadline {
            return Err(TimedOut(format!(
                "{pr} head is still {head} after {} minutes, not {short}",
                args.timeout
            ))
            .into());
        }
        if !announced {
            let line = format!("#{} head is {head}, waiting for {short}", pr.number);
            say(ctx, &line);
            announced = true;
        }
        std::thread::sleep(Duration::from_secs(args.interval));
    }
}

/// A full or abbreviated commit hash as given, or a revision such as HEAD resolved locally.
fn resolve_sha(rev: &str) -> Result<String> {
    if let Some(sha) = as_sha(rev) {
        return Ok(sha);
    }
    let full = git(&["rev-parse", "--verify", &format!("{rev}^{{commit}}")])
        .with_context(|| format!("{rev:?} is neither a commit hash nor a local revision"))?;
    Ok(full.to_lowercase())
}

/// Lowercased hash when `s` looks like one, at least 4 hex digits as git abbreviates.
fn as_sha(s: &str) -> Option<String> {
    let s = s.trim();
    ((4..=40).contains(&s.len()) && s.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| s.to_lowercase())
}

/// Lines for checks that completed since the last poll. The first poll of a head only notes
/// what is already done, and says how much is left.
fn progress(status: &PrStatus, seen: &mut Option<Seen>, full_ref: bool, tag: bool) -> Vec<String> {
    let id = id(status, full_ref);
    // A lone PR's completions need no prefix, several PRs' do.
    let tag = if tag { format!("{id} ") } else { String::new() };
    let done: HashSet<String> = status
        .checks
        .iter()
        .filter(|c| c.state != State::Pending)
        .map(Check::key)
        .collect();

    let Some(prev) = seen.as_mut().filter(|s| s.head == status.head_oid) else {
        let head: String = status.head_oid.chars().take(8).collect();
        let verb = if seen.is_some() { "moved to" } else { "is" };
        *seen = Some(Seen {
            head: status.head_oid.clone(),
            since: Instant::now(),
            done,
        });
        let left = if status.checks.is_empty() {
            "no checks yet".to_string()
        } else {
            format!("{} checks pending", status.counts.pending)
        };
        return vec![format!("{id} head {verb} {head}, {left}")];
    };

    let mut lines = Vec::new();
    for c in &status.checks {
        if c.state != State::Pending && !prev.done.contains(&c.key()) {
            let took = c
                .seconds
                .map(|s| format!(" ({})", output::duration(s)))
                .unwrap_or_default();
            lines.push(format!("{tag}{:<8} {}{took}", c.state.label(), c.name));
        }
    }
    // A rerun turns a completed check pending again, so it reports once more when it finishes.
    prev.done = done;
    lines
}

/// Done when nothing is pending, unless the PR is still settling after a push.
fn is_settled(status: &PrStatus, waited: Duration) -> bool {
    if status.counts.pending > 0 {
        return false;
    }
    if waited >= SETTLE {
        return true;
    }
    let open = matches!(status.state.as_str(), "open" | "draft");
    !status.checks.is_empty() && !(open && status.mergeable == "unknown")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Repo;
    use crate::wait::exit_status;
    use mockito::{Matcher, Mock, Server};
    use serde_json::{Value, json};

    fn ctx(server: &Server, json: bool) -> Ctx {
        Ctx {
            client: Client::for_tests(&server.url()),
            repo_flag: Some("o/r".into()),
            json,
            yes: true,
        }
    }

    /// The rollup query for PR `owner/name#number`, open, with `nodes` as its checks.
    fn mock_rollup(server: &mut Server, owner: &str, number: u64, nodes: Vec<Value>) -> Mock {
        mock_rollup_in(server, owner, number, "OPEN", nodes)
    }

    /// The same in GitHub's `state`: OPEN, CLOSED, or MERGED.
    fn mock_rollup_in(
        server: &mut Server,
        owner: &str,
        number: u64,
        state: &str,
        nodes: Vec<Value>,
    ) -> Mock {
        let mut pr = header();
        pr["state"] = json!(state);
        pr["last"] = json!({"nodes": [{"commit": {"statusCheckRollup": {"contexts": {
            "pageInfo": {"hasNextPage": false}, "nodes": nodes
        }}}}]});
        server
            .mock("POST", "/graphql")
            .match_body(Matcher::PartialJson(
                json!({"variables": {"owner": owner, "number": number}}),
            ))
            .with_body(json!({"data": {"repository": {"pullRequest": pr}}}).to_string())
            .create()
    }

    fn args(prs: &[&str]) -> ChecksArgs {
        ChecksArgs {
            prs: prs.iter().map(|s| s.to_string()).collect(),
            wait: false,
            interval: 1,
            timeout: 0,
            fail_fast: false,
            notify: false,
            sha: None,
        }
    }

    fn passing() -> Vec<Value> {
        vec![run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS"))]
    }

    #[test]
    fn summary_fails_when_any_check_failed() {
        let mut server = Server::new();
        let ok = mock_rollup(&mut server, "o", 1, passing()).expect(2);
        let bad = mock_rollup(
            &mut server,
            "a",
            2,
            vec![
                run_node("macOS", "Build", "COMPLETED", Some("FAILURE")),
                json!({"__typename": "StatusContext", "context": "ci", "state": "FAILURE"}),
            ],
        )
        .expect(2);
        let err = run(&ctx(&server, false), args(&["1", "a/b#2"]))
            .unwrap_err()
            .to_string();
        assert_eq!(err, "2 checks failed");
        let err = run(&ctx(&server, true), args(&["1", "a/b#2"]))
            .unwrap_err()
            .to_string();
        assert_eq!(err, "2 checks failed");
        ok.assert();
        bad.assert();
    }

    #[test]
    fn summary_passes_without_failures() {
        let mut server = Server::new();
        let m = mock_rollup(&mut server, "o", 1, passing());
        run(&ctx(&server, false), args(&["o/r#1"])).unwrap();
        m.assert();
    }

    #[test]
    fn wait_returns_once_settled() {
        let mut server = Server::new();
        let m = mock_rollup(&mut server, "o", 1, passing());
        let a = ChecksArgs {
            wait: true,
            timeout: 30,
            ..args(&["1"])
        };
        run(&ctx(&server, true), a).unwrap();
        // Settled on the first poll, so there was no second.
        m.assert();
    }

    #[test]
    fn wait_times_out_with_pending_checks() {
        let mut server = Server::new();
        let m = mock_rollup(
            &mut server,
            "o",
            1,
            vec![run_node("Ubuntu", "Build", "QUEUED", None)],
        );
        let a = ChecksArgs {
            wait: true,
            notify: true,
            ..args(&["1"])
        };
        let err = run(&ctx(&server, false), a).unwrap_err().to_string();
        assert_eq!(err, "Timed out after 0 minutes with 1 checks pending");
        let notes = crate::notify::sent();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].title, "o/r#1: 1 check pending");
        m.assert();
    }

    #[test]
    fn a_timeout_exits_apart_from_a_failed_check() {
        let mut server = Server::new();
        mock_rollup(
            &mut server,
            "o",
            1,
            vec![run_node("Ubuntu", "Build", "QUEUED", None)],
        );
        mock_rollup(
            &mut server,
            "o",
            2,
            vec![
                run_node("Ubuntu", "Build", "QUEUED", None),
                run_node("macOS", "Build", "COMPLETED", Some("FAILURE")),
            ],
        );
        let waiting = |pr: &str| ChecksArgs {
            wait: true,
            ..args(&[pr])
        };
        let pending = run(&ctx(&server, true), waiting("1")).unwrap_err();
        assert_eq!(exit_status(&pending), 3);
        // A failed check outranks the checks still pending at the timeout.
        let failed = run(&ctx(&server, true), waiting("2")).unwrap_err();
        assert_eq!(failed.to_string(), "1 check failed");
        assert_eq!(exit_status(&failed), 1);
        // The head never becoming the commit asked for is a timeout too.
        let head = ChecksArgs {
            sha: Some("ffff0000".into()),
            ..args(&["1"])
        };
        assert_eq!(exit_status(&run(&ctx(&server, true), head).unwrap_err()), 3);
    }

    #[test]
    fn wait_fails_fast_on_a_failure() {
        let mut server = Server::new();
        mock_rollup(
            &mut server,
            "o",
            1,
            vec![
                run_node("Ubuntu", "Build", "QUEUED", None),
                run_node("macOS", "Build", "COMPLETED", Some("FAILURE")),
            ],
        );
        mock_rollup(&mut server, "o", 2, passing());
        let a = ChecksArgs {
            wait: true,
            fail_fast: true,
            notify: true,
            timeout: 30,
            ..args(&["1", "2"])
        };
        let err = run(&ctx(&server, true), a).unwrap_err().to_string();
        assert_eq!(err, "1 check failed");
        let titles: Vec<String> = crate::notify::sent().into_iter().map(|n| n.title).collect();
        assert_eq!(titles, ["o/r#1: 1 check failed", "o/r#2: checks passed"]);
    }

    fn queued() -> Vec<Value> {
        vec![run_node("Ubuntu", "Build", "QUEUED", None)]
    }

    /// PR `o/r#number` read as `states` on successive polls, each with its checks, and as the last
    /// one from then on.
    fn polls(server: &mut Server, number: u64, states: Vec<(&str, Vec<Value>)>) -> Vec<Mock> {
        let last = states.len() - 1;
        let to_mock = |(n, (state, nodes)): (usize, (&str, Vec<Value>))| {
            let m = mock_rollup_in(server, "o", number, state, nodes);
            if n < last { m.expect(1) } else { m }
        };
        states.into_iter().enumerate().map(to_mock).collect()
    }

    fn waiting(prs: &[&str]) -> ChecksArgs {
        ChecksArgs {
            wait: true,
            interval: 0,
            timeout: 30,
            ..args(prs)
        }
    }

    #[test]
    fn wait_ends_when_the_pr_is_merged() {
        let mut server = Server::new();
        let ms = polls(
            &mut server,
            1,
            vec![("OPEN", queued()), ("MERGED", queued())],
        );
        let a = ChecksArgs {
            notify: true,
            ..waiting(&["1"])
        };
        let err = run(&ctx(&server, true), a).unwrap_err();
        assert_eq!(err.to_string(), "#1 merged with 1 check pending");
        assert_eq!(exit_status(&err), 5);
        let titles: Vec<String> = crate::notify::sent().into_iter().map(|n| n.title).collect();
        assert_eq!(titles, ["o/r#1: merged"]);
        // Ended at the poll that saw the merge, though the check was still queued.
        ms.iter().for_each(Mock::assert);
    }

    #[test]
    fn a_pr_closed_with_its_checks_done_passes() {
        let mut server = Server::new();
        polls(
            &mut server,
            1,
            vec![("OPEN", queued()), ("CLOSED", passing())],
        );
        run(&ctx(&server, false), waiting(&["1"])).unwrap();
    }

    /// Control: a PR merged before the wait starts is waited on like any other, so a check still
    /// queued runs the wait to its timeout, and its notification tells of its checks.
    #[test]
    fn a_pr_merged_before_the_wait_follows_its_checks() {
        let mut server = Server::new();
        mock_rollup_in(&mut server, "o", 1, "MERGED", queued());
        let a = ChecksArgs {
            notify: true,
            timeout: 0,
            ..waiting(&["1"])
        };
        assert_eq!(exit_status(&run(&ctx(&server, true), a).unwrap_err()), 3);
        let titles: Vec<String> = crate::notify::sent().into_iter().map(|n| n.title).collect();
        assert_eq!(titles, ["o/r#1: 1 check pending"]);
        // and once its checks pass, the wait passes too
        mock_rollup_in(&mut server, "o", 2, "MERGED", passing());
        run(&ctx(&server, true), waiting(&["2"])).unwrap();
    }

    #[test]
    fn a_merged_pr_ends_only_its_own_wait() {
        let mut server = Server::new();
        polls(
            &mut server,
            1,
            vec![("OPEN", queued()), ("MERGED", queued())],
        );
        mock_rollup(&mut server, "o", 2, passing());
        let err = run(&ctx(&server, true), waiting(&["1", "2"])).unwrap_err();
        assert_eq!(err.to_string(), "#1 merged with 1 check pending");
        assert_eq!(exit_status(&err), 5);
        // Control: with the other PR still pending, the wait goes on to its timeout.
        let mut server = Server::new();
        polls(
            &mut server,
            1,
            vec![("OPEN", queued()), ("MERGED", queued())],
        );
        mock_rollup(&mut server, "o", 3, queued());
        let a = ChecksArgs {
            timeout: 0,
            ..waiting(&["1", "3"])
        };
        assert_eq!(exit_status(&run(&ctx(&server, true), a).unwrap_err()), 3);
    }

    /// The exit status counts the checks pending when the PR ended, not when the wait did: here
    /// PR 1's check passes while PR 2's keeps the wait going.
    #[test]
    fn the_exit_keeps_the_checks_pending_at_the_merge() {
        let mut server = Server::new();
        let one = vec![
            ("OPEN", queued()),
            ("MERGED", queued()),
            ("MERGED", passing()),
        ];
        polls(&mut server, 1, one);
        polls(
            &mut server,
            2,
            vec![("OPEN", queued()), ("OPEN", queued()), ("OPEN", passing())],
        );
        let err = run(&ctx(&server, true), waiting(&["1", "2"])).unwrap_err();
        assert_eq!(err.to_string(), "#1 merged with 1 check pending");
        assert_eq!(exit_status(&err), 5);
    }

    #[test]
    fn sha_stops_on_a_merged_pr() {
        let mut server = Server::new();
        let m = mock_rollup_in(&mut server, "o", 1, "MERGED", passing());
        let a = ChecksArgs {
            sha: Some("ffff0000".into()),
            notify: true,
            ..waiting(&["1"])
        };
        let err = run(&ctx(&server, true), a).unwrap_err();
        assert_eq!(err.to_string(), "o/r#1 merged at 1a2b3c4d, not ffff0000");
        assert_eq!(exit_status(&err), 5);
        let titles: Vec<String> = crate::notify::sent().into_iter().map(|n| n.title).collect();
        assert_eq!(titles, ["o/r#1: merged"]);
        m.assert();
    }

    #[test]
    fn sha_waits_for_the_head() {
        let mut server = Server::new();
        let m = mock_rollup(&mut server, "o", 1, passing()).expect(2);
        // The head is 1a2b3c4d5e6f, so an abbreviation of it matches at once.
        let a = ChecksArgs {
            sha: Some("1A2B3C4D".into()),
            ..args(&["1"])
        };
        run(&ctx(&server, false), a).unwrap();
        let a = ChecksArgs {
            sha: Some("ffff0000".into()),
            ..args(&["1"])
        };
        let err = run(&ctx(&server, true), a).unwrap_err().to_string();
        assert_eq!(
            err,
            "o/r#1 head is still 1a2b3c4d after 0 minutes, not ffff0000"
        );
        m.assert();

        let a = ChecksArgs {
            sha: Some("1a2b".into()),
            ..args(&["1", "2"])
        };
        let err = run(&ctx(&server, true), a).unwrap_err().to_string();
        assert_eq!(err, "--sha takes a single PR");
    }

    #[test]
    fn sha_then_wait_polls_the_checks() {
        let mut server = Server::new();
        let m = mock_rollup(&mut server, "o", 1, passing()).expect(2);
        let a = ChecksArgs {
            sha: Some("1a2b3c4d".into()),
            wait: true,
            timeout: 30,
            ..args(&["1"])
        };
        run(&ctx(&server, false), a).unwrap();
        m.assert();
    }

    fn parse_check_run(node: &Value) -> CheckRun {
        serde_json::from_value(node.clone()).unwrap()
    }

    fn parse_status(node: Value) -> StatusContext {
        serde_json::from_value(node).unwrap()
    }

    fn fields(p: &Value) -> StatusFields {
        serde_json::from_value(p.clone()).unwrap()
    }

    fn pr() -> PrRef {
        PrRef {
            repo: Repo::parse("zlib-ng/zlib-ng").unwrap(),
            number: 42,
        }
    }

    fn run_node(name: &str, workflow: &str, status: &str, conclusion: Option<&str>) -> Value {
        json!({
            "__typename": "CheckRun",
            "name": name, "status": status, "conclusion": conclusion,
            "startedAt": "2026-01-01T00:00:00Z",
            "detailsUrl": format!("https://github.com/zlib-ng/zlib-ng/actions/runs/1/job/{name}"),
            "checkSuite": { "workflowRun": {
                "databaseId": 1, "event": "pull_request", "workflow": { "name": workflow }
            }}
        })
    }

    fn header() -> Value {
        json!({
            "title": "Fix thing", "url": "https://github.com/zlib-ng/zlib-ng/pull/42",
            "state": "OPEN", "isDraft": false, "mergeable": "MERGEABLE",
            "mergeStateStatus": "BLOCKED", "reviewDecision": "REVIEW_REQUIRED",
            "headRefOid": "1a2b3c4d5e6f", "commits": { "totalCount": 3 }
        })
    }

    #[test]
    fn states_fold_runs_and_statuses() {
        let runs = [
            run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS")),
            run_node("macOS", "Build", "COMPLETED", Some("FAILURE")),
            run_node("Docs", "Docs", "IN_PROGRESS", None),
            run_node("Fuzz", "Fuzz", "COMPLETED", Some("SKIPPED")),
            run_node("Lint", "Lint", "COMPLETED", Some("NEUTRAL")),
            run_node("Fork", "CI", "COMPLETED", Some("ACTION_REQUIRED")),
        ]
        .iter()
        .map(parse_check_run)
        .collect();
        let statuses = [
            json!({"context": "ci/jenkins", "state": "ERROR", "targetUrl": "https://ci"}),
            json!({"context": "codecov", "state": "PENDING", "targetUrl": null}),
            json!({"context": "license", "state": "SUCCESS", "targetUrl": null}),
        ]
        .map(parse_status);
        let status = build(&pr(), &fields(&header()), runs, &statuses);
        assert_eq!(
            status.counts,
            Counts {
                pass: 2,
                fail: 3,
                pending: 2,
                skipped: 2
            }
        );
        assert_eq!(status.state, "open");
        assert_eq!(status.mergeable, "blocked");
        assert_eq!(status.review.as_deref(), Some("review_required"));
    }

    #[test]
    fn render_lists_failing_then_pending() {
        let runs = [
            run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS")),
            run_node("macOS", "Build", "COMPLETED", Some("FAILURE")),
            run_node("Docs", "Docs", "QUEUED", None),
        ]
        .iter()
        .map(parse_check_run)
        .collect();
        let status = build(&pr(), &fields(&header()), runs, &[]);
        assert_eq!(
            render(&status, false),
            "#42 Fix thing  open  mergeable=blocked  head=1a2b3c4d (3 commits)  review=review_required  checks: 1 pass, 1 fail, 1 pending\n  \
             fail     Build / macOS  https://github.com/zlib-ng/zlib-ng/actions/runs/1/job/macOS\n  \
             pending  Docs / Docs  https://github.com/zlib-ng/zlib-ng/actions/runs/1/job/Docs\n"
        );
    }

    #[test]
    fn draft_conflicting_without_checks() {
        let mut p = header();
        p["isDraft"] = json!(true);
        p["mergeable"] = json!("CONFLICTING");
        p["mergeStateStatus"] = json!("DIRTY");
        p["reviewDecision"] = Value::Null;
        p["commits"]["totalCount"] = json!(1);
        let status = build(&pr(), &fields(&p), Vec::new(), &[]);
        assert_eq!(
            render(&status, true),
            "zlib-ng/zlib-ng#42 Fix thing  draft  mergeable=conflicting  head=1a2b3c4d (1 commit)  checks: none\n"
        );
    }

    #[test]
    fn rerun_supersedes_failed_attempt() {
        let mut failed = run_node("Ubuntu", "Build", "COMPLETED", Some("FAILURE"));
        failed["startedAt"] = json!("2026-01-01T00:00:00Z");
        let mut passed = run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS"));
        passed["startedAt"] = json!("2026-01-01T01:00:00Z");
        let runs = [failed, passed].iter().map(parse_check_run).collect();
        let status = build(&pr(), &fields(&header()), runs, &[]);
        assert_eq!(status.counts.fail, 0);
        assert_eq!(status.counts.pass, 1);
    }

    fn status_of(nodes: &[Value]) -> PrStatus {
        build(
            &pr(),
            &fields(&header()),
            nodes.iter().map(parse_check_run).collect(),
            &[],
        )
    }

    #[test]
    fn progress_reports_each_completion_once() {
        let mut seen = None;
        let running = [
            run_node("Ubuntu", "Build", "IN_PROGRESS", None),
            run_node("macOS", "Build", "COMPLETED", Some("SUCCESS")),
        ];
        assert_eq!(
            progress(&status_of(&running), &mut seen, false, false),
            vec!["#42 head is 1a2b3c4d, 1 checks pending"]
        );

        let mut ubuntu = run_node("Ubuntu", "Build", "COMPLETED", Some("FAILURE"));
        ubuntu["completedAt"] = json!("2026-01-01T00:04:12Z");
        let finished = [
            ubuntu,
            run_node("macOS", "Build", "COMPLETED", Some("SUCCESS")),
        ];
        assert_eq!(
            progress(&status_of(&finished), &mut seen, false, false),
            vec!["fail     Build / Ubuntu (4m12s)"]
        );
        assert!(progress(&status_of(&finished), &mut seen, false, true).is_empty());

        // A push resets what has been reported.
        let mut pushed = status_of(&finished);
        pushed.head_oid = "ffff0000aaaa".to_string();
        assert_eq!(
            progress(&pushed, &mut seen, false, true),
            vec!["#42 head moved to ffff0000, 0 checks pending"]
        );
    }

    #[test]
    fn settling_waits_for_checks_and_mergeability() {
        let done = status_of(&[run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS"))]);
        assert!(is_settled(&done, Duration::ZERO));

        let pending = status_of(&[run_node("Ubuntu", "Build", "QUEUED", None)]);
        assert!(!is_settled(&pending, SETTLE * 10));

        let empty = status_of(&[]);
        assert!(!is_settled(&empty, Duration::ZERO));
        assert!(is_settled(&empty, SETTLE));

        let mut unknown = status_of(&[run_node("Ubuntu", "Build", "COMPLETED", Some("SUCCESS"))]);
        unknown.mergeable = "unknown".to_string();
        assert!(!is_settled(&unknown, Duration::ZERO));
        unknown.state = "merged".to_string();
        assert!(is_settled(&unknown, Duration::ZERO));
    }

    #[test]
    fn sha_detection() {
        assert_eq!(as_sha("1A2B3C4D").as_deref(), Some("1a2b3c4d"));
        assert_eq!(as_sha("abc"), None);
        assert_eq!(as_sha("HEAD"), None);
        assert_eq!(as_sha(&"a".repeat(41)), None);
    }
}
