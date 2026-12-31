//! Scripts the browser runs inside pages. Their answers come from an
//! environment the page controls, so they are parsed as untrusted data.

use serde::Deserialize;

pub const TEXT: &str = include_str!("scripts/text.js");
pub const NAMES: &str = include_str!("scripts/names.js");
pub const STATE: &str = include_str!("scripts/state.js");
pub const ARTICLE: &str = include_str!("scripts/article.js");
pub const SELECTION: &str = include_str!("scripts/selection.js");
const HIDE: &str = include_str!("scripts/hide.js");
const FIND: &str = include_str!("scripts/find.js");

#[derive(Debug, Deserialize)]
pub struct PageText {
    /// Tells answers for this page from late ones for the page before it.
    pub url: String,
    pub text: String,
    pub article: bool,
}

#[derive(Debug, Deserialize)]
pub struct PageNames {
    pub classes: Vec<String>,
    pub ids: Vec<String>,
}

#[derive(Debug, Deserialize)]
pub struct PageState {
    pub unsaved: bool,
    pub scroll: f32,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq)]
pub struct Found {
    pub count: usize,
    pub current: usize,
}

fn quote(text: &str) -> String {
    // JSON strings are valid JavaScript strings.
    serde_json::Value::from(text).to_string()
}

pub fn hide(css: &str) -> String {
    format!("{HIDE}({})", quote(css))
}

/// Searches for `query`, or moves `step` matches on if it was searched for
/// already. An empty query clears the marks.
pub fn find(query: &str, step: i32) -> String {
    format!("{FIND}({}, {step})", quote(query))
}

pub fn scroll_to(position: f32) -> String {
    format!("(() => {{ window.scrollTo(0, {position}); return \"\"; }})()")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_text_cannot_become_code() {
        let script = find("\"); alert(1); (\"\u{2028}\\", 0);
        assert!(script.contains(r#"("\"); alert(1); (\""#), "{script}");
    }
}
