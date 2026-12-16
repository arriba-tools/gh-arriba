use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::json;

use crate::api::pulls::{
    self, Artifact, IssueComment, PrInfo, Review, Thread, fetch_pr, fetch_threads, user_login,
};
use crate::cli::DumpArgs;
use crate::context::Ctx;
use crate::pr::threads::line_span;

/// Width of the item prefix column, so bodies line up under it.
const PREFIX: usize = 8;

pub fn run(ctx: &Ctx, args: DumpArgs) -> Result<()> {
    let pr = ctx.pr(args.pr.as_deref())?;
    let info = fetch_pr(&ctx.client, &pr)?;
    let comments = pulls::issue_comments(&ctx.client, &pr)?;
    let reviews = pulls::reviews(&ctx.client, &pr)?;
    let threads = fetch_threads(&ctx.client, &pr)?.threads;

    let artifacts = if args.artifacts {
        pulls::artifacts(&ctx.client, &pr)?
    } else {
        Vec::new()
    };
    let items = collect(&info, &comments, &reviews, threads, artifacts)?;

    let text = if ctx.json {
        serde_json::to_string_pretty(&json!({ "pr": info, "items": items }))? + "\n"
    } else {
        render(&info, &items)
    };

    match &args.out {
        Some(path) => {
            std::fs::write(path, &text)
                .with_context(|| format!("Failed to write {}", path.display()))?;
            eprintln!("wrote {} items to {}", items.len(), path.display());
        }
        None => print!("{text}"),
    }
    Ok(())
}

#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum Item {
    Comment {
        at: DateTime<Utc>,
        author: String,
        url: String,
        body: String,
    },
    Review {
        at: DateTime<Utc>,
        author: String,
        state: String,
        url: String,
        body: String,
    },
    Thread {
        at: DateTime<Utc>,
        state: String,
        #[serde(flatten)]
        thread: Thread,
    },
    Artifact {
        at: DateTime<Utc>,
        author: String,
        number: u64,
        name: String,
        #[serde(rename = "type")]
        format: String,
        url: String,
        commit_oid: Option<String>,
        association: &'static str,
        #[serde(skip_serializing_if = "Option::is_none")]
        review_url: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        body: Option<String>,
    },
}

impl Item {
    fn artifact(a: Artifact, pr: &PrInfo, items: &[Item]) -> Self {
        let association = match a.commit_oid.as_deref() {
            None => "unassociated",
            Some(oid) if oid == pr.head_oid => "head",
            Some(_) => "other",
        };
        // Copilot can publish the same Markdown in a review and an artifact.
        let mut body = (a.kind == "generic").then(|| text(&a.body));
        let review_url = body.as_ref().and_then(|b| {
            items.iter().find_map(|item| match item {
                Item::Review { url, body, .. } if body == b => Some(url.clone()),
                _ => None,
            })
        });
        if review_url.is_some() {
            body = None;
        }
        Self::Artifact {
            at: a.updated_at,
            author: user_login(a.creator.as_ref()),
            number: a.number,
            name: a.name,
            format: a.kind,
            url: format!("{}/artifacts/{}", pr.url, a.number),
            commit_oid: a.commit_oid,
            association,
            review_url,
            body,
        }
    }

    fn at(&self) -> DateTime<Utc> {
        match self {
            Item::Comment { at, .. }
            | Item::Review { at, .. }
            | Item::Thread { at, .. }
            | Item::Artifact { at, .. } => *at,
        }
    }
}

/// Collect the public discussion, leaving out drafts and empty wrapper reviews.
fn collect(
    pr: &PrInfo,
    comments: &[IssueComment],
    reviews: &[Review],
    threads: Vec<Thread>,
    artifacts: Vec<Artifact>,
) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    for c in comments {
        items.push(Item::Comment {
            at: c.created_at,
            author: user_login(c.user.as_ref()),
            url: text(&c.html_url),
            body: text(&c.body),
        });
    }
    for r in reviews {
        let state = text(&r.state);
        let body = text(&r.body);
        // Pending reviews are private drafts. Empty COMMENTED reviews only wrap inline comments,
        // which appear under their threads.
        if state == "PENDING" || (state == "COMMENTED" && body.trim().is_empty()) {
            continue;
        }
        items.push(Item::Review {
            at: r.submitted_at.context("submitted_at missing")?,
            author: user_login(r.user.as_ref()),
            state,
            url: text(&r.html_url),
            body,
        });
    }
    for t in threads {
        let Some(first) = t.starter() else {
            continue;
        };
        let state = if t.resolved {
            "resolved"
        } else if t.outdated {
            "outdated"
        } else {
            "OPEN"
        };
        items.push(Item::Thread {
            at: first.created_at,
            state: state.to_string(),
            thread: t,
        });
    }
    for artifact in artifacts {
        items.push(Item::artifact(artifact, pr, &items));
    }
    items.sort_by_key(Item::at);
    Ok(items)
}

fn text(s: &str) -> String {
    s.replace("\r\n", "\n")
}

/// Render items so each starts at column 0 with a fixed prefix and bodies sit under `| `.
fn render(pr: &PrInfo, items: &[Item]) -> String {
    let mut out = String::new();
    let state = if pr.draft {
        format!("{} draft", pr.state)
    } else {
        pr.state.clone()
    };
    line(
        &mut out,
        "pr",
        &format!(
            "#{} {} ({state}) by {}  {} <- {}  {}",
            pr.number, pr.title, pr.author, pr.base_ref, pr.head_ref, pr.url
        ),
    );
    body(&mut out, &pr.body);

    for item in items {
        match item {
            Item::Comment {
                at,
                author,
                url,
                body: b,
            } => {
                line(
                    &mut out,
                    "comment",
                    &format!("{} {author}  {url}", stamp(at)),
                );
                body(&mut out, b);
            }
            Item::Review {
                at,
                author,
                state,
                url,
                body: b,
            } => {
                line(
                    &mut out,
                    "review",
                    &format!("{} {author} {state}  {url}", stamp(at)),
                );
                body(&mut out, b);
            }
            Item::Artifact {
                at,
                author,
                name,
                format,
                url,
                association,
                commit_oid,
                review_url,
                body: b,
                ..
            } => {
                let commit = match commit_oid {
                    Some(oid) => format!("{association} {oid:.12}"),
                    None => association.to_string(),
                };
                line(
                    &mut out,
                    "artifact ",
                    &format!("{} {author}  {name} ({format}, {commit})  {url}", stamp(at)),
                );
                if let Some(review) = review_url {
                    line(&mut out, "", &format!("same as review {review}"));
                }
                if let Some(b) = b {
                    body(&mut out, b);
                }
            }
            Item::Thread { state, thread, .. } => {
                line(
                    &mut out,
                    "thread",
                    &format!(
                        "{state} {}:{} {}",
                        thread.path,
                        line_span(thread),
                        thread.id
                    ),
                );
                for c in &thread.comments {
                    line(
                        &mut out,
                        "",
                        &format!("{} {}  {}", stamp(&c.created_at), c.author, c.url),
                    );
                    body(&mut out, &c.body.replace("\r\n", "\n"));
                }
            }
        }
    }
    out
}

fn line(out: &mut String, prefix: &str, rest: &str) {
    out.push_str(&format!("{prefix:<PREFIX$}{rest}\n"));
}

fn body(out: &mut String, text: &str) {
    for l in text.trim().lines() {
        out.push_str(&format!("{:<PREFIX$}| {l}\n", ""));
    }
}

fn stamp(at: &DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Client;
    use crate::api::pulls::Comment;
    use mockito::{Matcher, Server};
    use serde::de::DeserializeOwned;
    use serde_json::Value;

    fn ctx(server: &Server, json: bool) -> Ctx {
        Ctx {
            client: Client::for_tests(&server.url()),
            repo_flag: Some("o/r".into()),
            json,
            yes: true,
        }
    }

    /// Mocks for every call `pr dump` makes on o/r#7.
    fn mock_pr(server: &mut Server) {
        server
            .mock("POST", "/graphql")
            .match_body(Matcher::Regex("isCrossRepository".into()))
            .with_body(
                json!({"data": {"repository": {"pullRequest": {
                    "id": "PR_7", "number": 7, "title": "Fix it", "url": "u", "state": "OPEN",
                    "isDraft": true, "body": "Why.", "createdAt": "2026-01-01T00:00:00Z",
                    "author": {"login": "alice"}, "baseRefName": "main", "headRefName": "fix",
                    "headRefOid": "abc"
                }}}})
                .to_string(),
            )
            .create();
        server
            .mock("GET", "/repos/o/r/issues/7/comments")
            .match_query(Matcher::Any)
            .with_body(
                r#"[{"user": {"login": "carol"}, "created_at": "2026-01-03T00:00:00Z",
                     "html_url": "c", "body": "Thanks"}]"#,
            )
            .create();
        server
            .mock("GET", "/repos/o/r/pulls/7/reviews")
            .match_query(Matcher::Any)
            .with_body(
                r#"[{"id": 1, "user": {"login": "bob"}, "state": "CHANGES_REQUESTED",
                     "submitted_at": "2026-01-04T00:00:00Z", "html_url": "r", "body": "No."}]"#,
            )
            .create();
        server
            .mock("POST", "/graphql")
            .match_body(Matcher::Regex("reviewThreads".into()))
            .with_body(
                json!({"data": {"repository": {"pullRequest": {
                    "id": "PR_7", "headRefOid": "abc",
                    "reviewThreads": {"pageInfo": {"hasNextPage": false}, "nodes": [
                        {"id": "PRRT_1", "isResolved": true, "path": "a.c", "line": 3,
                         "comments": {"nodes": [{"databaseId": 9, "body": "Fix\r\nthis",
                            "createdAt": "2026-01-02T00:00:00Z", "url": "t",
                            "author": {"login": "bob"}}]}},
                        {"id": "PRRT_2", "isOutdated": true, "path": "b.c", "line": null,
                         "originalLine": 5, "comments": {"nodes": []}}
                    ]}
                }}}})
                .to_string(),
            )
            .create();
    }

    fn out_path(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("gh-arriba-dump-{tag}-{}.txt", std::process::id()))
    }

    #[test]
    fn dump_writes_the_conversation_in_order() {
        let mut server = Server::new();
        mock_pr(&mut server);
        let path = out_path("text");
        let args = DumpArgs {
            artifacts: false,
            pr: Some("7".into()),
            out: Some(path.clone()),
        };
        run(&ctx(&server, false), args).unwrap();
        let written = std::fs::read_to_string(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        // A thread without comments is left out.
        let expected = "\
pr      #7 Fix it (OPEN draft) by alice  main <- fix  u
        | Why.
thread  resolved a.c:3 PRRT_1
        2026-01-02T00:00:00Z bob  t
        | Fix
        | this
comment 2026-01-03T00:00:00Z carol  c
        | Thanks
review  2026-01-04T00:00:00Z bob CHANGES_REQUESTED  r
        | No.
";
        assert_eq!(written, expected);
    }

    #[test]
    fn dump_as_json() {
        let mut server = Server::new();
        mock_pr(&mut server);
        let path = out_path("json");
        let args = DumpArgs {
            artifacts: false,
            pr: Some("o/r#7".into()),
            out: Some(path.clone()),
        };
        run(&ctx(&server, true), args).unwrap();
        let written: Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        std::fs::remove_file(&path).unwrap();
        assert_eq!(written["pr"]["number"], 7);
        let kinds: Vec<&str> = written["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|i| i["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["thread", "comment", "review"]);
        assert_eq!(written["items"][0]["state"], "resolved");
        assert_eq!(written["items"][0]["path"], "a.c");
    }

    #[test]
    fn dump_includes_latest_artifacts_without_html_or_repeated_reviews() {
        let mut server = Server::new();
        mock_pr(&mut server);
        let first = server
            .mock(
                "GET",
                "/repos/o/r/pulls/7/artifacts?commit_oid=all&per_page=100",
            )
            .with_header("Link", &format!("<{}/page2>; rel=\"next\"", server.url()))
            .with_body(
                json!([{
                    "number": 1, "name": "Review", "type": "generic", "body": "No.",
                    "updated_at": "2026-01-05T00:00:00Z", "commit_oid": null
                }])
                .to_string(),
            )
            .expect(2)
            .create();
        let next = server.mock("GET", "/page2")
            .with_body(json!([{
                "number": 2, "name": "Tour", "type": "embedded_html", "body": "<html>large</html>",
                "updated_at": "2026-01-01T01:00:00Z", "commit_oid": "def"
            }, {
                "number": 3, "name": "Notes", "type": "generic", "body": "One\r\nTwo",
                "updated_at": "2026-01-03T01:00:00Z", "creator": {"login": "sam"}, "commit_oid": "abc"
            }]).to_string())
            .expect(2)
            .create();
        let path = out_path("artifacts");
        let dump = |json| {
            let args = DumpArgs {
                pr: Some("7".into()),
                out: Some(path.clone()),
                artifacts: true,
            };
            run(&ctx(&server, json), args).unwrap();
            std::fs::read_to_string(&path).unwrap()
        };
        let written = dump(false);
        assert!(written.contains("Tour (embedded_html, other def)  u/artifacts/2"));
        assert!(written.contains("sam  Notes (generic, head abc)"));
        assert!(written.contains("same as review r"));
        assert_eq!(written.matches("No.").count(), 1);
        assert!(!written.contains("<html>"));
        let json: Value = serde_json::from_str(&dump(true)).unwrap();
        let items = &json["items"];
        assert_eq!(items[0]["kind"], "artifact");
        assert_eq!(items[0]["association"], "other");
        assert!(items[0].get("body").is_none());
        assert_eq!(items[3]["body"], "One\nTwo");
        assert_eq!(items[5]["association"], "unassociated");
        assert_eq!(items[5]["review_url"], "r");
        assert!(items[5].get("body").is_none());
        first.assert();
        next.assert();
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn dump_to_stdout_and_unwritable_paths() {
        let mut server = Server::new();
        mock_pr(&mut server);
        let c = ctx(&server, false);
        let args = DumpArgs {
            artifacts: false,
            pr: Some("7".into()),
            out: None,
        };
        run(&c, args).unwrap();
        let dir = std::env::temp_dir();
        let args = DumpArgs {
            artifacts: false,
            pr: Some("7".into()),
            out: Some(dir.clone()),
        };
        let err = run(&c, args).unwrap_err().to_string();
        assert_eq!(err, format!("Failed to write {}", dir.display()));
    }

    #[test]
    fn submitted_reviews_need_a_time() {
        let reviews = vec![json!({"id": 1, "state": "APPROVED", "body": ""})];
        let err = collect(&info(), &[], &parse(reviews), vec![], vec![]).unwrap_err();
        assert_eq!(err.to_string(), "submitted_at missing");
    }

    fn parse<T: DeserializeOwned>(values: Vec<Value>) -> Vec<T> {
        values
            .into_iter()
            .map(|v| serde_json::from_value(v).unwrap())
            .collect()
    }

    fn info() -> PrInfo {
        PrInfo {
            node_id: "PR_1".into(),
            number: 7,
            title: "Fix it".into(),
            url: "https://github.com/o/r/pull/7".into(),
            state: "OPEN".into(),
            draft: false,
            body: "Line one\r\nLine two".replace("\r\n", "\n"),
            author: "alice".into(),
            created_at: "2026-01-01T00:00:00Z".parse().unwrap(),
            base_ref: "main".into(),
            head_ref: "fix".into(),
            head_oid: "abc".into(),
            head_repo: Some("o/r".into()),
            cross_repository: false,
        }
    }

    fn thread() -> Thread {
        Thread {
            id: "PRRT_1".into(),
            path: "a.c".into(),
            line: Some(4),
            start_line: Some(2),
            original_line: Some(4),
            original_start_line: Some(2),
            side: "RIGHT".into(),
            resolved: false,
            outdated: false,
            comments: vec![Comment {
                id: 9,
                node_id: "PRRC_9".into(),
                author: "bob".into(),
                bot: false,
                body: "Rename this.".into(),
                created_at: "2026-01-02T00:00:00Z".parse().unwrap(),
                url: "https://github.com/o/r/pull/7#discussion_r9".into(),
            }],
        }
    }

    #[test]
    fn collect_sorts_and_skips_wrapper_reviews() {
        let comments = vec![json!({
            "user": {"login": "carol"}, "created_at": "2026-01-03T00:00:00Z",
            "html_url": "c", "body": "Thanks"
        })];
        let reviews = vec![
            json!({"user": {"login": "bob"}, "submitted_at": "2026-01-02T00:00:01Z",
                   "state": "COMMENTED", "html_url": "r1", "body": ""}),
            json!({"user": {"login": "bob"}, "submitted_at": "2026-01-04T00:00:00Z",
                   "state": "APPROVED", "html_url": "r2", "body": ""}),
            json!({"user": {"login": "me"}, "state": "PENDING", "html_url": "r3", "body": "x"}),
        ];
        let items = collect(
            &info(),
            &parse(comments),
            &parse(reviews),
            vec![thread()],
            vec![],
        )
        .unwrap();
        let kinds: Vec<&str> = items
            .iter()
            .map(|i| match i {
                Item::Comment { .. } => "comment",
                Item::Review { .. } => "review",
                Item::Thread { .. } => "thread",
                Item::Artifact { .. } => "artifact",
            })
            .collect();
        assert_eq!(kinds, ["thread", "comment", "review"]);
    }

    #[test]
    fn render_prefixes_every_item_and_body_line() {
        let comments = vec![json!({
            "user": {"login": "carol"}, "created_at": "2026-01-03T00:00:00Z",
            "html_url": "https://c", "body": "Thanks\r\nagain"
        })];
        let items = collect(&info(), &parse(comments), &[], vec![thread()], vec![]).unwrap();
        let out = render(&info(), &items);
        let expected = "\
pr      #7 Fix it (OPEN) by alice  main <- fix  https://github.com/o/r/pull/7
        | Line one
        | Line two
thread  OPEN a.c:2-4 PRRT_1
        2026-01-02T00:00:00Z bob  https://github.com/o/r/pull/7#discussion_r9
        | Rename this.
comment 2026-01-03T00:00:00Z carol  https://c
        | Thanks
        | again
";
        assert_eq!(out, expected);
    }
}
