//! Finds things by a few letters of their name, quickly enough to do it on
//! every key press with a hundred thousand pages of history.

use comet_store::HistoryEntry;
use nucleo_matcher::pattern::{CaseMatching, Normalization, Pattern};
use nucleo_matcher::{Config, Matcher, Utf32Str};

/// Something that can be found, prepared for matching.
pub struct Haystack {
    text: String,
    letters: u64,
}

impl Haystack {
    pub fn new(parts: &[&str]) -> Self {
        let text = parts.join(" ");
        Self {
            letters: letters(&text),
            text,
        }
    }
}

/// Which letters and digits occur in a text, one bit for each. Most candidates
/// lack a letter of the query, and this rules them out without reading them.
fn letters(text: &str) -> u64 {
    text.bytes().fold(0, |mask, byte| match byte {
        b'a'..=b'z' => mask | 1 << (byte - b'a'),
        b'A'..=b'Z' => mask | 1 << (byte - b'A'),
        b'0'..=b'9' => mask | 1 << (26 + byte - b'0'),
        // Accented letters can match plain ones, so any might be here.
        _ if !byte.is_ascii() => mask | ((1 << 36) - 1),
        _ => mask,
    })
}

pub struct Query {
    pattern: Pattern,
    letters: u64,
}

impl Query {
    pub fn new(text: &str) -> Self {
        Self {
            pattern: Pattern::parse(text, CaseMatching::Ignore, Normalization::Smart),
            // Only plain letters: the rest may be matched in other forms.
            letters: text
                .bytes()
                .filter(u8::is_ascii_alphanumeric)
                .fold(0, |mask, byte| mask | letters(&(byte as char).to_string())),
        }
    }

    /// How well something matches, or `None` if it does not.
    pub fn score(&self, haystack: &Haystack, scratch: &mut Scratch) -> Option<u32> {
        if haystack.letters & self.letters != self.letters {
            return None;
        }
        let text = Utf32Str::new(&haystack.text, &mut scratch.characters);
        self.pattern.score(text, &mut scratch.matcher)
    }
}

pub struct Scratch {
    matcher: Matcher,
    characters: Vec<char>,
}

impl Scratch {
    pub fn new() -> Self {
        Self {
            matcher: Matcher::new(Config::DEFAULT.match_paths()),
            characters: Vec::new(),
        }
    }
}

/// All of history, held in memory so that searching never waits for the disk.
#[derive(Default)]
pub struct HistoryIndex {
    entries: Vec<(HistoryEntry, Haystack)>,
}

impl HistoryIndex {
    pub fn new(entries: Vec<HistoryEntry>) -> Self {
        Self {
            entries: entries
                .into_iter()
                .map(|entry| {
                    let haystack = Haystack::new(&[&entry.title, without_scheme(&entry.url)]);
                    (entry, haystack)
                })
                .collect(),
        }
    }

    /// Keeps the index in step with a visit or a new title.
    pub fn update(&mut self, url: &str, title: Option<&str>, visited: Option<i64>) {
        let index = self
            .entries
            .iter()
            .position(|(entry, _)| entry.url == url)
            .unwrap_or_else(|| {
                self.entries.push((
                    HistoryEntry {
                        url: url.to_owned(),
                        title: String::new(),
                        visits: 0,
                        last_visit: 0,
                    },
                    Haystack::new(&[]),
                ));
                self.entries.len() - 1
            });
        let (entry, haystack) = &mut self.entries[index];
        if let Some(time) = visited {
            entry.visits += 1;
            entry.last_visit = time;
        }
        if let Some(title) = title {
            entry.title = title.to_owned();
        }
        *haystack = Haystack::new(&[&entry.title, without_scheme(&entry.url)]);
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn retain(&mut self, keep: impl Fn(&HistoryEntry) -> bool) {
        self.entries.retain(|(entry, _)| keep(entry));
    }

    /// Adds what was visited before this run to what was visited during it.
    pub fn merge(&mut self, older: Self) {
        let mut merged = older;
        for (entry, haystack) in std::mem::take(&mut self.entries) {
            match merged.entries.iter_mut().find(|(e, _)| e.url == entry.url) {
                Some(slot) => *slot = (entry, haystack),
                None => merged.entries.push((entry, haystack)),
            }
        }
        *self = merged;
    }

    /// The pages someone goes to most, judged by how often and how recently.
    pub fn favourites(&self, now: i64, count: usize) -> Vec<&HistoryEntry> {
        let mut best: Vec<&HistoryEntry> = self.entries.iter().map(|(entry, _)| entry).collect();
        let weight = |entry: &HistoryEntry| {
            let days = (now - entry.last_visit).max(0) as f64 / 86_400.0;
            f64::from(entry.visits) / (1.0 + days / 7.0)
        };
        best.sort_by(|a, b| weight(b).total_cmp(&weight(a)).then(a.url.cmp(&b.url)));
        let mut sites = std::collections::HashSet::new();
        best.retain(|entry| sites.insert(host(&entry.url).to_owned()));
        best.truncate(count);
        best
    }

    /// The best matches first. Uses every core, because this has to finish
    /// between two key presses.
    pub fn search(&self, query: &Query, now: i64, count: usize) -> Vec<(&HistoryEntry, u32)> {
        let threads = if self.entries.len() < 5_000 {
            1
        } else {
            std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
        };
        let chunk = self.entries.len().div_ceil(threads).max(1);
        let search_chunk = |entries: &'_ [(HistoryEntry, Haystack)]| {
            let mut scratch = Scratch::new();
            let mut found: Vec<(usize, u32)> = Vec::new();
            for (index, (entry, haystack)) in entries.iter().enumerate() {
                if let Some(score) = query.score(haystack, &mut scratch) {
                    found.push((index, score + familiarity(entry, now)));
                }
            }
            keep_best(&mut found, count);
            found
        };
        let mut found: Vec<(&HistoryEntry, u32)> = std::thread::scope(|scope| {
            let workers: Vec<_> = self
                .entries
                .chunks(chunk)
                .map(|entries| (entries, scope.spawn(move || search_chunk(entries))))
                .collect();
            workers
                .into_iter()
                .flat_map(|(entries, worker)| {
                    let found = worker.join().unwrap_or_default();
                    found
                        .into_iter()
                        .map(|(index, score)| (&entries[index].0, score))
                })
                .collect()
        });
        found.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.url.len().cmp(&b.0.url.len())));
        found.truncate(count);
        found
    }
}

fn keep_best(found: &mut Vec<(usize, u32)>, count: usize) {
    if found.len() > count && count > 0 {
        found.select_nth_unstable_by(count - 1, |a, b| b.1.cmp(&a.1));
        found.truncate(count);
    }
}

/// A bonus for pages visited often or lately, small enough that it only
/// decides between matches of similar quality.
pub fn familiarity(entry: &HistoryEntry, now: i64) -> u32 {
    let often = entry.visits.max(1).ilog2().min(8) * 4;
    let lately = match now - entry.last_visit {
        ..86_400 => 12,
        86_400..604_800 => 6,
        _ => 0,
    };
    often + lately
}

pub fn without_scheme(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, rest)| rest);
    rest.strip_prefix("www.").unwrap_or(rest)
}

fn host(url: &str) -> &str {
    without_scheme(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(url: &str, title: &str, visits: u32, last_visit: i64) -> HistoryEntry {
        HistoryEntry {
            url: url.into(),
            title: title.into(),
            visits,
            last_visit,
        }
    }

    fn index() -> HistoryIndex {
        HistoryIndex::new(vec![
            entry("https://doc.rust-lang.org/std/", "std - Rust", 9, 100),
            entry("https://crates.io/crates/servo", "servo - crates.io", 1, 50),
            entry("https://www.example.com/café", "Café Münster", 2, 10),
        ])
    }

    fn best(query: &str) -> Option<String> {
        let index = index();
        let found = index.search(&Query::new(query), 100, 5);
        found.first().map(|(entry, _)| entry.url.clone())
    }

    #[test]
    fn finds_pages_by_fragments_of_title_or_address() {
        for (query, url) in [
            ("rust std", "https://doc.rust-lang.org/std/"),
            ("crsrv", "https://crates.io/crates/servo"),
            ("cafe munster", "https://www.example.com/café"),
            ("CRATES", "https://crates.io/crates/servo"),
        ] {
            assert_eq!(best(query).as_deref(), Some(url), "{query}");
        }
        assert_eq!(best("zzz"), None);
    }

    #[test]
    fn quick_rejection_never_loses_a_match() {
        // The filter must agree with the matcher it is protecting.
        let mut scratch = Scratch::new();
        for query in ["é", "über", "a-b", "x_1", "ÅNG", "naïve q"] {
            for text in ["é", "uber über", "a-b", "X_1", "ångström", "naive Q"] {
                let query = Query::new(query);
                let haystack = Haystack::new(&[text]);
                let characters = Utf32Str::new(text, &mut scratch.characters);
                let direct = query.pattern.score(characters, &mut scratch.matcher);
                assert_eq!(query.score(&haystack, &mut scratch), direct, "{text}");
            }
        }
    }

    #[test]
    fn familiar_pages_win_ties() {
        let index = HistoryIndex::new(vec![
            entry("https://a.example/news", "News", 1, 0),
            entry("https://b.example/news", "News", 200, 1_000_000),
        ]);
        let found = index.search(&Query::new("news"), 1_000_000, 5);
        assert_eq!(found[0].0.url, "https://b.example/news");
    }

    #[test]
    fn follows_visits_and_titles() {
        let mut index = index();
        index.update("https://new.example/", None, Some(200));
        index.update("https://new.example/", Some("Walrus"), None);
        let found = index.search(&Query::new("walrus"), 200, 5);
        assert_eq!(found[0].0.visits, 1);
        index.retain(|entry| !entry.url.contains("new"));
        assert!(index.search(&Query::new("walrus"), 200, 5).is_empty());
    }

    #[test]
    fn favourites_name_each_site_once() {
        let index = HistoryIndex::new(vec![
            entry("https://a.example/1", "", 50, 100),
            entry("https://a.example/2", "", 40, 100),
            entry("https://b.example/", "", 5, 100),
        ]);
        let urls: Vec<_> = index
            .favourites(100, 5)
            .iter()
            .map(|entry| entry.url.as_str())
            .collect();
        assert_eq!(urls, ["https://a.example/1", "https://b.example/"]);
    }
}
