//! Open tabs, saved often enough that a crash loses next to nothing.

use rusqlite::params;

use crate::{Result, Store};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SavedSession {
    pub workspaces: Vec<SavedWorkspace>,
    pub current: usize,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedWorkspace {
    pub id: u64,
    pub name: String,
    pub accent: u8,
    /// Names the directory that holds the workspace's cookies.
    pub storage: String,
    pub groups: Vec<SavedGroup>,
    pub tabs: Vec<SavedTab>,
    pub panes: Vec<SavedPane>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedTab {
    pub id: u64,
    pub parent: Option<u64>,
    pub url: String,
    pub title: String,
    pub collapsed: bool,
    pub zoom: f32,
    pub scroll: f32,
    /// Addresses to go back to, oldest first.
    pub older: Vec<String>,
    /// Addresses to go forward to, nearest first.
    pub newer: Vec<String>,
    pub pinned: bool,
    pub group: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedGroup {
    pub id: u64,
    pub name: String,
    pub accent: u8,
    pub collapsed: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SavedPane {
    pub tab: u64,
    pub share: f32,
    pub focused: bool,
}

impl Store {
    /// Replaces the saved session. Either all of it is saved or none of it.
    pub fn save_session(&mut self, session: &SavedSession) -> Result<()> {
        let transaction = self.connection.transaction()?;
        transaction.execute_batch(
            "DELETE FROM panes; DELETE FROM tabs; DELETE FROM tab_groups; DELETE FROM workspaces;",
        )?;
        {
            let mut add_workspace = transaction
                .prepare_cached("INSERT INTO workspaces VALUES(?1, ?2, ?3, ?4, ?5, ?6)")?;
            let mut add_tab = transaction.prepare_cached(
                "INSERT INTO tabs VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?;
            let mut add_group =
                transaction.prepare_cached("INSERT INTO tab_groups VALUES(?1, ?2, ?3, ?4, ?5)")?;
            let mut add_pane =
                transaction.prepare_cached("INSERT INTO panes VALUES(?1, ?2, ?3, ?4, ?5)")?;
            for (position, workspace) in session.workspaces.iter().enumerate() {
                add_workspace.execute(params![
                    workspace.id as i64,
                    position as i64,
                    workspace.name,
                    workspace.accent,
                    workspace.storage,
                    position == session.current,
                ])?;
                for group in &workspace.groups {
                    add_group.execute(params![
                        group.id as i64,
                        workspace.id as i64,
                        group.name,
                        group.accent,
                        group.collapsed,
                    ])?;
                }
                for (position, tab) in workspace.tabs.iter().enumerate() {
                    add_tab.execute(params![
                        tab.id as i64,
                        workspace.id as i64,
                        tab.parent.map(|id| id as i64),
                        position as i64,
                        tab.url,
                        tab.title,
                        tab.collapsed,
                        tab.zoom,
                        tab.scroll,
                        // URLs never contain raw newlines.
                        tab.older.join("\n"),
                        tab.newer.join("\n"),
                        tab.pinned,
                        tab.group.map(|id| id as i64),
                    ])?;
                }
                for (position, pane) in workspace.panes.iter().enumerate() {
                    add_pane.execute(params![
                        workspace.id as i64,
                        position as i64,
                        pane.tab as i64,
                        pane.share,
                        pane.focused,
                    ])?;
                }
            }
        }
        transaction.commit()
    }

    pub fn load_session(&self) -> Result<SavedSession> {
        let mut session = SavedSession::default();
        let mut workspaces = self.connection.prepare(
            "SELECT id, name, accent, storage, current FROM workspaces ORDER BY position",
        )?;
        let mut rows = workspaces.query([])?;
        while let Some(row) = rows.next()? {
            let id: i64 = row.get(0)?;
            if row.get(4)? {
                session.current = session.workspaces.len();
            }
            session.workspaces.push(SavedWorkspace {
                id: id as u64,
                name: row.get(1)?,
                accent: row.get(2)?,
                storage: row.get(3)?,
                groups: self.load_groups(id)?,
                tabs: self.load_tabs(id)?,
                panes: self.load_panes(id)?,
            });
        }
        Ok(session)
    }

    fn load_tabs(&self, workspace: i64) -> Result<Vec<SavedTab>> {
        let lines = |text: String| text.lines().map(str::to_owned).collect();
        self.connection
            .prepare_cached(
                "SELECT id, parent, url, title, collapsed, zoom, scroll, older, newer, pinned,
                        tab_group
                 FROM tabs WHERE workspace = ?1 ORDER BY position",
            )?
            .query_map([workspace], |row| {
                Ok(SavedTab {
                    id: row.get::<_, i64>(0)? as u64,
                    parent: row.get::<_, Option<i64>>(1)?.map(|id| id as u64),
                    url: row.get(2)?,
                    title: row.get(3)?,
                    collapsed: row.get(4)?,
                    zoom: row.get(5)?,
                    scroll: row.get(6)?,
                    older: lines(row.get(7)?),
                    newer: lines(row.get(8)?),
                    pinned: row.get(9)?,
                    group: row.get::<_, Option<i64>>(10)?.map(|id| id as u64),
                })
            })?
            .collect()
    }

    fn load_groups(&self, workspace: i64) -> Result<Vec<SavedGroup>> {
        self.connection
            .prepare_cached(
                "SELECT id, name, accent, collapsed FROM tab_groups
                 WHERE workspace = ?1 ORDER BY id",
            )?
            .query_map([workspace], |row| {
                Ok(SavedGroup {
                    id: row.get::<_, i64>(0)? as u64,
                    name: row.get(1)?,
                    accent: row.get(2)?,
                    collapsed: row.get(3)?,
                })
            })?
            .collect()
    }

    fn load_panes(&self, workspace: i64) -> Result<Vec<SavedPane>> {
        self.connection
            .prepare_cached(
                "SELECT tab, share, focused FROM panes WHERE workspace = ?1 ORDER BY position",
            )?
            .query_map([workspace], |row| {
                Ok(SavedPane {
                    tab: row.get::<_, i64>(0)? as u64,
                    share: row.get(1)?,
                    focused: row.get(2)?,
                })
            })?
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> SavedSession {
        let tab = |id, parent| SavedTab {
            id,
            parent,
            url: format!("https://{id}.example/"),
            title: format!("Tab {id}"),
            collapsed: id == 1,
            zoom: 1.25,
            scroll: 640.0,
            older: vec![
                "https://before.example/".into(),
                "https://b2.example/".into(),
            ],
            newer: Vec::new(),
            pinned: id == 3,
            group: (id == 2).then_some(9),
        };
        let workspace = |id: u64, tabs| SavedWorkspace {
            id,
            name: format!("Space {id}"),
            accent: 3,
            storage: format!("space-{id}"),
            groups: (id == 1)
                .then(|| SavedGroup {
                    id: 9,
                    name: "Reading".into(),
                    accent: 2,
                    collapsed: true,
                })
                .into_iter()
                .collect(),
            tabs,
            panes: vec![SavedPane {
                tab: 1,
                share: 0.5,
                focused: true,
            }],
        };
        SavedSession {
            workspaces: vec![
                workspace(1, vec![tab(1, None), tab(2, Some(1))]),
                workspace(2, vec![tab(3, None)]),
            ],
            current: 1,
        }
    }

    #[test]
    fn a_session_survives_the_round_trip() {
        let mut store = Store::in_memory().unwrap();
        assert_eq!(store.load_session().unwrap(), SavedSession::default());
        store.save_session(&session()).unwrap();
        store.save_session(&session()).unwrap();
        assert_eq!(store.load_session().unwrap(), session());
    }

    #[test]
    fn a_failed_save_keeps_the_previous_session() {
        let mut store = Store::in_memory().unwrap();
        store.save_session(&session()).unwrap();
        let mut broken = session();
        // Two tabs with one id cannot be stored.
        broken.workspaces[1].tabs[0].id = 1;
        assert!(store.save_session(&broken).is_err());
        assert_eq!(store.load_session().unwrap(), session());
    }

    #[test]
    fn a_crash_after_saving_loses_nothing() {
        let path = std::env::temp_dir().join(format!("comet-crash-{}.db", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut store = Store::open(&path).unwrap();
        store.save_session(&session()).unwrap();
        // Leaking the store skips every bit of cleanup, as being killed would.
        std::mem::forget(store);
        assert_eq!(
            Store::open(&path).unwrap().load_session().unwrap(),
            session()
        );
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{suffix}", path.display()));
        }
    }
}
