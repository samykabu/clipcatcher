//! Clip to PDF: turns the clips of a job into one document.
//!
//! ClipCatcher calls `save-pdf` once per step and each call starts with empty
//! memory: "start" sends the styling, "clip" one clip at a time, and "finish"
//! the cover and the contents, for the clips that worked.

mod host;
mod markdown;
mod style;

use serde::Deserialize;

pub use host::{Host, Refused};
use markdown::{direction, escape, Dir};

/// The payload was not one this plugin understands.
pub const BAD_PAYLOAD: i32 = 100;
/// The clip came back in a form this plugin can't read.
pub const BAD_CLIP: i32 = 101;

#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "camelCase")]
enum Step {
    Start { options: Options },
    Clip { options: Options, clip: Clip },
    Finish { options: Options, clips: Vec<Clip> },
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Options {
    title: String,
    /// The folder the clips came from, or empty.
    #[serde(default)]
    from: String,
    /// Today, as YYYY-MM-DD.
    date: String,
    paper: String,
    cover: bool,
    contents: bool,
    pictures: bool,
    source_address: bool,
    new_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Clip {
    item_id: String,
    number: u32,
    title: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    date: String,
}

#[derive(Deserialize)]
struct Text {
    #[serde(default)]
    body: String,
}

/// Do one step. Returns 0, or a number ClipCatcher shows as a failed step.
pub fn run(host: &mut impl Host, payload: &[u8]) -> i32 {
    let Ok(step) = serde_json::from_slice(payload) else {
        return BAD_PAYLOAD;
    };
    let result = match step {
        Step::Start { options } => host.write("style", &style::sheet(&options)),
        Step::Clip { options, clip } => write_clip(host, &options, &clip),
        Step::Finish { options, clips } => finish(host, &options, &clips),
    };
    result.err().unwrap_or(0)
}

fn write_clip(host: &mut impl Host, options: &Options, clip: &Clip) -> Result<(), Refused> {
    let json = host.read_clip(&clip.item_id)?;
    let Text { body } = serde_json::from_slice(&json).map_err(|_| BAD_CLIP)?;
    drop(json); // memory is short; the text may be long
    let dir = direction(&[&clip.title, &body]);

    let mut head = format!("<h1{}>{}</h1>", direction(&[&clip.title]).unless(dir), escape(&clip.title));
    let site = site(&clip.url);
    let saved = match (site, long_date(&clip.date)) {
        ("", None) => String::new(),
        ("", Some(date)) => format!("Saved {date}"),
        (site, None) => escape(site),
        (site, Some(date)) => format!("{}, saved {date}", escape(site)),
    };
    if !saved.is_empty() || (options.source_address && !clip.url.is_empty()) {
        head.push_str("<p class=\"source\" dir=\"ltr\">");
        head.push_str(&saved);
        if options.source_address && !clip.url.is_empty() {
            let url = escape(&clip.url);
            head.push_str(&format!("<br><a href=\"{url}\">{url}</a>"));
        }
        head.push_str("</p>");
    }

    // Each piece must stand on its own, because ClipCatcher cleans every piece
    // by itself. So a long clip becomes several sections in a row.
    let mut open = format!("<section class=\"clip\" id=\"clip-{}\"{}>{head}", clip.number, dir.attribute());
    markdown::render(&body, &clip.title, dir, options.pictures, |html| {
        let piece = format!("{open}{html}</section>");
        open = format!("<section class=\"part\"{}>", dir.attribute());
        host.write("body", &piece)
    })
}

fn finish(host: &mut impl Host, options: &Options, clips: &[Clip]) -> Result<(), Refused> {
    if options.cover {
        let count = match clips.len() {
            1 => "1 clip".into(),
            n => format!("{n} clips"),
        };
        let from = match options.from.as_str() {
            "" => String::new(),
            from => format!(" from <bdi>{}</bdi>", escape(from)),
        };
        let date = long_date(&options.date).map_or(String::new(), |d| format!("<p>{d}</p>"));
        host.write(
            "cover",
            &format!(
                "<section class=\"cover\"><p class=\"title\"{}>{}</p><p>{count}{from}</p>{date}</section>",
                direction(&[&options.title]).attribute(),
                escape(&options.title),
            ),
        )?;
    }
    if options.contents && !clips.is_empty() {
        let mut html = String::from("<section class=\"contents\"><h1>Contents</h1><ol>");
        for clip in clips {
            html.push_str(&format!(
                "<li{}><a href=\"#clip-{}\">{}</a></li>",
                direction(&[&clip.title]).unless(Dir::Ltr),
                clip.number,
                escape(&clip.title),
            ));
        }
        html.push_str("</ol></section>");
        host.write("contents", &html)?;
    }
    Ok(())
}

/// "example.com" out of "https://www.example.com/a".
fn site(url: &str) -> &str {
    let rest = url.split_once("://").map_or("", |(_, rest)| rest);
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host)
}

/// "22 December 2026" out of "2026-12-22" or "2026-12-22T09:00:00Z".
fn long_date(date: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    let mut parts = date.get(..10)?.split('-');
    let year: u32 = parts.next()?.parse().ok()?;
    let month: usize = parts.next()?.parse().ok()?;
    let day: u32 = parts.next()?.parse().ok()?;
    let month = MONTHS.get(month.checked_sub(1)?)?;
    (1..=31).contains(&day).then(|| format!("{day} {month} {year}"))
}

#[cfg(test)]
mod tests;
