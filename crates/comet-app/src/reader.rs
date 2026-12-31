//! Reader mode: turns the description of an article into a page of its own.

use std::fmt::Write;

use serde::Deserialize;
use url::Url;

#[derive(Debug, Deserialize)]
pub struct Article {
    title: String,
    #[serde(default)]
    author: String,
    #[serde(default)]
    site: String,
    #[serde(default)]
    language: String,
    #[serde(default)]
    direction: String,
    blocks: Vec<Block>,
}

#[derive(Debug, Deserialize)]
struct Block {
    kind: String,
    #[serde(default)]
    runs: Vec<Run>,
    #[serde(default)]
    source: String,
    #[serde(default)]
    text: String,
}

#[derive(Debug, Deserialize)]
struct Run {
    text: String,
    #[serde(default)]
    link: Option<String>,
    #[serde(default)]
    strong: bool,
    #[serde(default)]
    emphasis: bool,
    #[serde(default)]
    code: bool,
}

/// The address an article is shown under.
pub fn address(page: &Url) -> Url {
    let mut url = Url::parse("comet:reader").expect("a constant that a test covers");
    url.query_pairs_mut().append_pair("page", page.as_str());
    url
}

impl Article {
    fn minutes(&self) -> usize {
        let words: usize = self
            .blocks
            .iter()
            .flat_map(|block| &block.runs)
            .map(|run| run.text.split_whitespace().count())
            .sum();
        words.div_ceil(230).max(1)
    }

    /// Every piece of text is escaped here, so the page cannot sneak in markup.
    pub fn html(&self, dark: bool, accent: egui::Color32) -> String {
        let mut out = String::with_capacity(32 * 1024);
        let minutes = self.minutes();
        let byline: Vec<String> = [
            self.site.trim().to_owned(),
            self.author.trim().to_owned(),
            format!("{minutes} minute read"),
        ]
        .into_iter()
        .filter(|part| !part.is_empty() && !part.starts_with("http"))
        .map(|part| escape(&part))
        .collect();
        let direction = if self.direction == "rtl" {
            "rtl"
        } else {
            "ltr"
        };
        let accent = format!("rgb({},{},{})", accent.r(), accent.g(), accent.b());
        let _ = write!(
            out,
            "<!doctype html><html lang=\"{}\" dir=\"{direction}\" class=\"{}\"><meta charset=utf-8>\
             <title>{title}</title><style>:root{{--accent:{accent}}}{STYLE}</style>\
             <main><header><p class=byline>{}</p><h1>{title}</h1></header>",
            escape(&self.language),
            if dark { "dark" } else { "light" },
            byline.join(" <span>/</span> "),
            title = escape(&self.title),
        );
        let mut in_list = false;
        for block in &self.blocks {
            let is_item = block.kind == "item";
            if is_item != in_list {
                out.push_str(if is_item { "<ul>" } else { "</ul>" });
                in_list = is_item;
            }
            let tag = match block.kind.as_str() {
                "image" => {
                    if Url::parse(&block.source)
                        .is_ok_and(|u| matches!(u.scheme(), "http" | "https"))
                    {
                        let _ = write!(
                            out,
                            "<img src=\"{}\" alt=\"{}\">",
                            escape(&block.source),
                            escape(&block.text)
                        );
                    }
                    continue;
                }
                "code" => {
                    out.push_str("<pre>");
                    for run in &block.runs {
                        out.push_str(&escape(&run.text));
                    }
                    out.push_str("</pre>");
                    continue;
                }
                "heading" => "h2",
                "subheading" => "h3",
                "item" => "li",
                "quote" => "blockquote",
                "caption" => "p class=caption",
                "row" => "p class=row",
                _ => "p",
            };
            let _ = write!(out, "<{tag}>");
            for run in &block.runs {
                write_run(&mut out, run);
            }
            let _ = write!(out, "</{}>", tag.split(' ').next().unwrap_or(tag));
        }
        if in_list {
            out.push_str("</ul>");
        }
        out.push_str("</main></html>");
        out
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }
}

fn write_run(out: &mut String, run: &Run) {
    let link = run
        .link
        .as_deref()
        .and_then(|link| Url::parse(link).ok())
        .filter(|url| matches!(url.scheme(), "http" | "https"));
    let mut close = Vec::new();
    if let Some(link) = &link {
        let _ = write!(out, "<a href=\"{}\">", escape(link.as_str()));
        close.push("</a>");
    }
    for (wanted, open, end) in [
        (run.strong, "<b>", "</b>"),
        (run.emphasis, "<i>", "</i>"),
        (run.code, "<code>", "</code>"),
    ] {
        if wanted {
            out.push_str(open);
            close.push(end);
        }
    }
    out.push_str(&escape(&run.text).replace('\n', "<br>"));
    for end in close.iter().rev() {
        out.push_str(end);
    }
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(character),
        }
    }
    out
}

/// A measure of about 66 characters, generous leading, and headings that are
/// told apart by weight and space rather than size alone.
const STYLE: &str = "
.light{--paper:#fbfcfc;--ink:#1a2327;--quiet:#5b686d;--line:#d9e0e2;--well:#eef2f3}
.dark{--paper:#14191c;--ink:#d8dfe2;--quiet:#94a1a7;--line:#2c3539;--well:#1d2427}
html{background:var(--paper);color:var(--ink);font:20px/1.62 Charter,'Bitstream Charter','Source Serif 4','Iowan Old Style',Georgia,'Noto Serif','DejaVu Serif',serif}
body{margin:0}
main{max-width:34em;margin:0 auto;padding:4.5em 1.5em 8em}
header{margin-bottom:2.4em;padding-bottom:1.6em;border-bottom:1px solid var(--line)}
h1{font-size:2.1em;line-height:1.14;letter-spacing:-.015em;margin:0;font-weight:700}
h2{font-size:1.36em;line-height:1.25;margin:2.1em 0 .6em;font-weight:700}
h3{font-size:1.06em;line-height:1.35;margin:1.8em 0 .4em;font-weight:700}
p,ul,blockquote,pre{margin:0 0 1.1em}
.byline{color:var(--quiet);font-size:.8em;margin:0 0 1em}
.byline span{color:var(--accent)}
a{color:inherit;text-decoration:underline;text-decoration-color:var(--accent);text-decoration-thickness:2px;text-underline-offset:3px}
ul{padding-left:1.2em}
li{margin-bottom:.4em}
li::marker{color:var(--accent)}
blockquote{padding-left:1.2em;border-left:3px solid var(--accent);color:var(--quiet);font-style:italic}
img{display:block;max-width:100%;height:auto;margin:1.8em auto .7em;border-radius:4px}
.caption{color:var(--quiet);font-size:.8em;line-height:1.45;margin-bottom:2em}
.row{font-size:.86em;margin:0;padding:.4em 0;border-bottom:1px solid var(--line)}
code,pre{font-family:'JetBrains Mono','SF Mono',Consolas,'DejaVu Sans Mono',monospace;font-size:.82em;background:var(--well);border-radius:4px}
code{padding:.1em .3em}
pre{padding:1em 1.2em;overflow-x:auto;line-height:1.5;white-space:pre}
::selection{background:var(--accent);color:var(--paper)}
";

#[cfg(test)]
mod tests {
    use super::*;

    fn article(blocks: &str) -> Article {
        serde_json::from_str(&format!(
            r#"{{"title":"A <b>title</b>","site":"x.example","blocks":{blocks}}}"#
        ))
        .unwrap()
    }

    fn html(blocks: &str) -> String {
        article(blocks).html(false, egui::Color32::RED)
    }

    #[test]
    fn hostile_text_stays_text() {
        let html = html(
            r#"[{"kind":"paragraph","runs":[{"text":"<script>alert(1)</script>"}]},
                {"kind":"paragraph","runs":[{"text":"x","link":"javascript:alert(1)"}]},
                {"kind":"image","source":"https://x.example/\"onerror=\"a","text":"\"><script>"},
                {"kind":"image","source":"file:///etc/passwd"},
                {"kind":"<script>","runs":[{"text":"y"}]}]"#,
        );
        assert!(!html.contains("<script"), "{html}");
        assert!(!html.contains("javascript:"));
        assert!(!html.contains("file:"));
        assert!(!html.contains("\"onerror"));
        assert!(html.contains("A &lt;b&gt;title&lt;/b&gt;"));
    }

    #[test]
    fn lists_are_opened_and_closed() {
        let html = html(
            r#"[{"kind":"item","runs":[{"text":"one"}]},{"kind":"item","runs":[{"text":"two"}]},
                {"kind":"paragraph","runs":[{"text":"after","strong":true}]},
                {"kind":"item","runs":[{"text":"three"}]}]"#,
        );
        assert!(html.contains(
            "<ul><li>one</li><li>two</li></ul><p><b>after</b></p><ul><li>three</li></ul>"
        ));
    }

    #[test]
    fn the_address_remembers_the_page() {
        let page = Url::parse("https://x.example/a?b=1").unwrap();
        let url = address(&page);
        let (_, original) = url.query_pairs().next().unwrap();
        assert_eq!(original, page.as_str());
    }
}
