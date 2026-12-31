//! Decides which requests a page may make, and remembers why not.
//!
//! The rules are EasyList and EasyPrivacy, shipped inside the program so that
//! blocking works from the first request without contacting anyone. Newer copies
//! can be put in place of them with [`keep`].

use std::borrow::Cow;
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

use adblock::Engine;
use adblock::lists::{FilterSet, ParseOptions};
use adblock::request::Request;

const EASYLIST: &str = include_str!("../lists/easylist.txt");
const EASYPRIVACY: &str = include_str!("../lists/easyprivacy.txt");

/// What a request is for, which decides the rules that apply to it.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ResourceKind {
    Document,
    Frame,
    Script,
    Style,
    Image,
    Font,
    Media,
    Fetch,
    Other,
}

impl ResourceKind {
    fn rule_name(self) -> &'static str {
        match self {
            Self::Document => "document",
            Self::Frame => "subdocument",
            Self::Script => "script",
            Self::Style => "stylesheet",
            Self::Image => "image",
            Self::Font => "font",
            Self::Media => "media",
            Self::Fetch => "xmlhttprequest",
            Self::Other => "other",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Document => "page",
            Self::Frame => "frame",
            Self::Script => "script",
            Self::Style => "stylesheet",
            Self::Image => "image",
            Self::Font => "font",
            Self::Media => "media",
            Self::Fetch => "background request",
            Self::Other => "request",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FilterList {
    EasyList,
    EasyPrivacy,
}

impl FilterList {
    pub const ALL: [Self; 2] = [Self::EasyList, Self::EasyPrivacy];

    /// Where its authors publish it.
    pub fn address(self) -> &'static str {
        match self {
            Self::EasyList => "https://easylist.to/easylist/easylist.txt",
            Self::EasyPrivacy => "https://easylist.to/easylist/easyprivacy.txt",
        }
    }

    fn file_name(self) -> &'static str {
        match self {
            Self::EasyList => "easylist.txt",
            Self::EasyPrivacy => "easyprivacy.txt",
        }
    }

    fn built_in(self) -> &'static str {
        match self {
            Self::EasyList => EASYLIST,
            Self::EasyPrivacy => EASYPRIVACY,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::EasyList => "EasyList",
            Self::EasyPrivacy => "EasyPrivacy",
        }
    }

    pub fn reason(self) -> &'static str {
        match self {
            Self::EasyList => "Advertising",
            Self::EasyPrivacy => "Tracking",
        }
    }
}

/// The text of each list, in the order of [`FilterList::ALL`].
type Texts = [Cow<'static, str>; 2];

pub struct Shield {
    engine: Engine,
    texts: Texts,
}

impl Shield {
    /// Compiles the newest lists there are. `cache` holds lists that were fetched
    /// later than the built-in ones, and the compiled form between runs. If that
    /// is missing, damaged or out of date it is rebuilt.
    pub fn load(cache: Option<&Path>) -> Self {
        let texts = FilterList::ALL.map(|list| newest(list, cache));
        let key = fingerprint(&texts);
        let cache = cache.map(|directory| directory.join(format!("shield-{key:016x}.bin")));
        if let Some(path) = &cache
            && let Ok(bytes) = std::fs::read(path)
        {
            let mut engine = Engine::default();
            match engine.deserialize(&bytes) {
                Ok(()) => return Self { engine, texts },
                Err(error) => log::warn!("rebuilding the filter cache: {error:?}"),
            }
        }
        let shield = Self::from_rules(texts);
        if let Some(path) = &cache
            && let Err(error) = replace_cache(path, &shield.engine.serialize())
        {
            log::warn!("could not cache the filter lists: {error}");
        }
        shield
    }

    fn from_rules(texts: Texts) -> Self {
        // Debug mode keeps the text of each rule, which the privacy panel shows.
        let mut set = FilterSet::new(true);
        for text in &texts {
            set.add_filter_list(text.clone().into_owned(), ParseOptions::default());
        }
        Self {
            engine: Engine::new_with_filter_set(set),
            texts,
        }
    }

    /// Finds which list a rule came from. This scans the lists, so call it for
    /// what is on screen rather than for every request.
    pub fn list_of(&self, rule: &str) -> Option<FilterList> {
        let has = |text: &str| {
            text.match_indices(rule).any(|(start, _)| {
                let before = start == 0 || text.as_bytes()[start - 1] == b'\n';
                let after = text.as_bytes().get(start + rule.len());
                before && matches!(after, None | Some(b'\n' | b'\r'))
            })
        };
        if rule.is_empty() {
            return None;
        }
        // EasyPrivacy first: a rule in both is about tracking.
        let mut lists = FilterList::ALL.into_iter().zip(&self.texts).rev();
        lists.find(|(_, text)| has(text)).map(|(list, _)| list)
    }

    /// Returns the rule that forbids the request, if there is one.
    pub fn blocks(&self, url: &str, page: &str, kind: ResourceKind) -> Option<String> {
        let request = Request::new(url, page, kind.rule_name(), "get").ok()?;
        let result = self.engine.check_network_request(&request);
        result.should_block().then(|| {
            result
                .filter
                .and_then(|filter| filter.raw_line)
                .unwrap_or_default()
        })
    }

    /// CSS that hides the empty spaces blocked adverts leave behind.
    pub fn hiding_css(&self, url: &str, classes: &[String], ids: &[String]) -> String {
        let resources = self.engine.url_cosmetic_resources(url);
        let mut selectors: Vec<String> = resources.hide_selectors.into_iter().collect();
        if !resources.generichide {
            selectors.extend(self.engine.hidden_class_id_selectors(
                classes,
                ids,
                &resources.exceptions,
            ));
        }
        let unique: HashSet<String> = selectors.into_iter().collect();
        // One rule per selector: a selector Servo cannot parse would otherwise
        // take the whole group down with it.
        unique
            .into_iter()
            .filter(|selector| !selector.contains(['{', '}', '<']))
            .map(|selector| format!("{selector}{{display:none!important}}\n"))
            .collect()
    }
}

fn fingerprint(texts: &Texts) -> u64 {
    let mut hasher = DefaultHasher::new();
    (texts, env!("CARGO_PKG_VERSION")).hash(&mut hasher);
    hasher.finish()
}

/// Reads when a list was made, as a number that grows, and makes sure that it is
/// the right list and not, say, the sign-in page of a hotel network.
fn version(list: FilterList, text: &str) -> Result<u64, String> {
    let mut head = text.lines().take(20);
    if !head.next().is_some_and(|line| line.starts_with("[Adblock")) {
        return Err("it is not a filter list".to_owned());
    }
    let (mut title, mut version) = (None, None);
    for line in head {
        if let Some(value) = line.strip_prefix("! Title:") {
            title = Some(value.trim());
        } else if let Some(value) = line.strip_prefix("! Version:") {
            version = value.trim().parse().ok();
        }
    }
    if title != Some(list.name()) {
        return Err(format!("it is not {}", list.name()));
    }
    version.ok_or_else(|| "it does not say how old it is".to_owned())
}

fn newest(list: FilterList, cache: Option<&Path>) -> Cow<'static, str> {
    let built_in = list.built_in();
    let fetched =
        cache.and_then(|cache| std::fs::read_to_string(cache.join(list.file_name())).ok());
    match fetched {
        Some(text) if version(list, &text).ok() > version(list, built_in).ok() => text.into(),
        _ => built_in.into(),
    }
}

/// Stores a list that was just fetched, for the next [`Shield::load`]. Returns
/// whether it is newer than the one in use.
pub fn keep(cache: &Path, list: FilterList, text: &str) -> Result<bool, String> {
    let fetched = version(list, text)?;
    let current = newest(list, Some(cache));
    if version(list, &current).is_ok_and(|current| fetched <= current) {
        return Ok(false);
    }
    // Lists change by a few rules a day. Half a list is a broken download.
    if text.len() < current.len() / 2 {
        return Err("it is much shorter than the last one".to_owned());
    }
    let path = cache.join(list.file_name());
    let partial = path.with_extension("partial");
    std::fs::create_dir_all(cache)
        .and_then(|()| std::fs::write(&partial, text))
        .and_then(|()| std::fs::rename(&partial, &path))
        .map_err(|error| error.to_string())?;
    Ok(true)
}

fn replace_cache(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(directory) = path.parent() {
        std::fs::create_dir_all(directory)?;
        for entry in std::fs::read_dir(directory)?.flatten() {
            let name = entry.file_name();
            if name.to_string_lossy().starts_with("shield-") {
                std::fs::remove_file(entry.path())?;
            }
        }
    }
    let partial = path.with_extension("partial");
    std::fs::write(&partial, bytes)?;
    std::fs::rename(partial, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shield() -> Shield {
        Shield::from_rules([
            "||ads.example^\n##.ad-banner\nnews.example##.sponsored\n".into(),
            "||tracker.example^$third-party\n@@||tracker.example/allowed.js\n".into(),
        ])
    }

    #[test]
    fn blocks_a_tracker_and_says_why() {
        let rule = shield().blocks(
            "https://tracker.example/t.js",
            "https://news.example/",
            ResourceKind::Script,
        );
        assert_eq!(rule.as_deref(), Some("||tracker.example^$third-party"));
    }

    #[test]
    fn respects_exceptions_and_first_party_requests() {
        let shield = shield();
        for (url, page) in [
            (
                "https://tracker.example/allowed.js",
                "https://news.example/",
            ),
            ("https://tracker.example/t.js", "https://tracker.example/"),
            ("https://news.example/app.js", "https://news.example/"),
        ] {
            assert_eq!(
                shield.blocks(url, page, ResourceKind::Script),
                None,
                "{url}"
            );
        }
    }

    #[test]
    fn ignores_addresses_it_cannot_parse() {
        assert_eq!(shield().blocks("nonsense", "", ResourceKind::Other), None);
    }

    #[test]
    fn hides_generic_and_site_specific_leftovers() {
        let shield = shield();
        let css = shield.hiding_css("https://news.example/", &["ad-banner".into()], &[]);
        assert!(css.contains(".ad-banner{display:none!important}"), "{css}");
        assert!(css.contains(".sponsored{"), "{css}");
        let css = shield.hiding_css("https://other.example/", &[], &[]);
        assert!(!css.contains("sponsored"), "{css}");
    }

    #[test]
    fn real_lists_survive_the_cache() {
        let directory = std::env::temp_dir().join(format!("comet-shield-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        for _ in 0..2 {
            let shield = Shield::load(Some(&directory));
            let rule = shield
                .blocks(
                    "https://www.google-analytics.com/analytics.js",
                    "https://news.example/",
                    ResourceKind::Script,
                )
                .expect("analytics should be blocked");
            assert_eq!(
                shield.list_of(&rule),
                Some(FilterList::EasyPrivacy),
                "{rule}"
            );
        }
        assert_eq!(std::fs::read_dir(&directory).unwrap().count(), 1);
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn a_damaged_cache_is_rebuilt() {
        let directory = std::env::temp_dir().join(format!("comet-damaged-{}", std::process::id()));
        std::fs::create_dir_all(&directory).unwrap();
        let texts = FilterList::ALL.map(|list| list.built_in().into());
        let path = directory.join(format!("shield-{:016x}.bin", fingerprint(&texts)));
        std::fs::write(&path, b"garbage").unwrap();
        let shield = Shield::load(Some(&directory));
        assert!(
            shield
                .blocks(
                    "https://securepubads.g.doubleclick.net/tag/js/gpt.js",
                    "https://news.example/",
                    ResourceKind::Script
                )
                .is_some()
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    /// The built-in list with another date and one more rule.
    fn later(list: FilterList, version: u64) -> String {
        let text = list.built_in();
        let start = text.find("! Version: ").unwrap() + "! Version: ".len();
        let end = start + text[start..].find('\n').unwrap();
        format!(
            "{}{version}{}||brand-new.example^\n",
            &text[..start],
            &text[end..]
        )
    }

    #[test]
    fn a_newer_list_takes_over_and_an_older_one_does_not() {
        let directory = std::env::temp_dir().join(format!("comet-lists-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        let blocks_new = || {
            Shield::load(Some(&directory))
                .blocks(
                    "https://brand-new.example/a.js",
                    "https://news.example/",
                    ResourceKind::Script,
                )
                .is_some()
        };
        let list = FilterList::EasyList;
        assert_eq!(keep(&directory, list, list.built_in()), Ok(false));
        assert_eq!(
            keep(&directory, list, &later(list, 202001010000)),
            Ok(false)
        );
        assert!(!blocks_new());
        assert_eq!(keep(&directory, list, &later(list, 209901010000)), Ok(true));
        assert!(blocks_new());
        assert_eq!(
            keep(&directory, list, &later(list, 209901010000)),
            Ok(false)
        );
        std::fs::remove_dir_all(&directory).unwrap();
    }

    #[test]
    fn refuses_what_is_not_the_list() {
        let directory = std::env::temp_dir().join(format!("comet-refused-{}", std::process::id()));
        let list = FilterList::EasyPrivacy;
        let newer = later(list, 209901010000);
        for text in [
            "<!doctype html><title>Sign in</title>",
            &later(FilterList::EasyList, 209901010000),
            &newer[..newer.len() / 3],
            "",
        ] {
            assert!(keep(&directory, list, text).is_err());
        }
        assert!(!directory.exists());
    }
}
