//! View source: fetches a page once more and lists its text with line numbers.
//!
//! What comes out is markup of ours around text that is escaped piece by piece,
//! so nothing in the page can run, load or link anywhere.

use std::fmt::Write;
use std::io::Read;

use encoding_rs::{Encoding, UTF_8, WINDOWS_1252};
use url::Url;

use crate::downloads;
use crate::reader::escape;

pub use comet_engine::SOURCE_SCHEME as SCHEME;

/// More than this makes a page too slow to scroll.
const MOST: usize = 2 * 1024 * 1024;

/// The address that shows the source of `page`, if it can be fetched.
pub fn address(page: &Url) -> Option<Url> {
    if !matches!(page.scheme(), "http" | "https" | "file") {
        return None;
    }
    let mut page = page.clone();
    page.set_fragment(None);
    Url::parse(&format!("{SCHEME}:{page}")).ok()
}

/// The page that an address made by [`address`] is about.
pub fn page(url: &Url) -> Option<Url> {
    let page = url.as_str().strip_prefix(SCHEME)?.strip_prefix(':')?;
    let page = Url::parse(page).ok()?;
    address(&page).map(|_| page)
}

/// Fetches a page and writes down its source. This can take a while.
pub fn show(page: &Url, cookies: Option<&str>) -> String {
    match fetch(page, cookies) {
        Ok(found) => list(page, &found),
        Err(reason) => write_page(page, &format!("Could not fetch the page: {reason}"), "", 0),
    }
}

struct Found {
    text: String,
    markup: bool,
    cut: bool,
}

fn fetch(page: &Url, cookies: Option<&str>) -> Result<Found, String> {
    let (body, kind): (Box<dyn Read>, String) = if page.scheme() == "file" {
        let path = page
            .to_file_path()
            .map_err(|()| "that is not a file".to_owned())?;
        let kind = match path.extension().and_then(|end| end.to_str()) {
            Some("html" | "htm" | "xhtml" | "svg" | "xml") | None => "text/html",
            _ => "text/plain",
        };
        let file = std::fs::File::open(path).map_err(|e| e.to_string())?;
        (Box::new(file), kind.to_owned())
    } else {
        let response = downloads::get(page, cookies)?;
        let kind = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .unwrap_or("text/html")
            .to_ascii_lowercase();
        (Box::new(response.into_body().into_reader()), kind)
    };
    let mut bytes = Vec::new();
    body.take(MOST as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    let cut = bytes.len() > MOST;
    bytes.truncate(MOST);
    let text = decode(&bytes, &kind);
    if text.contains('\0') {
        return Err("it is not text".to_owned());
    }
    Ok(Found {
        text,
        markup: kind.contains("html") || kind.contains("xml"),
        cut,
    })
}

/// Reads the bytes in the encoding that the server or the page itself names.
fn decode(bytes: &[u8], kind: &str) -> String {
    let start = String::from_utf8_lossy(&bytes[..bytes.len().min(1024)]).to_ascii_lowercase();
    let named = [kind, &start].into_iter().find_map(|text| {
        let (_, after) = text.split_once("charset=")?;
        let after = after.trim_start_matches(['"', '\'', ' ']);
        let name = after.split(['"', '\'', ';', ' ', '>', '/']).next()?;
        Encoding::for_label(name.as_bytes())
    });
    let encoding = named.unwrap_or_else(|| {
        // The limit may have cut the last character in two.
        match std::str::from_utf8(bytes) {
            Err(error) if error.valid_up_to() + 4 <= MOST => WINDOWS_1252,
            _ => UTF_8,
        }
    });
    encoding.decode(bytes).0.into_owned()
}

fn list(page: &Url, found: &Found) -> String {
    let text = found.text.replace("\r\n", "\n").replace('\r', "\n");
    let mut code = String::with_capacity(text.len() * 2);
    if found.markup {
        for (kind, piece) in pieces(&text) {
            match kind.class() {
                Some(class) => {
                    let _ = write!(code, "<span class={class}>{}</span>", escape(piece));
                }
                None => code.push_str(&escape(piece)),
            }
        }
    } else {
        code.push_str(&escape(&text));
    }
    let note = if found.cut {
        "Only the first 2 MB are shown."
    } else {
        ""
    };
    write_page(page, note, &code, text.lines().count())
}

fn write_page(page: &Url, note: &str, code: &str, lines: usize) -> String {
    let mut out = String::with_capacity(code.len() + lines * 7 + STYLE.len() + 512);
    let _ = write!(
        out,
        "<!doctype html><meta charset=utf-8><title>Source of {}</title><style>{STYLE}</style>",
        escape(crate::address::site(page).as_str())
    );
    if !note.is_empty() {
        let _ = write!(out, "<p>{}</p>", escape(note));
    }
    // The numbers have a column of their own, so that they are not copied along
    // with the text. A line break right after <pre> would be dropped.
    out.push_str("<main><pre class=numbers aria-hidden=true>");
    for line in 1..=lines {
        let _ = writeln!(out, "{line}");
    }
    let _ = write!(out, "</pre><pre class=code>\n{code}</pre></main>");
    out
}

const STYLE: &str = "\
:root{color-scheme:light dark;--back:#fff;--ink:#1c2328;--quiet:#66727a;--edge:#eef1f2;\
--tag:#8a1f6b;--name:#9a5200;--value:#1f57b8;--note:#3f6b30}\
@media (prefers-color-scheme:dark){:root{--back:#16191b;--ink:#dfe5e8;--quiet:#8f9aa1;\
--edge:#1e2325;--tag:#f08fc8;--name:#f0b568;--value:#8fb8fb;--note:#94c47f}}\
html{background:var(--back);color:var(--ink)}body{margin:0}\
p{font:14px system-ui,sans-serif;margin:0;padding:12px 16px;background:var(--edge)}\
main{display:flex;min-height:100vh}pre{margin:0;padding:10px 0;font:12.5px/1.55 ui-monospace,Menlo,Consolas,\
'DejaVu Sans Mono',monospace;tab-size:4;font-variant-ligatures:none}\
.numbers{flex:none;min-width:3.5em;padding-right:12px;text-align:right;color:var(--quiet);\
background:var(--edge);user-select:none}\
.code{flex:1;padding-left:14px;padding-right:14px}\
.t{color:var(--tag)}.n{color:var(--name)}.v{color:var(--value)}.c{color:var(--note)}";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Text,
    Tag,
    Name,
    Value,
    Comment,
}

impl Kind {
    fn class(self) -> Option<&'static str> {
        match self {
            Self::Text => None,
            Self::Tag => Some("t"),
            Self::Name => Some("n"),
            Self::Value => Some("v"),
            Self::Comment => Some("c"),
        }
    }
}

/// What is left of a text, and the pieces taken from it so far.
struct Pieces<'a> {
    rest: &'a str,
    found: Vec<(Kind, &'a str)>,
}

impl Pieces<'_> {
    /// Takes everything up to a place, or all of it if there is no such place.
    fn take(&mut self, kind: Kind, end: Option<usize>) {
        let (piece, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        if !piece.is_empty() {
            self.found.push((kind, piece));
        }
    }

    /// Everything in a tag after its name, up to and including its end.
    fn take_attributes(&mut self) {
        let mut after_equals = false;
        while let Some(first) = self.rest.chars().next() {
            let space = |c: char| c.is_ascii_whitespace();
            match first {
                '>' => return self.take(Kind::Tag, Some(1)),
                '/' if !after_equals => self.take(Kind::Tag, Some(1)),
                '=' if !after_equals => {
                    self.take(Kind::Text, Some(1));
                    after_equals = true;
                }
                '"' | '\'' if after_equals => {
                    let end = self.rest[1..].find(first).map(|at| at + 2);
                    self.take(Kind::Value, end);
                    after_equals = false;
                }
                _ if space(first) => self.take(Kind::Text, self.rest.find(|c| !space(c))),
                _ if after_equals => {
                    self.take(Kind::Value, self.rest.find(|c| space(c) || c == '>'));
                    after_equals = false;
                }
                _ => {
                    let end = self.rest.find(|c| space(c) || matches!(c, '=' | '>' | '/'));
                    self.take(Kind::Name, end);
                }
            }
        }
    }
}

/// Splits markup into pieces to colour. Together they are the text again.
fn pieces(text: &str) -> Vec<(Kind, &str)> {
    let mut pieces = Pieces {
        rest: text,
        found: Vec::new(),
    };
    while !pieces.rest.is_empty() {
        pieces.take(Kind::Text, pieces.rest.find('<'));
        let rest = pieces.rest;
        if rest.starts_with("<!--") {
            pieces.take(Kind::Comment, rest.find("-->").map(|at| at + 3));
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            pieces.take(Kind::Comment, rest.find('>').map(|at| at + 1));
            continue;
        }
        let closing = rest.starts_with("</");
        let start = (if closing { 2 } else { 1 }).min(rest.len());
        if !rest[start..].starts_with(|c: char| c.is_ascii_alphabetic()) {
            // Only a sign, or the end.
            pieces.take(Kind::Text, Some(start));
            continue;
        }
        let end = rest[start..]
            .find(|c: char| c.is_ascii_whitespace() || matches!(c, '/' | '>'))
            .map_or(rest.len(), |at| at + start);
        let name = rest[start..end].to_ascii_lowercase();
        pieces.take(Kind::Tag, Some(end));
        pieces.take_attributes();
        if !closing && matches!(name.as_str(), "script" | "style" | "textarea" | "title") {
            // Signs in here do not begin a tag.
            let end = find_ignoring_case(pieces.rest, &format!("</{name}"));
            pieces.take(Kind::Text, end);
        }
    }
    pieces.found
}

/// Finds something that begins with a `<`.
fn find_ignoring_case(text: &str, needle: &str) -> Option<usize> {
    text.match_indices('<').map(|(at, _)| at).find(|at| {
        text.as_bytes()[*at..]
            .get(..needle.len())
            .is_some_and(|found| found.eq_ignore_ascii_case(needle.as_bytes()))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn split(text: &str) -> Vec<(Kind, &str)> {
        let found = pieces(text);
        let together: String = found.iter().map(|(_, piece)| *piece).collect();
        assert_eq!(together, text);
        found
    }

    #[test]
    fn colours_the_parts_of_a_tag() {
        use Kind::{Comment, Name, Tag, Text, Value};
        assert_eq!(
            split("<!doctype html><a href=\"x>y\" b=1 c>hi</a><!-- <b> -->"),
            [
                (Comment, "<!doctype html>"),
                (Tag, "<a"),
                (Text, " "),
                (Name, "href"),
                (Text, "="),
                (Value, "\"x>y\""),
                (Text, " "),
                (Name, "b"),
                (Text, "="),
                (Value, "1"),
                (Text, " "),
                (Name, "c"),
                (Tag, ">"),
                (Text, "hi"),
                (Tag, "</a"),
                (Tag, ">"),
                (Comment, "<!-- <b> -->"),
            ]
        );
    }

    #[test]
    fn scripts_hold_no_tags() {
        let found = split("<script>if (a<b) '<p>'</SCRIPT><p>");
        assert_eq!(found[2], (Kind::Text, "if (a<b) '<p>'"));
        assert_eq!(found[5], (Kind::Tag, "<p"));
    }

    #[test]
    fn broken_markup_is_still_shown() {
        for text in [
            "",
            "<",
            "</",
            "<!--",
            "<!",
            "a < b",
            "<a href=\"",
            "<a href='é",
            "<é>",
            "<a =",
            "</>",
            "<script>",
            "<a/é=é>",
            "<?php",
            "<<<>>>",
            "<a b=c",
            "<title>é",
        ] {
            split(text);
        }
    }

    #[test]
    fn nothing_of_the_page_survives_as_markup() {
        let url = Url::parse("https://a.example/<b>?\"").unwrap();
        for markup in [true, false] {
            let found = Found {
                text: "</pre><script>alert(1)</script><img src=x onerror=\"y\">".into(),
                markup,
                cut: false,
            };
            let html = list(&url, &found);
            assert_eq!(html.matches("<script").count(), 0, "{html}");
            assert_eq!(html.matches("<img").count(), 0);
            assert_eq!(html.matches("</pre>").count(), 2);
        }
    }

    #[test]
    fn addresses_lead_back_to_the_page() {
        let parse = |text: &str| Url::parse(text).unwrap();
        for text in ["https://a.example/x?y=1&z", "file:///tmp/a%20b.html"] {
            let shown = address(&parse(text)).unwrap();
            assert_eq!(shown.as_str(), format!("view-source:{text}"));
            assert_eq!(page(&shown), Some(parse(text)));
        }
        assert_eq!(
            address(&parse("https://a.example/#part")).unwrap().as_str(),
            "view-source:https://a.example/"
        );
        for text in [
            "comet:start",
            "javascript:alert(1)",
            "view-source:https://a.example/",
        ] {
            assert_eq!(address(&parse(text)), None, "{text}");
        }
        assert_eq!(page(&parse("view-source:javascript:alert(1)")), None);
        assert_eq!(page(&parse("https://a.example/")), None);
    }

    #[test]
    fn reads_the_encoding_that_is_named() {
        assert_eq!(decode("é".as_bytes(), "text/html"), "é");
        assert_eq!(decode(b"\xe9", "text/html"), "é");
        assert_eq!(decode(b"\xa4", "text/html; charset=\"iso-8859-15\""), "€");
        let page = b"<meta charset='shift_jis'>\x82\xa0";
        assert!(decode(page, "text/html").ends_with('あ'));
        let cut = [&vec![b'a'; MOST - 1][..], b"\xc3"].concat();
        assert!(decode(&cut, "text/html").ends_with("a\u{fffd}"));
    }
}
