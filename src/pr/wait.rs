//! Waits until a pull request is merged or closed or gets a review, so a script or an agent can
//! block on what happens to a PR rather than on its checks.

use anyhow::Result;
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

use crate::api::pulls::{Review, user_login};
use crate::api::{Client, PrRef};
use crate::cli::{PrEvent, PrWaitArgs};
use crate::context::Ctx;
use crate::wait::{Feed, Outcome, Wait, finish, poll_until, progress};

/// Something that ended the wait.
#[derive(Debug, PartialEq, Serialize)]
pub struct Happened {
    /// merged, closed, or review
    pub event: &'static str,
    pub number: u64,
    pub title: String,
    /// The PR's link, or the review's.
    pub url: String,
    /// The reviewer, for a review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
    /// approved, changes_requested, commented, or dismissed, for a review.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
}

const ALL: [PrEvent; 3] = [PrEvent::Merged, PrEvent::Closed, PrEvent::Review];

pub fn run(ctx: &Ctx, args: PrWaitArgs) -> Result<()> {
    let pr = ctx.pr(args.pr.as_deref())?;
    let events = if args.events.is_empty() {
        ALL.to_vec()
    } else {
        args.events.clone()
    };
    let wait = Wait {
        interval: Duration::from_secs(args.interval),
        timeout: Duration::from_secs(args.timeout * 60),
        offline: Duration::from_secs(args.offline * 60),
    };
    progress(
        ctx,
        &format!("Waiting for #{} to be {}", pr.number, describe(&events)),
    );
    let outcome = watch(&ctx.client, &pr, &events, &wait)?;
    finish(ctx, outcome, &wait, text)?;
    Ok(())
}

/// The events as words, as in "merged, closed or reviewed".
fn describe(events: &[PrEvent]) -> String {
    let words: Vec<&str> = ALL
        .iter()
        .filter(|e| events.contains(e))
        .map(|e| match e {
            PrEvent::Merged => "merged",
            PrEvent::Closed => "closed",
            PrEvent::Review => "reviewed",
        })
        .collect();
    match words.split_last() {
        Some((last, [])) => last.to_string(),
        Some((last, rest)) => format!("{} or {last}", rest.join(", ")),
        None => String::new(),
    }
}

fn text(h: &Happened) -> String {
    match (&h.author, &h.state) {
        (Some(author), Some(state)) => {
            format!("#{} review by {author}: {state}\n{}", h.number, h.url)
        }
        _ => format!("#{} {}: {}\n{}", h.number, h.event, h.title, h.url),
    }
}

/// Poll `pr` until one of `events` happens: its merge, its close, or a review by someone else
/// that was not there at the first poll. Both reads are conditional, so an unchanged PR costs
/// nothing against the rate limit.
fn watch(
    client: &Client,
    pr: &PrRef,
    events: &[PrEvent],
    wait: &Wait,
) -> Result<Outcome<Happened>> {
    let path = pr.api();
    let (mut pull, mut etag) = (Value::Null, None::<String>);
    let mut reviews = Feed::new(client, format!("{path}/reviews?per_page=100"));
    let me = if events.contains(&PrEvent::Review) {
        client.viewer()?.to_string()
    } else {
        String::new()
    };
    // The reviews there at the first poll, which are not news.
    let mut known: Option<HashSet<u64>> = None;
    poll_until(wait, || {
        let (body, tag) = client.get_if_changed(&path, etag.as_deref())?;
        if let Some(body) = body {
            (pull, etag) = (body, tag);
        }
        let mut found: Vec<Happened> = ended(pr, &pull, events).into_iter().collect();
        if events.contains(&PrEvent::Review) {
            let submitted: Vec<Review> = reviews
                .read()?
                .iter()
                .filter_map(|r| serde_json::from_value::<Review>(r.clone()).ok())
                // A pending review has no submitted_at yet.
                .filter(|r| r.submitted_at.is_some() && user_login(r.user.as_ref()) != me)
                .collect();
            let known = known.get_or_insert_with(|| submitted.iter().map(|r| r.id).collect());
            found.extend(
                submitted
                    .into_iter()
                    .filter(|r| known.insert(r.id))
                    .map(|r| reviewed(pr, &pull, r)),
            );
        }
        Ok(found)
    })
}

/// The PR's merge or close, when `events` asks for it. A merge counts as a close too, and is
/// reported as the merge it is.
fn ended(pr: &PrRef, pull: &Value, events: &[PrEvent]) -> Option<Happened> {
    let merged = pull["merged"].as_bool() == Some(true);
    let closed = pull["state"].as_str() == Some("closed");
    let event =
        if merged && (events.contains(&PrEvent::Merged) || events.contains(&PrEvent::Closed)) {
            "merged"
        } else if closed && !merged && events.contains(&PrEvent::Closed) {
            "closed"
        } else {
            return None;
        };
    Some(Happened {
        event,
        number: pr.number,
        title: pull["title"].as_str().unwrap_or_default().to_string(),
        url: pull["html_url"].as_str().unwrap_or_default().to_string(),
        author: None,
        state: None,
    })
}

fn reviewed(pr: &PrRef, pull: &Value, r: Review) -> Happened {
    Happened {
        event: "review",
        number: pr.number,
        title: pull["title"].as_str().unwrap_or_default().to_string(),
        url: r.html_url,
        author: Some(user_login(r.user.as_ref())),
        state: Some(r.state.to_lowercase()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Repo;
    use mockito::{Matcher, Mock, Server};
    use serde_json::json;

    fn pr() -> PrRef {
        PrRef {
            repo: Repo::parse("o/r").unwrap(),
            number: 7,
        }
    }

    /// Polls with no pause, giving up after `ms` milliseconds.
    fn wait(ms: u64) -> Wait {
        Wait {
            interval: Duration::ZERO,
            timeout: Duration::from_millis(ms),
            offline: Duration::ZERO,
        }
    }

    fn pull(state: &str, merged: bool) -> Value {
        json!({"number": 7, "title": "Fix thing", "html_url": "https://github.com/o/r/pull/7",
               "state": state, "merged": merged})
    }

    fn review(id: u64, login: &str, state: &str) -> Value {
        let submitted = (state != "PENDING").then_some("2026-01-01T00:00:00Z");
        json!({"id": id, "user": {"login": login}, "state": state, "body": "",
               "html_url": format!("https://github.com/o/r/pull/7#pullrequestreview-{id}"),
               "submitted_at": submitted})
    }

    /// The PR read as each of `bodies` on successive polls, and as the last one from then on.
    fn pulls(server: &mut Server, bodies: Vec<Value>) -> Vec<Mock> {
        let last = bodies.len() - 1;
        let mut mocks = Vec::new();
        for (n, body) in bodies.into_iter().enumerate() {
            let m = server
                .mock("GET", "/repos/o/r/pulls/7")
                .with_body(body.to_string())
                .expect_at_least(1);
            mocks.push(if n < last { m.expect(1) } else { m }.create());
        }
        mocks
    }

    /// The reviews listed as each of `lists` on successive polls, and as the last one from then
    /// on, with the viewer `me`.
    fn reviews(server: &mut Server, lists: Vec<Vec<Value>>) -> Vec<Mock> {
        let viewer = server
            .mock("POST", "/graphql")
            .match_body(Matcher::Regex(r"query \{ viewer".into()))
            .with_body(json!({"data": {"viewer": {"login": "me"}}}).to_string())
            .create();
        let last = lists.len() - 1;
        let mut mocks = vec![viewer];
        for (n, list) in lists.into_iter().enumerate() {
            let m = server
                .mock("GET", "/repos/o/r/pulls/7/reviews")
                .match_query(Matcher::UrlEncoded("per_page".into(), "100".into()))
                .with_body(Value::Array(list).to_string())
                .expect_at_least(1);
            mocks.push(if n < last { m.expect(1) } else { m }.create());
        }
        mocks
    }

    fn found(outcome: Outcome<Happened>) -> Vec<String> {
        match outcome {
            Outcome::Found(found) => found.iter().map(text).collect(),
            other => panic!("expected events, got {other:?}"),
        }
    }

    #[test]
    fn a_merge_ends_the_wait() {
        let mut server = Server::new();
        let ms = pulls(&mut server, vec![pull("open", false), pull("closed", true)]);
        reviews(&mut server, vec![vec![]]);
        let client = Client::for_tests(&server.url());
        let outcome = watch(&client, &pr(), &ALL, &wait(60_000)).unwrap();
        assert_eq!(
            found(outcome),
            ["#7 merged: Fix thing\nhttps://github.com/o/r/pull/7"]
        );
        ms.iter().for_each(Mock::assert);
    }

    /// A PR merged before the wait ends it at the first poll, and a merge counts as a close.
    #[test]
    fn a_pr_already_merged_ends_the_wait_at_once() {
        let mut server = Server::new();
        let m = server
            .mock("GET", "/repos/o/r/pulls/7")
            .with_body(pull("closed", true).to_string())
            .expect(1)
            .create();
        let client = Client::for_tests(&server.url());
        let outcome = watch(&client, &pr(), &[PrEvent::Closed], &wait(60_000)).unwrap();
        assert_eq!(
            found(outcome),
            ["#7 merged: Fix thing\nhttps://github.com/o/r/pull/7"]
        );
        m.assert();
    }

    /// A PR closed without a merge ends a wait for the close, not one for the merge, as it may be
    /// reopened and merged yet. Neither reads the reviews, which no mock serves.
    #[test]
    fn a_close_ends_only_a_wait_for_the_close() {
        let mut server = Server::new();
        pulls(&mut server, vec![pull("closed", false)]);
        let client = Client::for_tests(&server.url());
        let outcome = watch(&client, &pr(), &[PrEvent::Closed], &wait(60_000)).unwrap();
        assert_eq!(
            found(outcome),
            ["#7 closed: Fix thing\nhttps://github.com/o/r/pull/7"]
        );
        let outcome = watch(&client, &pr(), &[PrEvent::Merged], &wait(30)).unwrap();
        assert_eq!(outcome, Outcome::TimedOut);
    }

    /// Only a review that arrives during the wait ends it: not one there at the first poll, a
    /// pending one, or the viewer's own. After a 304 the PR keeps the body read before.
    #[test]
    fn a_new_review_by_someone_else_ends_the_wait() {
        let mut server = Server::new();
        let first = server
            .mock("GET", "/repos/o/r/pulls/7")
            .match_header("if-none-match", Matcher::Missing)
            .with_header("ETag", "\"a\"")
            .with_body(pull("open", false).to_string())
            .expect(1)
            .create();
        let unchanged = server
            .mock("GET", "/repos/o/r/pulls/7")
            .match_header("if-none-match", "\"a\"")
            .with_status(304)
            .expect(1)
            .create();
        let before = vec![review(1, "bob", "APPROVED")];
        let after = vec![
            review(1, "bob", "APPROVED"),
            review(2, "carol", "PENDING"),
            review(3, "me", "COMMENTED"),
            review(4, "coderabbitai[bot]", "COMMENTED"),
        ];
        reviews(&mut server, vec![before, after]);
        let client = Client::for_tests(&server.url());
        let Outcome::Found(events) =
            watch(&client, &pr(), &[PrEvent::Review], &wait(60_000)).unwrap()
        else {
            panic!("expected a review");
        };
        assert_eq!(
            events.iter().map(text).collect::<Vec<_>>(),
            ["#7 review by coderabbitai[bot]: commented\n\
              https://github.com/o/r/pull/7#pullrequestreview-4"]
        );
        // read on the first poll, as the second got a 304
        assert_eq!(events[0].title, "Fix thing");
        first.assert();
        unchanged.assert();
    }

    /// Control: reviews there when the wait starts, and the viewer's own, never end it.
    #[test]
    fn old_and_own_reviews_do_not_end_the_wait() {
        let mut server = Server::new();
        pulls(&mut server, vec![pull("open", false)]);
        let old = vec![review(1, "bob", "APPROVED")];
        let own = vec![review(1, "bob", "APPROVED"), review(2, "me", "COMMENTED")];
        reviews(&mut server, vec![old, own]);
        let client = Client::for_tests(&server.url());
        let outcome = watch(&client, &pr(), &ALL, &wait(30)).unwrap();
        assert_eq!(outcome, Outcome::TimedOut);
    }

    #[test]
    fn the_progress_line_names_the_events() {
        assert_eq!(describe(&ALL), "merged, closed or reviewed");
        assert_eq!(
            describe(&[PrEvent::Review, PrEvent::Merged]),
            "merged or reviewed"
        );
        assert_eq!(describe(&[PrEvent::Closed]), "closed");
    }
}
