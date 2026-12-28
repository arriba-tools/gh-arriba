//! CodeRabbit's `actionable-findings-layout`, which lists the findings of a review as HTML.

use regex::{Captures, Regex};
use std::sync::LazyLock;

use super::{BodyFinding, section_kind, span};

const MARKER: &str = "<!-- actionable-findings-layout:";

#[derive(Debug, Default, PartialEq)]
pub(super) struct Layout {
    /// Findings with no thread of their own.
    pub findings: Vec<BodyFinding>,
    /// Findings the body lists that could not be read.
    pub unread: usize,
}

/// What an entry of a section turned out to be.
enum Entry {
    /// It has a thread, so it is not a review-body finding.
    Inline,
    Finding(BodyFinding),
}

/// The badge that heads a section, such as `Minor` or `Additional comments`.
struct Section {
    badge: String,
    kind: String,
}

/// A block of code, whose text is never structure.
static CODE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?ms)^````.*?^````[ \t]*$|^```.*?^```[ \t]*$|<pre>.*?</pre>").unwrap()
});

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(&[
        CODE.as_str(),
        r"|(?P<summary><summary>.*?</summary>)",
        r"|(?P<open><li(?:\s[^>]*)?>)",
        r"|(?P<close></li>)",
        r"|(?P<row><!-- actionable-architecture-row:start -->.*?<!-- actionable-architecture-row:end -->)",
    ].concat())
    .unwrap()
});

pub(super) fn parse(body: &str) -> Layout {
    static BADGE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?s)<img\s[^>]*?alt="([^"]+)".*?</sub>\s*(?:·\s*)?(?:(\d+)</summary>)?"#)
            .unwrap()
    });

    let mut layout = Layout::default();
    if !body.contains(MARKER) {
        return layout;
    }

    let mut section = Section {
        badge: String::new(),
        kind: "additional".into(),
    };
    let (mut declared, mut listed, mut read) = (0, 0, 0);
    let mut depth = 0usize;
    let mut start = 0;
    for caps in TOKEN.captures_iter(body) {
        let token = caps.get(0).unwrap();
        let entry = if caps.name("open").is_some() {
            if depth == 0 {
                start = token.end();
            }
            depth += 1;
            continue;
        } else if caps.name("close").is_some() {
            depth = match depth {
                0 => continue,
                n => n - 1,
            };
            if depth > 0 {
                continue;
            }
            parse_item(&body[start..token.start()], &section)
        } else if depth > 0 {
            continue;
        } else if caps.name("row").is_some() {
            Some(architecture(token.as_str(), &section))
        } else {
            if caps.name("summary").is_some()
                && let Some(badge) = BADGE.captures(token.as_str())
            {
                // A lone architecture finding has its first sentence where the count goes.
                declared += badge.get(2).map_or(1, |n| n.as_str().parse().unwrap_or(1));
                section = Section {
                    badge: badge[1].to_string(),
                    kind: section_kind(&badge[1]).unwrap_or_else(|| "additional".into()),
                };
            }
            continue;
        };
        listed += 1;
        if let Some(entry) = entry {
            read += 1;
            if let Entry::Finding(f) = entry {
                layout.findings.push(f);
            }
        }
    }
    layout.unread = declared.max(listed) - read;
    layout
}

fn parse_item(item: &str, section: &Section) -> Option<Entry> {
    static HEAD: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^\s*(?:<div><strong>(?P<title>.+?)</strong></div>\s*)?",
            r"<div><code>(?P<path>[^<]+)</code>, lines? ",
            r"<code>(?P<first>\d+)(?:[–-](?P<last>\d+))?</code>(?: · )?(?P<category>.*?)</div>",
        ))
        .unwrap()
    });
    static TITLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?m)^<div><strong>(.+?)</strong></div>$").unwrap());

    let markup = CODE.replace_all(item, "");
    if markup.contains("<!-- actionable-inline:") {
        return Some(Entry::Inline);
    }
    if markup.contains("<!-- actionable-architecture-row:start -->") {
        return Some(architecture(item, section));
    }
    let head = HEAD.captures(item)?;
    let (start_line, line) = span(&head["first"], head.name("last").map(|m| m.as_str()));
    let rest = &item[head.get(0).unwrap().end()..];
    // An unverified finding has its title after the note that says so.
    let title = head
        .name("title")
        .or_else(|| TITLE.captures(rest).and_then(|c| c.get(1)));
    Some(Entry::Finding(BodyFinding {
        kind: section.kind.clone(),
        path: Some(markdown(&head["path"])),
        start_line,
        line: Some(line),
        title: title.map(|t| markdown(t.as_str())).unwrap_or_default(),
        body: markdown(&format!("<div>{}</div>{rest}", &head["category"])),
    }))
}

/// An architecture finding is about the whole change, so it names no file or line.
fn architecture(row: &str, section: &Section) -> Entry {
    Entry::Finding(BodyFinding {
        kind: "architecture".into(),
        path: None,
        start_line: None,
        line: None,
        title: String::new(),
        body: markdown(&format!(
            "<div><strong>{}</strong></div>{row}",
            section.badge
        )),
    })
}

/// The HTML of a finding as the Markdown that the other layouts use, with links and `<details>` kept.
fn markdown(html: &str) -> String {
    let mut parts = Vec::new();
    let mut last = 0;
    for m in CODE.find_iter(html) {
        parts.push(prose(&html[last..m.start()]));
        parts.push(code(m.as_str()));
        last = m.end();
    }
    parts.push(prose(&html[last..]));
    parts.retain(|p| !p.is_empty());
    parts.join("\n\n")
}

fn prose(html: &str) -> String {
    static HTML: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?s)<!--.*?-->",
            r"|<(?P<end>/?)(?P<tag>[a-z][a-z0-9]*)\b[^>]*>",
            r"|&(?P<entity>#?[A-Za-z0-9]+);",
        ))
        .unwrap()
    });
    static BLANKS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\n{3,}").unwrap());

    let text = HTML.replace_all(html, |c: &Captures| {
        let whole = c[0].to_string();
        if let Some(e) = c.name("entity") {
            return entity(e.as_str()).map_or(whole, String::from);
        }
        match c.name("tag").map(|t| t.as_str()) {
            Some("code") => "`".into(),
            Some("strong" | "b") => "**".into(),
            Some("em" | "i") => "_".into(),
            Some("li") if c["end"].is_empty() => "- ".into(),
            Some("div" | "p" | "li") if !c["end"].is_empty() => "\n".into(),
            Some("br") => "\n".into(),
            Some("details" | "summary" | "a") => whole,
            _ => String::new(),
        }
    });
    BLANKS.replace_all(&text, "\n\n").trim().to_string()
}

/// A `<pre>` block as fenced code. Code that is already fenced stays as it is.
fn code(block: &str) -> String {
    static PRE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(
            r#"(?s)^<pre>\s*<code(?:\s+class="language-([^"]*)")?[^>]*>(.*?)\n?</code>\s*</pre>$"#,
        )
        .unwrap()
    });
    static ENTITY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"&(#?[A-Za-z0-9]+);").unwrap());
    static TICKS: LazyLock<Regex> = LazyLock::new(|| Regex::new("`+").unwrap());

    let Some(pre) = PRE.captures(block) else {
        return block.to_string();
    };
    let text = ENTITY.replace_all(&pre[2], |c: &Captures| {
        entity(&c[1]).map_or(c[0].to_string(), String::from)
    });
    let longest = TICKS.find_iter(&text).map(|m| m.len()).max().unwrap_or(0);
    let fence = "`".repeat(3.max(longest + 1));
    let lang = pre.get(1).map_or("", |l| l.as_str());
    format!("{fence}{lang}\n{text}\n{fence}")
}

fn entity(name: &str) -> Option<char> {
    match name {
        "amp" => Some('&'),
        "lt" => Some('<'),
        "gt" => Some('>'),
        "quot" => Some('"'),
        "apos" => Some('\''),
        "nbsp" => Some(' '),
        _ => {
            let code = name.strip_prefix('#')?;
            let code = match code.strip_prefix(['x', 'X']) {
                Some(hex) => u32::from_str_radix(hex, 16),
                None => code.parse(),
            };
            char::from_u32(code.ok()?)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A section as CodeRabbit writes it, with `count` in its heading.
    fn section(badge: &str, count: &str, content: &str) -> String {
        format!(
            r#"<!-- coderabbit-ai-generated:v1 -->

<!-- actionable-findings-layout:v1 -->

## Review comments

#### Inline Comments

<dl><dd>

<details>
<summary>&nbsp;&nbsp;<sub><picture><source media="(prefers-color-scheme: dark)" srcset="https://e.com/dark.svg" /><img width="136" height="16" alt="{badge}" src="https://e.com/light.svg" /></picture></sub> · {count}</summary>

<dl><dd>

{content}

</dd></dl>

</details>

</dd></dl>

<h6>
<details>
<summary><picture><img src="https://e.com/info.svg" width="12" height="12" align="absmiddle" alt=""></picture> Review info</summary>

* `deflate_slow.c`

</details>
</h6>"#
        )
    }

    /// Trimmed from a 2026 CodeRabbit review on zlib-ng/zlib-ng#2638.
    const ADDITIONAL: &str = r#"<ol>
<li><div><strong>Reset the window high-water mark so the tail run test does not read stale bytes.</strong></div>
<div><code>deflate_slow.c</code>, lines <code>95–96</code> · <strong>Functional Correctness</strong> · <strong>Minor</strong> · <strong>Low value</strong></div>
<div><code>deflateResetKeep</code> does not clear <code>s-&gt;high_water</code>. The reviewer&apos;s clamp runs after this read.</div>
<pre><code class="language-diff"> int32_t Z_EXPORT PREFIX(deflateResetKeep)(PREFIX3(stream) *strm) {
+    s-&gt;high_water = 0;
</code></pre>
<div>Apply this in deflate.c.</div>
<!-- cr-comment:v1:dcf9feed5d9d8dcfed49dcf2 --></li>
</ol>"#;

    #[test]
    fn reads_a_finding_with_no_thread() {
        let l = parse(&section("Additional comments", "1", ADDITIONAL));
        assert_eq!(l.unread, 0);
        assert_eq!(l.findings.len(), 1);
        let f = &l.findings[0];
        assert_eq!(f.kind, "additional");
        assert_eq!(f.path.as_deref(), Some("deflate_slow.c"));
        assert_eq!((f.start_line, f.line), (Some(95), Some(96)));
        assert_eq!(
            f.title,
            "Reset the window high-water mark so the tail run test does not read stale bytes."
        );
        assert_eq!(
            f.body,
            "**Functional Correctness** · **Minor** · **Low value**\n\n\
             `deflateResetKeep` does not clear `s->high_water`. The reviewer's clamp runs after this read.\n\n\
             ```diff\n int32_t Z_EXPORT PREFIX(deflateResetKeep)(PREFIX3(stream) *strm) {\n\
             +    s->high_water = 0;\n```\n\n\
             Apply this in deflate.c."
        );
    }

    /// Trimmed from 2026 CodeRabbit reviews on zlib-ng/zlib-ng#2634 and zlib-ng/minizip-ng#1112.
    #[test]
    fn findings_with_a_thread_are_left_out() {
        let content = r#"<ol>
<li><a href="https://e.com/f?a=1&amp;b=2">Restore the opt-in <code>asm/hwcap.h</code> include.</a><!-- actionable-inline:941339a9 --></li>
<li><!-- actionable-inline:f41afe1e --><a href="https://e.com/g">Check the seek target.</a>

<details>
<summary>&nbsp;&nbsp;Architecture context</summary>

<!-- actionable-architecture-row:start -->
<div>The buffered layer now owns range checking.</div>
<!-- actionable-architecture-row:end -->

</details></li>
</ol>"#;
        assert_eq!(parse(&section("Minor", "2", content)), Layout::default());

        // An earlier form names no findings and has only a count.
        let body = "<!-- actionable-findings-layout:v1 -->\n\n**2 actionable comments inline** · <sub><img alt=\"Major\" src=\"u\" /></sub> 2\n\n<!-- actionable-inline:dd3d -->";
        assert_eq!(parse(body), Layout::default());
    }

    /// Trimmed from 2026 CodeRabbit reviews on zlib-ng/minizip-ng#1112 and jdx/mise#17682.
    #[test]
    fn reads_single_lines_and_late_titles() {
        let content = r#"<ol>
<li><div><code>mz_strm_buf.c</code>, lines <code>294</code> · <strong>Data Integrity &amp; Integration</strong> · <strong>Minor</strong></div>
<div>⚠️ <strong>Unverified finding</strong>
The reviewer could not settle this from the code.</div>
<div><strong>Handle a failed <code>tell</code>.</strong></div>
<div>The base may accept <code>SET 86</code>.</div>

<details>
<summary>Prompt to fix issue</summary>

```
Keep &amp; and </li> as they are.
```

</details>
<!-- cr-comment:v1:85590b90 --></li>
<li><div><code>a.c</code>, lines <code>3</code> · <strong>Minor</strong></div>
<div>There is no title here.</div></li>
</ol>"#;
        let l = parse(&section("Outside diff", "2", content));
        assert_eq!((l.findings.len(), l.unread), (2, 0));
        let f = &l.findings[0];
        assert_eq!(f.kind, "outside_diff");
        assert_eq!((f.start_line, f.line), (None, Some(294)));
        assert_eq!(f.title, "Handle a failed `tell`.");
        assert!(f.body.starts_with("**Data Integrity & Integration**"));
        assert!(f.body.contains("**Unverified finding**"));
        assert!(f.body.contains("Keep &amp; and </li> as they are."));
        assert_eq!(l.findings[1].title, "");
        assert_eq!(l.findings[1].body, "**Minor**\n\nThere is no title here.");
        assert_eq!(
            parse(&section("Nitpick", "1", ADDITIONAL)).findings[0].kind,
            "nitpick"
        );
    }

    /// Trimmed from a 2026 CodeRabbit review on zlib-ng/minizip-ng#1112.
    #[test]
    fn reads_architecture_findings() {
        let row = "<!-- actionable-architecture-row:start -->\n\n<!-- severity:minor -->\n\n<div>Relative seek needs a usable position.</div>\n\n<!-- actionable-architecture-row:end -->";
        let alone = parse(&section(
            "Minor",
            "Relative seek needs a usable position.",
            row,
        ));
        assert_eq!((alone.findings.len(), alone.unread), (1, 0));
        let f = &alone.findings[0];
        assert_eq!(f.kind, "architecture");
        assert_eq!((f.path.as_ref(), f.line), (None, None));
        assert_eq!(
            f.body,
            "**Minor**\n\nRelative seek needs a usable position."
        );

        let content = format!("<ol>\n<li>{row}</li>\n<li>{row}</li>\n</ol>");
        let listed = parse(&section("Minor", "2", &content));
        assert_eq!((listed.findings.len(), listed.unread), (2, 0));
        assert_eq!(&listed.findings[0], f);
    }

    #[test]
    fn counts_findings_it_cannot_read() {
        let unknown = "<ol>\n<li><p>A form from the future</p></li>\n</ol>";
        assert_eq!(parse(&section("Minor", "1", unknown)).unread, 1);
        // The heading counts more findings than the list has.
        let l = parse(&section("Additional comments", "3", ADDITIONAL));
        assert_eq!((l.findings.len(), l.unread), (1, 2));
        // The same list without a heading that has a count.
        let l = parse(&format!(
            "<!-- actionable-findings-layout:v2 -->\n{unknown}"
        ));
        assert_eq!(l.unread, 1);
        assert_eq!(parse(unknown), Layout::default());
        // A closing tag of its own is not an entry.
        let l = parse(&section(
            "Additional comments",
            "1",
            &format!("{ADDITIONAL}</li>"),
        ));
        assert_eq!((l.findings.len(), l.unread), (1, 0));
    }

    #[test]
    fn code_in_a_finding_is_only_text() {
        let content = r#"<ol>
<li><div><strong>Skip the marker.</strong></div>
<div><code>a.md</code>, lines <code>3</code> · <strong>Minor</strong></div>
<pre><code class="language-markdown">before
```
&lt;div&gt;&amp;lt;


after
</code></pre>

```
<!-- actionable-inline:1 --> <!-- actionable-architecture-row:start --> <li>


end
```
</li>
</ol>"#;
        let l = parse(&section("Nitpick", "1", content));
        assert_eq!((l.findings.len(), l.unread), (1, 0));
        assert_eq!(l.findings[0].kind, "nitpick");
        assert_eq!(
            l.findings[0].body,
            "**Minor**\n\n\
             ````markdown\nbefore\n```\n<div>&lt;\n\n\nafter\n````\n\n\
             ```\n<!-- actionable-inline:1 --> <!-- actionable-architecture-row:start --> <li>\n\n\nend\n```"
        );
    }

    #[test]
    fn markdown_decodes_entities_once() {
        assert_eq!(
            markdown("a&#39;s &#x3c;b&gt; &amp;lt; &bogus; x<br>y"),
            "a's <b> &lt; &bogus; x\ny"
        );
        assert_eq!(
            markdown("<ul><li>one</li><li><em>two</em></li></ul>"),
            "- one\n- _two_"
        );
    }
}
