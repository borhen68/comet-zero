//! Time travel: full-text search over pages that were visited.

use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, Time, host_of};

/// Marks the start and end of a matching word in [`PageMatch::excerpt`].
/// Control characters, because pages cannot smuggle them past the indexer.
pub const MATCH_START: char = '\u{2}';
pub const MATCH_END: char = '\u{3}';

#[derive(Clone, Debug, PartialEq)]
pub struct PageMatch {
    pub url: String,
    pub title: String,
    pub excerpt: String,
    pub seen: Time,
}

impl PageMatch {
    /// The excerpt in pieces, each with whether it matched the search.
    pub fn excerpt_parts(&self) -> impl Iterator<Item = (&str, bool)> {
        self.excerpt
            .split_inclusive([MATCH_START, MATCH_END])
            .map(|part| {
                let matched = part.ends_with(MATCH_END);
                (part.trim_end_matches([MATCH_START, MATCH_END]), matched)
            })
            .filter(|(part, _)| !part.is_empty())
    }
}

impl Store {
    /// Keeps the text of a page, replacing what was kept for it before.
    pub fn remember_page(&mut self, url: &str, title: &str, body: &str, now: Time) -> Result<()> {
        let clean = |text: &str| text.replace([MATCH_START, MATCH_END], " ");
        let transaction = self.connection.transaction()?;
        let old: Option<i64> = transaction
            .query_row("SELECT row FROM page_rows WHERE url = ?1", [url], |row| {
                row.get(0)
            })
            .optional()?;
        if let Some(row) = old {
            transaction.execute("DELETE FROM pages WHERE rowid = ?1", [row])?;
        }
        transaction.execute(
            "INSERT INTO pages(title, body, url, host, seen) VALUES(?1, ?2, ?3, ?4, ?5)",
            params![clean(title), clean(body), url, host_of(url), now],
        )?;
        let row = transaction.last_insert_rowid();
        transaction.execute(
            "INSERT OR REPLACE INTO page_rows VALUES(?1, ?2)",
            params![url, row],
        )?;
        transaction.commit()
    }

    /// Finds pages containing every word; the last word may be unfinished.
    pub fn search_pages(&self, query: &str, limit: u32) -> Result<Vec<PageMatch>> {
        let Some(query) = full_text_query(query) else {
            return Ok(Vec::new());
        };
        self.connection
            .prepare_cached(
                "SELECT url, title, snippet(pages, 1, char(2), char(3), '…', 24), seen
                 FROM pages WHERE pages MATCH ?1
                 ORDER BY bm25(pages, 6.0, 1.0) LIMIT ?2",
            )?
            .query_map(params![query, limit], |row| {
                Ok(PageMatch {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    excerpt: row.get(2)?,
                    seen: row.get(3)?,
                })
            })?
            .collect()
    }

    pub fn remembered_pages(&self) -> Result<u64> {
        self.connection
            .query_row("SELECT count(*) FROM page_rows", [], |row| {
                row.get::<_, i64>(0).map(|count| count as u64)
            })
    }

    pub fn forget_all_pages(&mut self) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM pages", [])?;
        transaction.execute("DELETE FROM page_rows", [])?;
        transaction.commit()
    }

    pub fn forget_site_pages(&mut self, host: &str) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM pages WHERE host = ?1", [host])?;
        transaction.execute(
            "DELETE FROM page_rows WHERE row NOT IN (SELECT rowid FROM pages)",
            [],
        )?;
        transaction.commit()
    }
}

/// Quotes every word so that nothing typed is read as query syntax.
fn full_text_query(text: &str) -> Option<String> {
    let words: Vec<String> = text
        .split_whitespace()
        .filter(|word| word.chars().any(char::is_alphanumeric))
        .map(|word| format!("\"{}\"", word.replace('"', "\"\"")))
        .collect();
    (!words.is_empty()).then(|| format!("{}*", words.join(" ")))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store() -> Store {
        let mut store = Store::in_memory().unwrap();
        for (url, title, body) in [
            (
                "https://sea.example/walrus",
                "Walruses",
                "The walrus rests on drifting ice between dives.",
            ),
            (
                "https://sea.example/seal",
                "Seals",
                "Unlike a walrus, a seal has no tusks.",
            ),
            ("https://land.example/", "Badgers", "A badger digs."),
        ] {
            store.remember_page(url, title, body, 5).unwrap();
        }
        store
    }

    #[test]
    fn finds_words_and_ranks_titles_first() {
        let found = store().search_pages("walrus", 10).unwrap();
        let urls: Vec<_> = found.iter().map(|page| page.url.as_str()).collect();
        assert_eq!(
            urls,
            ["https://sea.example/walrus", "https://sea.example/seal"]
        );
        let matched: Vec<_> = found[0].excerpt_parts().filter(|(_, hit)| *hit).collect();
        assert_eq!(matched, [("walrus", true)]);
    }

    #[test]
    fn matches_while_typing_and_across_word_forms() {
        let store = store();
        assert_eq!(store.search_pages("drifting walr", 10).unwrap().len(), 1);
        assert_eq!(store.search_pages("dive", 10).unwrap().len(), 1);
    }

    #[test]
    fn query_syntax_is_treated_as_text() {
        let store = store();
        for query in ["\"", "walrus AND", "body:x*", "(", "-- '", "   ", "*"] {
            store
                .search_pages(query, 10)
                .unwrap_or_else(|error| panic!("{query:?}: {error}"));
        }
    }

    #[test]
    fn remembering_a_page_again_replaces_it() {
        let mut store = store();
        store
            .remember_page("https://land.example/", "Moles", "A mole tunnels.", 6)
            .unwrap();
        assert!(store.search_pages("badger", 10).unwrap().is_empty());
        assert_eq!(store.search_pages("mole", 10).unwrap().len(), 1);
        assert_eq!(store.remembered_pages().unwrap(), 3);
    }

    #[test]
    fn a_site_can_be_forgotten() {
        let mut store = store();
        store.forget_site_pages("sea.example").unwrap();
        assert_eq!(store.remembered_pages().unwrap(), 1);
        store.forget_all_pages().unwrap();
        assert_eq!(store.remembered_pages().unwrap(), 0);
    }
}
