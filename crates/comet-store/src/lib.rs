//! Everything Comet Zero remembers, in one local SQLite file.
//!
//! Private windows use [`Store::in_memory`], so nothing they do reaches disk.

mod history;
mod pages;
mod session;

use std::path::Path;

pub use history::{Bookmark, HistoryEntry};
pub use pages::{MATCH_END, MATCH_START, PageMatch};
use rusqlite::{Connection, OptionalExtension, params};
pub use session::{SavedGroup, SavedPane, SavedSession, SavedTab, SavedWorkspace};

pub type Result<T> = rusqlite::Result<T>;

/// Seconds since 1970, UTC.
pub type Time = i64;

/// Bump this and add a step to [`migrate`] whenever the schema changes.
const SCHEMA_VERSION: i64 = 3;

/// Version 1. Later versions are steps in [`migrate`], so that new profiles and
/// old ones end up the same.
const SCHEMA: &str = "
CREATE TABLE history(
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL UNIQUE,
    title TEXT NOT NULL DEFAULT '',
    visits INTEGER NOT NULL DEFAULT 1,
    last_visit INTEGER NOT NULL
);
CREATE INDEX history_by_time ON history(last_visit DESC);
CREATE TABLE bookmarks(
    url TEXT PRIMARY KEY,
    title TEXT NOT NULL,
    created INTEGER NOT NULL
) WITHOUT ROWID;
CREATE TABLE workspaces(
    id INTEGER PRIMARY KEY,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    accent INTEGER NOT NULL,
    storage TEXT NOT NULL,
    current INTEGER NOT NULL
);
CREATE TABLE tabs(
    id INTEGER PRIMARY KEY,
    workspace INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    parent INTEGER,
    position INTEGER NOT NULL,
    url TEXT NOT NULL,
    title TEXT NOT NULL,
    collapsed INTEGER NOT NULL,
    zoom REAL NOT NULL,
    scroll REAL NOT NULL,
    older TEXT NOT NULL,
    newer TEXT NOT NULL
);
CREATE TABLE panes(
    workspace INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
    position INTEGER NOT NULL,
    tab INTEGER NOT NULL,
    share REAL NOT NULL,
    focused INTEGER NOT NULL
);
CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT NOT NULL) WITHOUT ROWID;
CREATE TABLE downloads(
    id INTEGER PRIMARY KEY,
    url TEXT NOT NULL,
    path TEXT NOT NULL,
    bytes INTEGER NOT NULL,
    finished INTEGER NOT NULL
);
CREATE TABLE permissions(
    storage TEXT NOT NULL,
    origin TEXT NOT NULL,
    feature TEXT NOT NULL,
    allowed INTEGER NOT NULL,
    PRIMARY KEY(storage, origin, feature)
) WITHOUT ROWID;
CREATE TABLE icons(
    host TEXT PRIMARY KEY,
    width INTEGER NOT NULL,
    height INTEGER NOT NULL,
    rgba BLOB NOT NULL
);
CREATE TABLE unblocked(host TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE TABLE unremembered(host TEXT PRIMARY KEY) WITHOUT ROWID;
CREATE VIRTUAL TABLE pages USING fts5(
    title, body, url UNINDEXED, host UNINDEXED, seen UNINDEXED,
    tokenize = 'porter unicode61 remove_diacritics 2'
);
CREATE TABLE page_rows(url TEXT PRIMARY KEY, row INTEGER NOT NULL) WITHOUT ROWID;
";

pub struct Store {
    connection: Connection,
}

/// A download that finished.
#[derive(Clone, Debug, PartialEq)]
pub struct SavedDownload {
    pub id: i64,
    pub url: String,
    pub path: String,
    pub bytes: u64,
    pub finished: Time,
}

/// A site's icon as unmultiplied RGBA pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Icon {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Two lists of sites that a person has made exceptions for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SiteList {
    /// Blocking is off here.
    Unblocked,
    /// Time travel does not keep the text of these pages.
    Unremembered,
}

impl SiteList {
    fn table(self) -> &'static str {
        match self {
            Self::Unblocked => "unblocked",
            Self::Unremembered => "unremembered",
        }
    }
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        Self::prepare(Connection::open(path)?)
    }

    pub fn in_memory() -> Result<Self> {
        Self::prepare(Connection::open_in_memory()?)
    }

    fn prepare(mut connection: Connection) -> Result<Self> {
        // WAL with `normal` cannot corrupt the file in a crash; a power cut may
        // lose the last moments, which is a fair trade for never stalling.
        connection.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             PRAGMA foreign_keys = ON;
             PRAGMA secure_delete = ON;",
        )?;
        connection.busy_timeout(std::time::Duration::from_secs(2))?;
        migrate(&mut connection)?;
        Ok(Self { connection })
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.connection
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
    }

    pub fn set_setting(&self, key: &str, value: &str) -> Result<()> {
        self.connection.execute(
            "INSERT INTO settings VALUES(?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )?;
        Ok(())
    }

    pub fn add_download(
        &self,
        url: &str,
        path: &str,
        bytes: u64,
        finished: Time,
    ) -> Result<SavedDownload> {
        self.connection.execute(
            "INSERT INTO downloads(url, path, bytes, finished) VALUES(?1, ?2, ?3, ?4)",
            params![url, path, bytes as i64, finished],
        )?;
        Ok(SavedDownload {
            id: self.connection.last_insert_rowid(),
            url: url.to_owned(),
            path: path.to_owned(),
            bytes,
            finished,
        })
    }

    /// The most recent downloads first.
    pub fn downloads(&self) -> Result<Vec<SavedDownload>> {
        self.connection
            .prepare(
                "SELECT id, url, path, bytes, finished FROM downloads ORDER BY id DESC LIMIT 200",
            )?
            .query_map([], |row| {
                Ok(SavedDownload {
                    id: row.get(0)?,
                    url: row.get(1)?,
                    path: row.get(2)?,
                    bytes: row.get::<_, i64>(3)? as u64,
                    finished: row.get(4)?,
                })
            })?
            .collect()
    }

    /// Forgets a download. The file itself stays.
    pub fn forget_download(&self, id: i64) -> Result<()> {
        self.connection
            .execute("DELETE FROM downloads WHERE id = ?1", [id])?;
        Ok(())
    }

    /// What a person already decided for a site, if anything. Decisions belong
    /// to one workspace, like the cookies do.
    pub fn permission(&self, storage: &str, origin: &str, feature: &str) -> Result<Option<bool>> {
        self.connection
            .query_row(
                "SELECT allowed FROM permissions WHERE storage = ?1 AND origin = ?2 AND feature = ?3",
                [storage, origin, feature],
                |row| row.get(0),
            )
            .optional()
    }

    pub fn permissions(&self, storage: &str, origin: &str) -> Result<Vec<(String, bool)>> {
        self.connection
            .prepare("SELECT feature, allowed FROM permissions WHERE storage = ?1 AND origin = ?2")?
            .query_map([storage, origin], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    }

    /// Records a decision, or with `None` goes back to asking.
    pub fn set_permission(
        &self,
        storage: &str,
        origin: &str,
        feature: &str,
        allowed: Option<bool>,
    ) -> Result<()> {
        match allowed {
            Some(allowed) => self.connection.execute(
                "INSERT OR REPLACE INTO permissions VALUES(?1, ?2, ?3, ?4)",
                params![storage, origin, feature, allowed],
            )?,
            None => self.connection.execute(
                "DELETE FROM permissions WHERE storage = ?1 AND origin = ?2 AND feature = ?3",
                [storage, origin, feature],
            )?,
        };
        Ok(())
    }

    /// Goes back to asking about everything in one workspace.
    pub fn forget_permissions(&self, storage: &str) -> Result<()> {
        self.connection
            .execute("DELETE FROM permissions WHERE storage = ?1", [storage])?;
        Ok(())
    }

    pub fn set_icon(&self, host: &str, icon: &Icon) -> Result<()> {
        self.connection.execute(
            "INSERT OR REPLACE INTO icons VALUES(?1, ?2, ?3, ?4)",
            params![host, icon.width, icon.height, icon.rgba],
        )?;
        Ok(())
    }

    pub fn icon(&self, host: &str) -> Result<Option<Icon>> {
        self.connection
            .query_row(
                "SELECT width, height, rgba FROM icons WHERE host = ?1",
                [host],
                |row| {
                    Ok(Icon {
                        width: row.get(0)?,
                        height: row.get(1)?,
                        rgba: row.get(2)?,
                    })
                },
            )
            .optional()
    }

    pub fn sites(&self, list: SiteList) -> Result<Vec<String>> {
        self.connection
            .prepare(&format!("SELECT host FROM {} ORDER BY host", list.table()))?
            .query_map([], |row| row.get(0))?
            .collect()
    }

    pub fn set_site(&self, list: SiteList, host: &str, listed: bool) -> Result<()> {
        let sql = if listed {
            format!("INSERT OR IGNORE INTO {} VALUES(?1)", list.table())
        } else {
            format!("DELETE FROM {} WHERE host = ?1", list.table())
        };
        self.connection.execute(&sql, [host])?;
        Ok(())
    }
}

fn migrate(connection: &mut Connection) -> Result<()> {
    let version: i64 = connection.pragma_query_value(None, "user_version", |row| row.get(0))?;
    if version > SCHEMA_VERSION {
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_SCHEMA),
            Some(format!(
                "this profile was written by a newer version of Comet Zero (schema {version})"
            )),
        ));
    }
    if version < 1 {
        let transaction = connection.transaction()?;
        transaction.execute_batch(SCHEMA)?;
        transaction.pragma_update(None, "user_version", 1)?;
        transaction.commit()?;
    }
    if version < 2 {
        let transaction = connection.transaction()?;
        transaction
            .execute_batch("ALTER TABLE tabs ADD COLUMN pinned INTEGER NOT NULL DEFAULT 0;")?;
        transaction.pragma_update(None, "user_version", 2)?;
        transaction.commit()?;
    }
    if version < 3 {
        let transaction = connection.transaction()?;
        transaction.execute_batch(
            "CREATE TABLE tab_groups(
                 id INTEGER PRIMARY KEY,
                 workspace INTEGER NOT NULL REFERENCES workspaces(id) ON DELETE CASCADE,
                 name TEXT NOT NULL,
                 accent INTEGER NOT NULL,
                 collapsed INTEGER NOT NULL
             );
             ALTER TABLE tabs ADD COLUMN tab_group INTEGER;",
        )?;
        transaction.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        transaction.commit()?;
    }
    Ok(())
}

/// The host a URL belongs to, or an empty string for local files.
fn host_of(url: &str) -> &str {
    let Some((_, rest)) = url.split_once("://") else {
        return "";
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = authority.rsplit('@').next().unwrap_or_default();
    match host.rsplit_once(':') {
        Some((name, port)) if port.bytes().all(|b| b.is_ascii_digit()) => name,
        _ => host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_are_replaced_not_duplicated() {
        let store = Store::in_memory().unwrap();
        assert_eq!(store.setting("theme").unwrap(), None);
        store.set_setting("theme", "dark").unwrap();
        store.set_setting("theme", "light").unwrap();
        assert_eq!(store.setting("theme").unwrap().as_deref(), Some("light"));
    }

    #[test]
    fn reopening_keeps_everything() {
        let path = std::env::temp_dir().join(format!("comet-store-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        {
            let store = Store::open(&path).unwrap();
            store.set_setting("a", "1").unwrap();
            store.record_visit("https://a.example/", 10).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.setting("a").unwrap().as_deref(), Some("1"));
        assert_eq!(store.recent_history(10, 0).unwrap().len(), 1);
        drop(store);
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_profile_from_the_first_version_keeps_its_tabs() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection.execute_batch(SCHEMA).unwrap();
        connection
            .execute_batch(
                "INSERT INTO workspaces VALUES(1, 0, 'Personal', 0, 'space-1', 1);
                 INSERT INTO tabs VALUES(2, 1, NULL, 0, 'https://a.example/', 'A', 0, 1.0, 0.0, '', '');
                 PRAGMA user_version = 1;",
            )
            .unwrap();
        migrate(&mut connection).unwrap();
        let session = Store { connection }.load_session().unwrap();
        let tab = &session.workspaces[0].tabs[0];
        assert_eq!((tab.title.as_str(), tab.pinned), ("A", false));
        assert_eq!(tab.group, None);
    }

    #[test]
    fn refuses_a_profile_from_the_future() {
        let mut connection = Connection::open_in_memory().unwrap();
        connection.pragma_update(None, "user_version", 99).unwrap();
        assert!(migrate(&mut connection).is_err());
    }

    #[test]
    fn permissions_belong_to_one_workspace() {
        let store = Store::in_memory().unwrap();
        let site = "https://maps.example";
        store
            .set_permission("work", site, "location", Some(true))
            .unwrap();
        assert_eq!(
            store.permission("work", site, "location").unwrap(),
            Some(true)
        );
        assert_eq!(store.permission("home", site, "location").unwrap(), None);
        store
            .set_permission("work", site, "location", None)
            .unwrap();
        assert_eq!(store.permission("work", site, "location").unwrap(), None);
    }

    #[test]
    fn a_deleted_workspace_takes_its_permissions_along() {
        let store = Store::in_memory().unwrap();
        let site = "https://maps.example";
        for storage in ["work", "home"] {
            store
                .set_permission(storage, site, "location", Some(true))
                .unwrap();
        }
        store.forget_permissions("work").unwrap();
        assert_eq!(store.permission("work", site, "location").unwrap(), None);
        assert_eq!(
            store.permission("home", site, "location").unwrap(),
            Some(true)
        );
    }

    #[test]
    fn site_lists_are_separate() {
        let store = Store::in_memory().unwrap();
        store
            .set_site(SiteList::Unblocked, "a.example", true)
            .unwrap();
        store
            .set_site(SiteList::Unblocked, "a.example", true)
            .unwrap();
        assert_eq!(store.sites(SiteList::Unblocked).unwrap(), ["a.example"]);
        assert!(store.sites(SiteList::Unremembered).unwrap().is_empty());
        store
            .set_site(SiteList::Unblocked, "a.example", false)
            .unwrap();
        assert!(store.sites(SiteList::Unblocked).unwrap().is_empty());
    }

    #[test]
    fn finds_hosts() {
        assert_eq!(host_of("https://me@a.example:8080/x?y#z"), "a.example");
        assert_eq!(host_of("https://[::1]/"), "[::1]");
        assert_eq!(host_of("about:blank"), "");
        assert_eq!(host_of("file:///home/me/x.html"), "");
    }
}
