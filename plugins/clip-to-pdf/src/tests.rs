use std::collections::HashMap;

use serde_json::json;

use super::*;

#[derive(Default)]
struct Pretend {
    clips: HashMap<String, String>,
    pieces: Vec<(String, String)>,
    refuse_writing: bool,
}

impl Host for Pretend {
    fn read_clip(&mut self, id: &str) -> Result<Vec<u8>, Refused> {
        let body = self.clips.get(id).ok_or(2)?;
        Ok(json!({ "itemId": id, "title": "x", "body": body }).to_string().into_bytes())
    }
    fn write(&mut self, section: &str, html: &str) -> Result<(), Refused> {
        if self.refuse_writing {
            return Err(4);
        }
        self.pieces.push((section.into(), html.into()));
        Ok(())
    }
}

fn options() -> serde_json::Value {
    json!({
        "title": "Local-first", "from": "Engineering / Local-first", "date": "2026-12-22", "paper": "A4",
        "cover": true, "contents": true, "pictures": true, "sourceAddress": true, "newPage": true,
    })
}

fn clip(title: &str, body: &str) -> String {
    clip_with(title, body, options())
}

fn clip_with(title: &str, body: &str, options: serde_json::Value) -> String {
    let mut host = Pretend { clips: HashMap::from([("a".into(), body.into())]), ..Default::default() };
    let payload = json!({ "step": "clip", "options": options, "clip": {
        "itemId": "a", "number": 3, "title": title, "url": "https://www.example.com/a?b=1&c=2",
        "date": "2026-12-22T08:00:00Z", "folder": "" } });
    assert_eq!(run(&mut host, payload.to_string().as_bytes()), 0);
    assert!(host.pieces.iter().all(|(section, _)| section == "body"));
    host.pieces.into_iter().map(|(_, html)| html).collect()
}

#[test]
fn a_clip_has_its_anchor_title_and_source() {
    let html = clip("Files & folders", "# Files & folders\n\nHello *there*.\n\n# Part\n\n## Sub");
    assert!(html.starts_with("<section class=\"clip\" id=\"clip-3\" dir=\"ltr\"><h1>Files &amp; folders</h1>"), "{html}");
    assert!(html.contains("example.com, saved 22 December 2026<br><a href=\"https://www.example.com/a?b=1&amp;c=2\">"));
    assert_eq!(html.matches("Files &amp; folders").count(), 1, "the repeated title goes: {html}");
    assert!(html.contains("<p>Hello <em>there</em>.</p>"));
    assert!(html.contains("<h2>Part</h2>"));
    assert!(html.ends_with("</section>"));
}

#[test]
fn the_source_address_and_pictures_can_be_left_out() {
    let mut choice = options();
    choice["sourceAddress"] = false.into();
    choice["pictures"] = false.into();
    let html = clip_with("T", "a ![Sea](sea.png) b <img src=x.png>", choice);
    assert!(!html.contains("href") && !html.contains("<img") && !html.contains("Sea"), "{html}");
    let html = clip("T", "![The sea](pics/my sea&.png)\n\n![Sea \"2\"](<pics/my sea.png>)");
    assert!(html.contains("<img src=\"picture:pics%2Fmy%20sea.png\" alt=\"Sea &quot;2&quot;\">"), "{html}");
}

#[test]
fn every_block_runs_its_own_way() {
    let html = clip("ملفّاتك لك", "React أداة مشهورة يعرفها كثيرون.\n\nAn English paragraph.\n\n## لماذا Markdown؟\n\n- قبل\n- بعد\n\n```\nlet a = 1;\n```\n\nكلمة `code` هنا");
    assert!(html.starts_with("<section class=\"clip\" id=\"clip-3\" dir=\"rtl\" lang=\"ar\"><h1>"), "{html}");
    assert!(html.contains("<h2>لماذا Markdown؟</h2>"), "{html}");
    assert!(html.contains("<p>React أداة"), "{html}");
    assert!(html.contains("<p dir=\"ltr\">An English paragraph.</p>"));
    assert!(html.contains("<ul><li>قبل</li>"), "{html}");
    assert!(html.contains("<pre dir=\"ltr\"><code>let a = 1;"));
    assert!(html.contains("<code dir=\"ltr\">code</code>"));

    let html = clip("English", "Text and more text here\n\n> مرحباً بكم\n");
    assert!(html.contains("<blockquote dir=\"rtl\" lang=\"ar\">\n<p>") || html.contains("<blockquote dir=\"rtl\" lang=\"ar\"><p>"), "{html}");
}

#[test]
fn tables_lists_and_tasks() {
    let html = clip("T", "| Alpha | Beta |\n|---|--:|\n| 1 | سعر |\n\n3. three\n4. four\n\n- [x] done\n- [ ] open\n\n~~gone~~");
    assert!(html.contains("<table><thead><tr><th>Alpha</th><th>Beta</th></tr></thead><tbody><tr><td>1</td><td dir=\"rtl\" lang=\"ar\">سعر</td></tr></tbody></table>"), "{html}");
    assert!(html.contains("<ol start=\"3\"><li>three</li>"));
    assert!(html.contains("\u{2611} done") && html.contains("\u{2610} open"));
    assert!(html.contains("<del>gone</del>"));
}

#[test]
fn html_inside_a_clip_keeps_only_simple_tags_and_all_of_its_text() {
    let html = clip(
        "T",
        "<div onclick=\"x()\">One <b class=x>two</b> <!-- no --> three</div>\n\n<script>alert('<b>')</script>\n\nA<br>B <iframe src=x></iframe> <a href='https://e.com/?a=1&amp;b=2' onclick=y>link</a> <!-- open\n\nlast",
    );
    assert!(html.contains("<div>One <b>two</b>  three</div>"), "{html}");
    assert!(!html.contains("alert") && !html.contains("script") && !html.contains("onclick") && !html.contains("iframe"), "{html}");
    assert!(html.contains("A<br>B"));
    assert!(html.contains("<a href=\"https://e.com/?a=1&amp;b=2\">link</a>"), "{html}");
    assert!(html.contains("last"), "text after an unfinished comment stays: {html}");
}

#[test]
fn a_long_clip_comes_in_pieces_that_stand_on_their_own() {
    let mut host = Pretend::default();
    host.clips.insert("a".into(), "A paragraph of plain text, again and again.\n\n".repeat(30_000));
    let payload = json!({ "step": "clip", "options": options(), "clip": { "itemId": "a", "number": 1, "title": "T" } });
    assert_eq!(run(&mut host, payload.to_string().as_bytes()), 0);
    assert!(host.pieces.len() > 4, "{}", host.pieces.len());
    for (_, piece) in &host.pieces {
        assert_eq!(piece.matches("<section").count(), 1);
        assert_eq!(piece.matches("<p>").count(), piece.matches("</p>").count());
        assert!(piece.ends_with("</section>"));
    }
    assert_eq!(host.pieces.iter().filter(|(_, p)| p.contains("id=\"clip-1\"")).count(), 1);
}

#[test]
fn finish_writes_the_cover_and_the_contents() {
    let mut host = Pretend::default();
    let clips = json!([
        { "itemId": "a", "number": 1, "title": "One <b>" }, { "itemId": "c", "number": 3, "title": "ملفّاتك لك" },
    ]);
    let payload = json!({ "step": "finish", "options": options(), "clips": clips });
    assert_eq!(run(&mut host, payload.to_string().as_bytes()), 0);
    let (cover, contents) = (&host.pieces[0], &host.pieces[1]);
    assert_eq!((cover.0.as_str(), contents.0.as_str()), ("cover", "contents"));
    assert!(cover.1.contains("2 clips from <bdi>Engineering / Local-first</bdi>") && cover.1.contains("22 December 2026"));
    assert!(contents.1.contains("<li><a href=\"#clip-1\">One &lt;b&gt;</a></li>"));
    assert!(contents.1.contains("<li dir=\"rtl\" lang=\"ar\"><a href=\"#clip-3\">"));
}

#[test]
fn problems_come_back_as_numbers() {
    let mut host = Pretend::default();
    assert_eq!(run(&mut host, b"nonsense"), BAD_PAYLOAD);
    let payload = json!({ "step": "clip", "options": options(), "clip": { "itemId": "gone", "number": 1, "title": "T" } });
    assert_eq!(run(&mut host, payload.to_string().as_bytes()), 2);
    host.refuse_writing = true;
    let payload = json!({ "step": "start", "options": options(), "clipCount": 1 });
    assert_eq!(run(&mut host, payload.to_string().as_bytes()), 4);
}

/// No attributes, one heading tag, no space between tags: what the reading
/// view's test does too (`apps/desktop/test/markdown-syntax.test.mjs`).
fn simplify(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        let before = &rest[..start];
        if !(before.trim().is_empty() && out.ends_with('>')) {
            out.push_str(before);
        }
        let end = rest[start..].find('>').map_or(rest.len(), |at| start + at);
        let tag = &rest[start + 1..end];
        let (slash, inner) = tag.strip_prefix('/').map_or(("", tag), |inner| ("/", inner));
        let name: String = inner.chars().take_while(char::is_ascii_alphanumeric).collect();
        let heading = name.len() == 2 && name.starts_with('h') && name.as_bytes()[1].is_ascii_digit();
        out.push_str(&format!("<{slash}{}>", if heading { "h" } else { &name }));
        rest = &rest[(end + 1).min(rest.len())..];
    }
    out.push_str(rest);
    out
}

#[test]
fn the_shared_samples_read_the_same_as_in_the_app() {
    let file: serde_json::Value =
        serde_json::from_str(include_str!("../../../apps/desktop/test/fixtures/markdown-syntax.json")).unwrap();
    let list = |sample: &serde_json::Value, key: &str| -> Vec<String> {
        sample[key].as_array().map_or_else(Vec::new, |all| all.iter().map(|one| one.as_str().unwrap().to_string()).collect())
    };
    for sample in file["samples"].as_array().unwrap() {
        let name = sample["name"].as_str().unwrap();
        let raw = clip("A title of its own", sample["markdown"].as_str().unwrap());
        let body = raw.split_once("</header>").map_or(raw.as_str(), |(_, body)| body);
        let html = simplify(body);
        for piece in list(sample, "both") {
            assert!(html.contains(&piece), "{name}: {piece} in {html}");
        }
        for piece in list(sample, "neither") {
            assert!(!body.contains(&piece), "{name}: no {piece} in {body}");
        }
        if let Some(tasks) = sample["tasks"].as_array() {
            let boxes: Vec<bool> = body.chars().filter(|c| "\u{2611}\u{2610}".contains(*c)).map(|c| c == '\u{2611}').collect();
            assert_eq!(boxes, tasks.iter().map(|done| done.as_bool().unwrap()).collect::<Vec<_>>(), "{name}");
        }
        if let Some(kind) = sample["callout"].as_str() {
            assert!(body.contains(&format!("class=\"callout\" data-kind=\"{kind}\"")), "{name}: {body}");
        }
    }
}
