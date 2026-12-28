//! Only host-created frames receive these documents. Never give the frame a bridge.
use clipperfeed_pdf_output::sanitize::{check_style, clean_html, without_links};
use quick_xml::{events::Event, Reader};
use serde_json::{json, Value};
use std::sync::Arc;
const LIMIT: usize = 2 * 1024 * 1024;
fn escaped(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}
fn paint(s: &str) -> bool {
    if let Some(id) = s.strip_prefix("url(#").and_then(|t| t.strip_suffix(')')) {
        return !id.is_empty()
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'));
    }
    s.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"# .-+,%_".contains(&b))
}
pub fn svg(input: &str, title: &str) -> Option<String> {
    if input.len() > LIMIT {
        return None;
    }
    let mut r = Reader::from_str(input);
    r.config_mut().expand_empty_elements = true;
    let mut out = String::new();
    let mut depth = 0;
    let mut count = 0;
    loop {
        match r.read_event().ok()? {
            Event::Start(e) => {
                let name = e.name();
                let name = name.as_ref();
                if (depth == 0 && (count != 0 || name != "svg"))
                    || !matches!(
                        name,
                        "svg"
                            | "g"
                            | "defs"
                            | "path"
                            | "rect"
                            | "ellipse"
                            | "circle"
                            | "line"
                            | "polyline"
                            | "polygon"
                            | "text"
                            | "tspan"
                            | "title"
                            | "desc"
                            | "linearGradient"
                            | "radialGradient"
                            | "stop"
                            | "marker"
                    )
                {
                    return None;
                }
                count += 1;
                depth += 1;
                if count > 20000 || depth > 200 {
                    return None;
                }
                out.push('<');
                out.push_str(name);
                if depth == 1 {
                    out.push_str(&format!(
                        r#" xmlns="http://www.w3.org/2000/svg" role="img" aria-label="{}""#,
                        escaped(title)
                    ))
                }
                for a in e.attributes() {
                    let a = a.ok()?;
                    let key = a.key.as_ref();
                    let val = a.value.as_ref();
                    if key == "xmlns" && val == "http://www.w3.org/2000/svg" {
                        continue;
                    }
                    if !matches!(
                        key,
                        "id" | "viewBox"
                            | "width"
                            | "height"
                            | "x"
                            | "y"
                            | "cx"
                            | "cy"
                            | "rx"
                            | "ry"
                            | "r"
                            | "x1"
                            | "y1"
                            | "x2"
                            | "y2"
                            | "d"
                            | "points"
                            | "stroke"
                            | "stroke-width"
                            | "fill"
                            | "opacity"
                            | "stop-color"
                            | "offset"
                            | "marker-end"
                            | "marker-start"
                            | "markerWidth"
                            | "markerHeight"
                            | "refX"
                            | "refY"
                            | "orient"
                            | "font-size"
                            | "text-anchor"
                            | "direction"
                    ) || !paint(val)
                    {
                        return None;
                    }
                    out.push_str(&format!(" {key}=\"{val}\""));
                }
                out.push('>');
            }
            Event::End(e) => {
                depth -= 1;
                out.push_str("</");
                out.push_str(e.name().as_ref());
                out.push('>')
            }
            Event::Text(t) => {
                let s = t.as_ref();
                if depth == 0 && !s.trim().is_empty() {
                    return None;
                }
                out.push_str(&escaped(s))
            }
            Event::GeneralRef(t)
                if matches!(t.as_ref(), "amp" | "lt" | "gt" | "quot" | "apos") =>
            {
                out.push('&');
                out.push_str(t.as_ref());
                out.push(';')
            }
            Event::Eof => break,
            _ => return None,
        }
        if out.len() > LIMIT {
            return None;
        }
    }
    (depth == 0 && count > 0).then_some(out)
}
pub fn clean(format: &str, input: &str, title: &str) -> Option<String> {
    if input.len() > LIMIT {
        return None;
    }
    match format {
        "svg" => svg(input, title),
        "html" => {
            let html = without_links(&clean_html(input, Arc::new(|_| None)).ok()?);
            (html.len() <= LIMIT
                && html
                    .split('<')
                    .skip(1)
                    .filter(|s| !s.starts_with('/'))
                    .count()
                    <= 20000)
                .then_some(html)
        }
        "txt" | "md" | "csv" | "json" => Some(input.into()),
        _ => None,
    }
}
pub fn frame(p: &Value, format: &str, lang: &str, rtl: bool, dark: bool) -> Option<Value> {
    let title = p["title"].as_str()?.trim();
    if title.is_empty() || title.len() > 512 {
        return None;
    }
    let css = match p.get("style") {
        None => "",
        Some(v) => v.as_str()?,
    };
    if css.contains('<') || check_style(css).is_err() {
        return None;
    }
    let body = clean(format, p[format].as_str()?, title)?;
    let dir = if rtl { "rtl" } else { "ltr" };
    let colors = if dark {
        "--cf-text:#eee;--cf-surface:#181818;--cf-accent:#92bbff;--cf-line:#555"
    } else {
        "--cf-text:#222;--cf-surface:white;--cf-accent:#23589a;--cf-line:#ccc"
    };
    let doc = format!(
        r#"<!doctype html><html lang="{}" dir="{dir}"><head><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'"><style>:root{{{colors};font:16px system-ui;color:var(--cf-text);background:var(--cf-surface)}}{css}</style></head><body dir="auto">{body}</body></html>"#,
        escaped(lang)
    );
    (doc.len() <= LIMIT).then(|| json!({"title":title,"sandbox":"","srcdoc":doc,"body":body,"style":css,"format":format}))
}
#[test]
fn isolated() {
    for s in [
        "<script/>",
        "<image/>",
        "<foreignObject/>",
        "<use/>",
        "<animate/>",
        "<path onclick='x'/>",
        "<rect fill='url(http://x)'/>",
    ] {
        assert!(svg(&format!("<svg>{s}</svg>"), "x").is_none())
    }
    let f = frame(
        &json!({"title":"مخطط","svg":"<svg><text>hi</text></svg>"}),
        "svg",
        "ar",
        true,
        true,
    )
    .unwrap();
    assert_eq!(f["sandbox"], "");
    assert!(f["srcdoc"].as_str().unwrap().contains("default-src 'none'"));
    assert!(frame(
        &json!({"title":"bad","html":"x","style":"</style>"}),
        "html",
        "en",
        false,
        false
    )
    .is_none())
}
