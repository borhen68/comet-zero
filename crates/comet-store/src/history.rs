use rusqlite::{OptionalExtension, params};

use crate::{Result, Store, Time, host_of};

#[derive(Clone, Debug, PartialEq)]
pub struct HistoryEntry {
    pub url: String,
    pub title: String,
    pub visits: u32,
    pub last_visit: Time,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub created: Time,
}

impl Store {
    pub fn record_visit(&self, url: &str, now: Time) -> Result<()> {
        self.connection.execute(
            "INSERT INTO history(url, last_visit) VALUES(?1, ?2)
             ON CONFLICT(url) DO UPDATE SET visits = visits + 1, last_visit = excluded.last_visit",
            params![url, now],
        )?;
        Ok(())
    }

    /// Updates the title of a page that has been visited.
    pub fn set_title(&self, url: &str, title: &str) -> Result<()> {
        self.connection
            .prepare_cached("UPDATE history SET title = ?2 WHERE url = ?1")?
            .execute([url, title])?;
        Ok(())
    }

    /// The most recently visited pages first.
    pub fn recent_history(&self, limit: u32, offset: u32) -> Result<Vec<HistoryEntry>> {
        self.connection
            .prepare_cached(
                "SELECT url, title, visits, last_visit FROM history
                 ORDER BY last_visit DESC LIMIT ?1 OFFSET ?2",
            )?
            .query_map([limit, offset], |row| {
                Ok(HistoryEntry {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    visits: row.get(2)?,
                    last_visit: row.get(3)?,
                })
            })?
            .collect()
    }

    /// Forgets a page completely: the visit and the text kept for time travel.
    pub fn forget_page(&mut self, url: &str) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM history WHERE url = ?1", [url])?;
        transaction.execute(
            "DELETE FROM pages WHERE rowid IN (SELECT row FROM page_rows WHERE url = ?1)",
            [url],
        )?;
        transaction.execute("DELETE FROM page_rows WHERE url = ?1", [url])?;
        transaction.commit()
    }

    /// Forgets everything seen at or after `since`, including page text and
    /// the icons of sites that are no longer in history or bookmarks.
    pub fn forget_since(&mut self, since: Time) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute("DELETE FROM history WHERE last_visit >= ?1", [since])?;
        transaction.execute("DELETE FROM pages WHERE seen >= ?1", [since])?;
        transaction.execute(
            "DELETE FROM page_rows WHERE row NOT IN (SELECT rowid FROM pages)",
            [],
        )?;
        let known: std::collections::HashSet<String> = transaction
            .prepare("SELECT url FROM history UNION SELECT url FROM bookmarks")?
            .query_map([], |row| Ok(host_of(row.get_ref(0)?.as_str()?).to_owned()))?
            .collect::<Result<_>>()?;
        let icons: Vec<String> = transaction
            .prepare("SELECT host FROM icons")?
            .query_map([], |row| row.get(0))?
            .collect::<Result<_>>()?;
        for host in icons.iter().filter(|host| !known.contains(*host)) {
            transaction.execute("DELETE FROM icons WHERE host = ?1", [host])?;
        }
        transaction.commit()
    }

    pub fn add_bookmark(&self, url: &str, title: &str, now: Time) -> Result<()> {
        self.connection.execute(
            "INSERT INTO bookmarks VALUES(?1, ?2, ?3)
             ON CONFLICT(url) DO UPDATE SET title = excluded.title",
            params![url, title, now],
        )?;
        Ok(())
    }

    pub fn remove_bookmark(&self, url: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM bookmarks WHERE url = ?1", [url])?;
        Ok(())
    }

    pub fn is_bookmarked(&self, url: &str) -> Result<bool> {
        Ok(self
            .connection
            .query_row("SELECT 1 FROM bookmarks WHERE url = ?1", [url], |_| Ok(()))
            .optional()?
            .is_some())
    }

    /// The newest bookmarks first.
    pub fn bookmarks(&self) -> Result<Vec<Bookmark>> {
        self.connection
            .prepare("SELECT url, title, created FROM bookmarks ORDER BY created DESC, url")?
            .query_map([], |row| {
                Ok(Bookmark {
                    url: row.get(0)?,
                    title: row.get(1)?,
                    created: row.get(2)?,
                })
            })?
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Icon;

    #[test]
    fn revisiting_counts_and_moves_to_the_front() {
        let store = Store::in_memory().unwrap();
        store.record_visit("https://a.example/", 1).unwrap();
        store.record_visit("https://b.example/", 2).unwrap();
        store.record_visit("https://a.example/", 3).unwrap();
        store.set_title("https://a.example/", "A").unwrap();
        let history = store.recent_history(10, 0).unwrap();
        assert_eq!(
            history[0],
            HistoryEntry {
                url: "https://a.example/".into(),
                title: "A".into(),
                visits: 2,
                last_visit: 3,
            }
        );
        assert_eq!(history.len(), 2);
        assert_eq!(store.recent_history(1, 1).unwrap(), history[1..]);
    }

    #[test]
    fn forgetting_a_page_also_forgets_its_text() {
        let mut store = Store::in_memory().unwrap();
        store.record_visit("https://a.example/", 1).unwrap();
        store
            .remember_page("https://a.example/", "A", "a secret walrus", 1)
            .unwrap();
        store.forget_page("https://a.example/").unwrap();
        assert!(store.recent_history(10, 0).unwrap().is_empty());
        assert!(store.search_pages("walrus", 10).unwrap().is_empty());
    }

    #[test]
    fn clearing_recent_history_keeps_older_pages() {
        let mut store = Store::in_memory().unwrap();
        let icon = Icon {
            width: 1,
            height: 1,
            rgba: vec![0; 4],
        };
        for (name, time) in [("old", 10), ("new", 20)] {
            let url = format!("https://{name}.example/");
            store.record_visit(&url, time).unwrap();
            store
                .remember_page(&url, name, "shared words", time)
                .unwrap();
            store.set_icon(&format!("{name}.example"), &icon).unwrap();
        }
        store.forget_since(15).unwrap();
        assert_eq!(store.recent_history(10, 0).unwrap().len(), 1);
        assert_eq!(store.search_pages("shared", 10).unwrap().len(), 1);
        assert!(store.icon("old.example").unwrap().is_some());
        assert!(store.icon("new.example").unwrap().is_none());
    }

    #[test]
    fn bookmarks_can_be_added_twice_and_removed() {
        let store = Store::in_memory().unwrap();
        store.add_bookmark("https://a.example/", "Old", 1).unwrap();
        store.add_bookmark("https://a.example/", "New", 2).unwrap();
        let bookmarks = store.bookmarks().unwrap();
        assert_eq!(bookmarks.len(), 1);
        assert_eq!(
            (bookmarks[0].title.as_str(), bookmarks[0].created),
            ("New", 1)
        );
        store.remove_bookmark("https://a.example/").unwrap();
        assert!(!store.is_bookmarked("https://a.example/").unwrap());
    }
}
