//! Upload images for use inline in comments, or with --gist any files, and print the markdown that
//! shows or links them.

use anyhow::{Context, Result, anyhow, bail};
use reqwest::Url;
use serde::Serialize;
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::api::attachments;
use crate::api::gists::{Gist, GistClient};
use crate::cli::UploadArgs;
use crate::context::{self, Ctx, git_in};
use crate::output;

/// Git config under which gh answers for the credentials of a gist's remote.
const GIT_CREDENTIALS: [&str; 4] = [
    "-c",
    "credential.helper=",
    "-c",
    "credential.helper=!gh auth git-credential",
];

/// Largest image GitHub takes for use in a comment.
const MAX_IMAGE_BYTES: u64 = 10 * 1024 * 1024;

/// Largest file GitHub takes in a push, which bounds a file that is not an image in a gist.
const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;

/// Content type the endpoint expects for each image extension.
const CONTENT_TYPES: &[(&str, &str)] = &[
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("svg", "image/svg+xml"),
];

/// A local file checked for upload: an image, or with --gist any file.
#[derive(Debug, PartialEq)]
struct Image {
    /// The path as the user wrote it.
    path: String,
    /// File name the upload is stored under.
    name: String,
    /// The image's content type, or none for a file that is not an image, which is linked.
    content_type: Option<&'static str>,
    alt: String,
}

#[derive(Debug, Serialize)]
struct Uploaded {
    path: String,
    url: String,
    markdown: String,
    /// Whether a signed-out visitor can open the URL, when --check-public asked.
    #[serde(skip_serializing_if = "Option::is_none")]
    public: Option<bool>,
}

pub fn run(ctx: &Ctx, args: UploadArgs) -> Result<()> {
    // An upload cannot be undone, so every file is checked before the first one is sent.
    let images = args
        .files
        .iter()
        .map(|a| Image::from_arg(a, args.gist.is_some()))
        .collect::<Result<Vec<_>>>()?;
    if let Some(gist) = &args.gist {
        let mut uploaded = to_gist(ctx, gist, &images)?;
        let mut closed = Vec::new();
        for u in &mut uploaded {
            if args.check_public {
                closed.extend(check_public(ctx, u));
            }
        }
        if ctx.json {
            output::print_json(&uploaded)?;
        } else {
            for u in &uploaded {
                println!("{}", u.markdown);
            }
        }
        return match closed.is_empty() {
            true => Ok(()),
            false => Err(not_public(&closed, false)),
        };
    }
    let id = attachments::target(&ctx.client, &ctx.repo()?)?;

    // What uploaded before a failure is still reported, since nothing else records its URL.
    let mut uploaded = Vec::new();
    let mut failure = None;
    let mut closed = Vec::new();
    for image in &images {
        match image.upload(ctx, id) {
            Ok(mut u) => {
                if args.check_public {
                    closed.extend(check_public(ctx, &mut u));
                }
                if !ctx.json {
                    println!("{}", u.markdown);
                }
                uploaded.push(u);
            }
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    if ctx.json {
        output::print_json(&uploaded)?;
    }
    match failure {
        Some(e) => Err(e),
        None if !closed.is_empty() => Err(not_public(&closed, true)),
        None => Ok(()),
    }
}

/// Record whether a signed-out visitor can open the upload's URL. Returns the file and the
/// reason when one cannot.
fn check_public(ctx: &Ctx, u: &mut Uploaded) -> Option<String> {
    let reason = match ctx.client.public_status(&u.url) {
        Ok(status) if (200..300).contains(&status) => None,
        Ok(status) => Some(format!("HTTP {status}")),
        Err(e) => Some(format!("{e:#}")),
    };
    u.public = Some(reason.is_none());
    reason.map(|r| format!("{} ({r})", u.path))
}

/// The error for uploads a signed-out visitor cannot open. Their URLs were printed, since an
/// upload cannot be undone.
fn not_public(closed: &[String], repository: bool) -> anyhow::Error {
    let hint = match repository {
        true => {
            ". An image of a private repository shows only to its readers, and --gist shares one by link"
        }
        false => "",
    };
    anyhow!(
        "Signed-out visitors cannot open {}{hint}",
        closed.join(", ")
    )
}

impl Image {
    /// Check one `FILE[#ALT]` argument. `any` takes a file that is not an image, as a gist does.
    fn from_arg(arg: &str, any: bool) -> Result<Self> {
        let (path, alt) = split_file_arg(arg);
        if path.is_empty() {
            bail!("Pass a path to an image");
        }
        let meta = fs::metadata(path).with_context(|| format!("Cannot read {path}"))?;
        if meta.is_dir() {
            bail!("{path} is a directory");
        }
        // A named pipe passes metadata, then blocks the read forever.
        if !meta.is_file() {
            bail!("{path} is not a regular file");
        }
        // An empty file uploads, then renders broken.
        if meta.len() == 0 {
            bail!("{path} is empty");
        }

        let file = Path::new(path);
        let ext = file
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let content_type = CONTENT_TYPES
            .iter()
            .find(|(e, _)| *e == ext)
            .map(|&(_, t)| t);
        match content_type {
            Some(_) if meta.len() > MAX_IMAGE_BYTES => {
                bail!("{path} is over the 10 MiB limit for images")
            }
            None if !any => {
                let supported: Vec<&str> = CONTENT_TYPES.iter().map(|(e, _)| *e).collect();
                bail!(
                    "{path} is not a supported image (supported: {}), and other files upload only with --gist",
                    supported.join(", ")
                );
            }
            None if meta.len() > MAX_FILE_BYTES => {
                bail!("{path} is over the 100 MiB limit for a file in a push")
            }
            _ => {}
        }
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .with_context(|| format!("{path} has no file name"))?;
        let alt = match (alt.is_empty(), content_type) {
            (false, _) => alt.to_string(),
            (true, Some(_)) => default_alt(&name),
            (true, None) => name.clone(),
        };
        Ok(Self {
            path: path.to_string(),
            name,
            content_type,
            alt,
        })
    }

    fn upload(&self, ctx: &Ctx, repository_id: u64) -> Result<Uploaded> {
        let bytes = fs::read(&self.path).with_context(|| format!("Cannot read {}", self.path))?;
        let content_type = self
            .content_type
            .with_context(|| format!("{} is not an image", self.path))?;
        let url = attachments::upload(&ctx.client, repository_id, &self.name, content_type, bytes)?;
        Ok(Uploaded {
            path: self.path.clone(),
            markdown: self.markdown(&url),
            url,
            public: None,
        })
    }

    /// An image shows inline, and any other file is a link to it.
    fn markdown(&self, url: &str) -> String {
        let text = escape_alt(&self.alt);
        match self.content_type {
            Some(_) => format!("![{text}]({url})"),
            None => format!("[{text}]({url})"),
        }
    }
}

/// Split `FILE#ALT`. A path that exists wins over the delimiter, since `#` is legal in file
/// names, and the longest existing prefix wins among several hashes.
fn split_file_arg(arg: &str) -> (&str, &str) {
    if Path::new(arg).exists() {
        return (arg, "");
    }
    let mut end = arg.len();
    while let Some(i) = arg[..end].rfind('#').filter(|&i| i > 0) {
        if Path::new(&arg[..i]).exists() {
            return (&arg[..i], &arg[i + 1..]);
        }
        end = i;
    }
    // Nothing exists, so split at the last hash to name the path a reader would expect.
    match arg.rfind('#').filter(|&i| i > 0) {
        Some(i) => (&arg[..i], &arg[i + 1..]),
        None => (arg, ""),
    }
}

/// Alt text the web uploader gives a file, its name without the extension and with dots as spaces.
fn default_alt(name: &str) -> String {
    let stem = Path::new(name)
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    stem.replace('.', " ")
}

/// Alt text that cannot close the image syntax early or span lines.
fn escape_alt(alt: &str) -> String {
    alt.replace('\\', r"\\")
        .replace('[', r"\[")
        .replace(']', r"\]")
        .replace(['\r', '\n'], " ")
}

/// Push the files into the viewer's gist `arg` in one commit, and link each by its raw URL.
fn to_gist(ctx: &Ctx, arg: &str, images: &[Image]) -> Result<Vec<Uploaded>> {
    // A gist is one flat directory, so two files of one name would land on the same file.
    let mut names = HashSet::new();
    if let Some(image) = images.iter().find(|i| !names.insert(i.name.as_str())) {
        bail!(
            "Two files are named {}, and a gist holds one file per name",
            image.name
        );
    }
    let id = gist_id(arg)?;
    let gist = GistClient::new(&ctx.client).get_gist(&id)?;
    let owner = gist.owner.as_ref().map_or("", |o| o.login.as_str());
    // Only the owner can push, and this says why where a refused push would not.
    if !owner.eq_ignore_ascii_case(ctx.client.viewer()?) {
        bail!("Gist {id} belongs to {owner}, and only your own gists take uploads");
    }
    let remote = gist
        .git_push_url
        .as_deref()
        .context("GitHub returned no git URL for the gist")?;
    let base = raw_base(&gist)?;

    let checkout = Checkout::new(&id);
    let path = checkout
        .0
        .to_str()
        .context("The temporary directory is not UTF-8")?;
    git_remote(None, &["clone", "--quiet", "--depth", "1", remote, path])?;
    if commit(&checkout.0, images)? {
        git_remote(Some(&checkout.0), &["push", "--quiet", "origin", "HEAD"])?;
    }

    images
        .iter()
        .map(|image| {
            let url = raw_url(&base, &image.name)?;
            Ok(Uploaded {
                path: image.path.clone(),
                markdown: image.markdown(&url),
                url,
                public: None,
            })
        })
        .collect()
}

/// The gist ID in an ID or a gist URL, which may end in `.git` or a `#file-` anchor.
fn gist_id(arg: &str) -> Result<String> {
    let path = arg.split(['#', '?']).next().unwrap_or_default();
    let last = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let id = last.strip_suffix(".git").unwrap_or(last);
    if id.is_empty() || !id.chars().all(|c| c.is_ascii_alphanumeric()) {
        bail!("{arg} is not a gist ID or URL");
    }
    Ok(id.to_string())
}

/// Where the gist serves its files at the latest revision. A file's raw URL names a revision
/// after `/raw/`, and without it the URL follows the gist as it changes.
fn raw_base(gist: &Gist) -> Result<Url> {
    let raw = gist
        .files
        .values()
        .flatten()
        .find_map(|f| f.raw_url.as_deref())
        .context("GitHub returned no raw URL for the gist's files")?;
    let unexpected = || format!("Unexpected raw URL {raw}");
    let (base, _) = raw.split_once("/raw/").with_context(unexpected)?;
    Url::parse(&format!("{base}/raw/")).with_context(unexpected)
}

/// The raw URL of `name` under `base`, encoded as one path segment.
fn raw_url(base: &Url, name: &str) -> Result<String> {
    let mut url = base.clone();
    url.path_segments_mut()
        .map_err(|()| anyhow!("{base} cannot take a file name"))?
        .pop_if_empty()
        .push(name);
    Ok(url.into())
}

/// Copy the images into a clone of the gist and commit them. False when the gist already holds
/// them as they are, which leaves nothing to push.
fn commit(dir: &Path, images: &[Image]) -> Result<bool> {
    for image in images {
        fs::copy(&image.path, dir.join(&image.name))
            .with_context(|| format!("Cannot copy {}", image.path))?;
    }
    let names: Vec<&str> = images.iter().map(|i| i.name.as_str()).collect();
    let mut add = vec!["add", "--"];
    add.extend(&names);
    git_in(dir, &add)?;
    if git_in(dir, &["status", "--porcelain"])?.is_empty() {
        return Ok(false);
    }
    git_in(
        dir,
        &[
            "commit",
            "--quiet",
            "-m",
            &format!("Upload {}", names.join(", ")),
        ],
    )?;
    Ok(true)
}

/// Git against the gist's remote, failing where it would otherwise wait for a password.
fn git_remote(dir: Option<&Path>, args: &[&str]) -> Result<String> {
    let args: Vec<&str> = GIT_CREDENTIALS.iter().chain(args).copied().collect();
    context::run_with_env("git", &args, dir, &[("GIT_TERMINAL_PROMPT", "0")])
}

/// A temporary clone of a gist, removed on drop.
struct Checkout(PathBuf);

impl Checkout {
    fn new(id: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("gh-arriba-gist-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        Self(dir)
    }
}

impl Drop for Checkout {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Client;
    use mockito::{Matcher, Server, ServerGuard};
    use serde_json::json;
    use std::path::PathBuf;

    /// A scratch directory, removed on drop.
    struct Dir(PathBuf);

    impl Dir {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("gh-arriba-upload-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// Write `name` and return its path as a string.
        fn file(&self, name: &str, bytes: &[u8]) -> String {
            let path = self.0.join(name);
            fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        }

        fn path(&self, name: &str) -> String {
            self.0.join(name).to_string_lossy().into_owned()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn ctx(server: &ServerGuard, json: bool) -> Ctx {
        Ctx {
            client: Client::for_tests(&server.url()),
            repo_flag: Some("o/r".into()),
            json,
            yes: false,
        }
    }

    fn serve_repo(server: &mut ServerGuard) -> mockito::Mock {
        server
            .mock("GET", "/repos/o/r")
            .with_body(json!({ "id": 7, "permissions": { "push": true } }).to_string())
            .create()
    }

    #[test]
    fn split_prefers_paths_that_exist() {
        let dir = Dir::new("split");
        let hashed = dir.file("a#b.png", b"x");
        assert_eq!(split_file_arg(&hashed), (hashed.as_str(), ""));
        let arg = format!("{hashed}#Alt #1");
        assert_eq!(split_file_arg(&arg), (hashed.as_str(), "Alt #1"));
        // Nothing exists, so the last hash splits.
        let missing = dir.path("c#d.png");
        let arg = format!("{missing}#Alt");
        assert_eq!(split_file_arg(&arg), (missing.as_str(), "Alt"));
        assert_eq!(split_file_arg("#a.png"), ("#a.png", ""));
    }

    #[test]
    fn from_arg_reads_type_name_and_alt() {
        let dir = Dir::new("from-arg");
        let path = dir.file("login.error.PNG", b"x");

        let image = Image::from_arg(&path, false).unwrap();
        assert_eq!(image.name, "login.error.PNG");
        assert_eq!(image.content_type, Some("image/png"));
        assert_eq!(image.alt, "login error");

        let image = Image::from_arg(&format!("{path}#The login error"), false).unwrap();
        assert_eq!(image.path, path);
        assert_eq!(image.alt, "The login error");
    }

    #[test]
    fn from_arg_refuses_what_cannot_upload() {
        let dir = Dir::new("refuse");
        let err = |arg: &str| Image::from_arg(arg, false).unwrap_err().to_string();

        let missing = dir.path("missing.png");
        assert_eq!(err(&missing), format!("Cannot read {missing}"));
        let sub = dir.path("sub.png");
        fs::create_dir(&sub).unwrap();
        assert_eq!(err(&sub), format!("{sub} is a directory"));
        let empty = dir.file("empty.png", b"");
        assert_eq!(err(&empty), format!("{empty} is empty"));
        let text = dir.file("notes.txt", b"x");
        assert_eq!(
            err(&text),
            format!(
                "{text} is not a supported image (supported: png, jpg, jpeg, gif, webp, svg), and other files upload only with --gist"
            )
        );
        // A sparse file is over the limit without writing 10 MiB.
        let big = dir.file("big.png", b"");
        fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_IMAGE_BYTES + 1)
            .unwrap();
        assert_eq!(
            err(&big),
            format!("{big} is over the 10 MiB limit for images")
        );
        assert_eq!(err(""), "Pass a path to an image");
    }

    #[test]
    fn markdown_escapes_alt_text() {
        let image = Image {
            path: "a.png".into(),
            name: "a.png".into(),
            content_type: Some("image/png"),
            alt: "a](https://evil) [b\\\nc".into(),
        };
        assert_eq!(
            image.markdown("https://u/1"),
            r"![a\](https://evil) \[b\\ c](https://u/1)"
        );
    }

    #[test]
    fn a_gist_takes_any_file_and_links_it() {
        let dir = Dir::new("any");
        let zip = dir.file("test.skins.zip", b"PK");
        let err = Image::from_arg(&zip, false).unwrap_err().to_string();
        assert!(
            err.ends_with("and other files upload only with --gist"),
            "{err}"
        );

        let file = Image::from_arg(&zip, true).unwrap();
        assert_eq!(file.content_type, None);
        assert_eq!(file.alt, "test.skins.zip");
        assert_eq!(
            file.markdown("https://gist/raw/test.skins.zip"),
            "[test.skins.zip](https://gist/raw/test.skins.zip)"
        );
        let named = Image::from_arg(&format!("{zip}#Test skins"), true).unwrap();
        assert_eq!(named.markdown("https://u/2"), "[Test skins](https://u/2)");
        // Images still show inline, and keep their limit.
        let png = Image::from_arg(&dir.file("graph.png", b"x"), true).unwrap();
        assert_eq!(png.markdown("https://u/3"), "![graph](https://u/3)");

        // A sparse file is over the limit without writing 100 MiB.
        let big = dir.file("big.bin", b"");
        fs::File::options()
            .write(true)
            .open(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        assert_eq!(
            Image::from_arg(&big, true).unwrap_err().to_string(),
            format!("{big} is over the 100 MiB limit for a file in a push")
        );
    }

    #[test]
    fn run_uploads_each_image_to_the_repository() {
        let dir = Dir::new("run");
        let first = dir.file("one.png", b"1");
        let second = dir.file("two.gif", b"2");
        let mut server = Server::new();
        let get = serve_repo(&mut server);
        let mut post = |name: &str, body: &[u8], url: &str| {
            server
                .mock("POST", "/user-attachments/assets")
                .match_query(Matcher::AllOf(vec![
                    Matcher::UrlEncoded("name".into(), name.into()),
                    Matcher::UrlEncoded("repository_id".into(), "7".into()),
                ]))
                .match_body(body.to_vec())
                .with_body(json!({ "url": url }).to_string())
                .create()
        };
        let one = post("one.png", b"1", "https://u/1");
        let two = post("two.gif", b"2", "https://u/2");

        run(
            &ctx(&server, false),
            UploadArgs {
                files: vec![first, format!("{second}#Second")],
                gist: None,
                check_public: false,
            },
        )
        .unwrap();

        get.assert();
        one.assert();
        two.assert();
    }

    #[test]
    fn check_public_fails_after_printing_what_signed_out_visitors_cannot_open() {
        let dir = Dir::new("public");
        let open = dir.file("open.png", b"1");
        let closed = dir.file("closed.png", b"2");
        let mut server = Server::new();
        serve_repo(&mut server);
        let base = server.url();
        for (name, id) in [("open.png", 1), ("closed.png", 2)] {
            server
                .mock("POST", "/user-attachments/assets")
                .match_query(Matcher::UrlEncoded("name".into(), name.into()))
                .with_body(json!({ "url": format!("{base}/assets/{id}") }).to_string())
                .create();
        }
        let mut signed_out = |path: &str, status: usize| {
            server
                .mock("GET", path)
                .match_header("authorization", Matcher::Missing)
                .match_header("range", "bytes=0-0")
                .with_status(status)
                .expect(1)
                .create()
        };
        let ok = signed_out("/assets/1", 206);
        let missing = signed_out("/assets/2", 404);

        let err = run(
            &ctx(&server, true),
            UploadArgs {
                files: vec![open, closed.clone()],
                gist: None,
                check_public: true,
            },
        )
        .unwrap_err();

        assert!(
            err.to_string().starts_with(&format!(
                "Signed-out visitors cannot open {closed} (HTTP 404). An image of a private"
            )),
            "{err}"
        );
        ok.assert();
        missing.assert();
    }

    #[test]
    fn run_checks_every_file_before_uploading_any() {
        let dir = Dir::new("run-check");
        let good = dir.file("good.png", b"1");
        let bad = dir.file("bad.bmp", b"2");
        let mut server = Server::new();
        let get = server.mock("GET", Matcher::Any).expect(0).create();
        let post = server.mock("POST", Matcher::Any).expect(0).create();

        let err = run(
            &ctx(&server, true),
            UploadArgs {
                files: vec![good, bad.clone()],
                gist: None,
                check_public: false,
            },
        )
        .unwrap_err();

        assert!(
            err.to_string().starts_with(&format!("{bad} is not")),
            "{err}"
        );
        get.assert();
        post.assert();
    }

    #[test]
    fn run_stops_at_the_first_failed_upload() {
        let dir = Dir::new("run-fail");
        let first = dir.file("one.png", b"1");
        let second = dir.file("two.png", b"2");
        let mut server = Server::new();
        serve_repo(&mut server);
        let post = server
            .mock("POST", "/user-attachments/assets")
            .match_query(Matcher::Any)
            .with_status(422)
            .with_body(r#"{"message": "Validation Failed"}"#)
            .expect(1)
            .create();

        let err = run(
            &ctx(&server, true),
            UploadArgs {
                files: vec![first, second],
                gist: None,
                check_public: false,
            },
        )
        .unwrap_err();

        assert_eq!(err.to_string(), "Failed to upload one.png");
        post.assert();
    }

    #[test]
    fn gist_id_takes_ids_and_urls() {
        let id = "f64e2e0c0914615ddb3b677b62a8b9c0";
        for arg in [
            id.to_string(),
            format!("https://gist.github.com/me/{id}"),
            format!("https://gist.github.com/{id}/"),
            format!("https://gist.github.com/{id}.git"),
            format!("https://gist.github.com/me/{id}#file-graph-svg"),
        ] {
            assert_eq!(gist_id(&arg).unwrap(), id, "{arg}");
        }
        let err = |arg: &str| gist_id(arg).unwrap_err().to_string();
        assert_eq!(err("me/a-b"), "me/a-b is not a gist ID or URL");
        assert_eq!(
            err("https://gist.github.com/"),
            "https://gist.github.com/ is not a gist ID or URL"
        );
    }

    #[test]
    fn raw_urls_follow_the_latest_revision() {
        let gist: Gist = serde_json::from_value(json!({
            "id": "abc",
            "files": {
                "notes.md": { "raw_url": "https://gist.githubusercontent.com/me/abc/raw/0123abcd/notes.md" }
            }
        }))
        .unwrap();
        let base = raw_base(&gist).unwrap();
        assert_eq!(
            raw_url(&base, "graph.svg").unwrap(),
            "https://gist.githubusercontent.com/me/abc/raw/graph.svg"
        );
        assert_eq!(
            raw_url(&base, "a b#1.png").unwrap(),
            "https://gist.githubusercontent.com/me/abc/raw/a%20b%231.png"
        );
    }

    fn serve_gist(server: &mut ServerGuard, owner: &str) -> mockito::Mock {
        let body = json!({
            "id": "abc",
            "owner": { "login": owner },
            "git_push_url": "https://gist.github.com/abc.git",
            "files": {
                "notes.md": { "raw_url": "https://gist.githubusercontent.com/me/abc/raw/0123/notes.md" }
            }
        });
        server
            .mock("GET", "/gists/abc")
            .with_body(body.to_string())
            .create()
    }

    fn serve_viewer(server: &mut ServerGuard) -> mockito::Mock {
        server
            .mock("POST", "/graphql")
            .with_body(json!({ "data": { "viewer": { "login": "me" } } }).to_string())
            .create()
    }

    #[test]
    fn to_gist_refuses_the_gists_of_others() {
        let dir = Dir::new("gist-other");
        let image = Image::from_arg(&dir.file("a.png", b"1"), false).unwrap();
        let mut server = Server::new();
        let gist = serve_gist(&mut server, "other");
        let viewer = serve_viewer(&mut server);

        let err = to_gist(&ctx(&server, false), "abc", &[image]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "Gist abc belongs to other, and only your own gists take uploads"
        );
        gist.assert();
        viewer.assert();
    }

    #[test]
    fn to_gist_refuses_two_images_of_one_name() {
        let dir = Dir::new("gist-names");
        fs::create_dir(dir.path("b")).unwrap();
        let first = Image::from_arg(&dir.file("a.png", b"1"), false).unwrap();
        let second = Image::from_arg(&dir.file("b/a.png", b"2"), false).unwrap();
        let mut server = Server::new();
        let any = server.mock("GET", Matcher::Any).expect(0).create();

        let err = to_gist(&ctx(&server, false), "abc", &[first, second]).unwrap_err();

        assert_eq!(
            err.to_string(),
            "Two files are named a.png, and a gist holds one file per name"
        );
        any.assert();
    }

    #[test]
    fn commit_adds_images_the_gist_does_not_hold() {
        let dir = Dir::new("gist-commit");
        let git = |cwd: &str, args: &[&str]| git_in(Path::new(cwd), args).unwrap();
        let configure = |cwd: &str| {
            git(cwd, &["config", "user.name", "Test"]);
            git(cwd, &["config", "user.email", "test@example.com"]);
            git(cwd, &["config", "commit.gpgsign", "false"]);
        };
        let root = dir.path("");
        let remote = dir.path("remote.git");
        git(
            &root,
            &[
                "init",
                "--quiet",
                "--bare",
                "--initial-branch=main",
                &remote,
            ],
        );
        // A gist always holds a file.
        let seed = dir.path("seed");
        git(&root, &["init", "--quiet", "--initial-branch=main", &seed]);
        configure(&seed);
        fs::write(Path::new(&seed).join("notes.md"), "notes\n").unwrap();
        git(&seed, &["add", "notes.md"]);
        git(&seed, &["commit", "--quiet", "-m", "notes"]);
        git(&seed, &["push", "--quiet", &remote, "main"]);
        let clone = dir.path("clone");
        git(&root, &["clone", "--quiet", &remote, &clone]);
        configure(&clone);

        let image = Image::from_arg(&dir.file("a.png", b"png"), false).unwrap();
        assert!(commit(Path::new(&clone), &[image]).unwrap());
        git(&clone, &["push", "--quiet", "origin", "HEAD"]);
        assert_eq!(
            git(&root, &["--git-dir", &remote, "show", "main:a.png"]),
            "png"
        );

        // The same bytes again leave nothing to commit.
        let image = Image::from_arg(&dir.path("a.png"), false).unwrap();
        assert!(!commit(Path::new(&clone), &[image]).unwrap());
    }
}
