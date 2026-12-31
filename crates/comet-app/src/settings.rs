use comet_store::Store;

use crate::address::SearchEngine;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ThemeChoice {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum MotionChoice {
    #[default]
    System,
    Reduced,
}

/// Where the tabs are.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TabsAt {
    /// In a row above the toolbar.
    #[default]
    Top,
    /// As a tree beside the page.
    Side,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub theme: ThemeChoice,
    pub motion: MotionChoice,
    pub search: SearchEngine,
    /// Minutes before an unused tab goes to sleep. Zero means never.
    pub sleep_after: u32,
    /// Whether to keep the text of visited pages for time travel.
    pub time_travel: bool,
    pub focus_mode: bool,
    pub tabs_at: TabsAt,
    /// Whether bookmarks have a row of their own on every page. New tabs
    /// always show it.
    pub bookmarks_bar: bool,
    /// Whether to fetch new filter lists every few days.
    pub update_lists: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::default(),
            motion: MotionChoice::default(),
            search: SearchEngine::default(),
            sleep_after: 30,
            time_travel: true,
            focus_mode: false,
            tabs_at: TabsAt::default(),
            bookmarks_bar: false,
            update_lists: true,
        }
    }
}

pub const SLEEP_CHOICES: [u32; 5] = [5, 15, 30, 60, 0];

impl Settings {
    /// Anything missing or unreadable falls back to its default.
    pub fn load(store: &Store) -> Self {
        let read = |key: &str| {
            store.setting(key).unwrap_or_else(|error| {
                log::warn!("could not read the setting {key}: {error}");
                None
            })
        };
        let default = Self::default();
        let switch = |key: &str, default: bool| match read(key).as_deref() {
            Some("on") => true,
            Some("off") => false,
            _ => default,
        };
        Self {
            theme: match read("theme").as_deref() {
                Some("light") => ThemeChoice::Light,
                Some("dark") => ThemeChoice::Dark,
                _ => ThemeChoice::System,
            },
            motion: match read("motion").as_deref() {
                Some("reduced") => MotionChoice::Reduced,
                _ => MotionChoice::System,
            },
            search: read("search")
                .and_then(|name| {
                    SearchEngine::ALL
                        .into_iter()
                        .find(|engine| engine.name() == name)
                })
                .unwrap_or_default(),
            sleep_after: read("sleep-after")
                .and_then(|minutes| minutes.parse().ok())
                .unwrap_or(default.sleep_after),
            time_travel: switch("time-travel", default.time_travel),
            focus_mode: switch("focus-mode", default.focus_mode),
            tabs_at: match read("tabs-at").as_deref() {
                Some("side") => TabsAt::Side,
                _ => TabsAt::Top,
            },
            bookmarks_bar: switch("bookmarks-bar", default.bookmarks_bar),
            update_lists: switch("update-lists", default.update_lists),
        }
    }

    pub fn save(&self, store: &Store) -> comet_store::Result<()> {
        let switch = |on| if on { "on" } else { "off" };
        for (key, value) in [
            (
                "theme",
                match self.theme {
                    ThemeChoice::System => "system",
                    ThemeChoice::Light => "light",
                    ThemeChoice::Dark => "dark",
                },
            ),
            (
                "motion",
                match self.motion {
                    MotionChoice::System => "system",
                    MotionChoice::Reduced => "reduced",
                },
            ),
            ("search", self.search.name()),
            ("sleep-after", self.sleep_after.to_string().as_str()),
            ("time-travel", switch(self.time_travel)),
            ("focus-mode", switch(self.focus_mode)),
            (
                "tabs-at",
                match self.tabs_at {
                    TabsAt::Top => "top",
                    TabsAt::Side => "side",
                },
            ),
            ("bookmarks-bar", switch(self.bookmarks_bar)),
            ("update-lists", switch(self.update_lists)),
        ] {
            store.set_setting(key, value)?;
        }
        Ok(())
    }
}

/// Runs one of the system's own programs and returns what it printed.
fn ask(program: &str, arguments: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(arguments)
        .stderr(std::process::Stdio::null())
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// Asks the system whether animations should be avoided. This can take a
/// moment, so call it off the main thread.
pub fn system_prefers_reduced_motion() -> bool {
    if cfg!(target_os = "macos") {
        let arguments = ["read", "com.apple.universalaccess", "reduceMotion"];
        ask("defaults", &arguments).as_deref() == Some("1")
    } else if cfg!(target_os = "linux") {
        let arguments = ["get", "org.gnome.desktop.interface", "enable-animations"];
        ask("gsettings", &arguments).as_deref() == Some("false")
    } else {
        // Reading this on Windows needs a system call no dependency offers
        // yet. The setting in the app still works there.
        false
    }
}

/// Linux window systems do not all say which theme is in use.
pub fn system_prefers_dark() -> Option<bool> {
    if !cfg!(target_os = "linux") {
        return None;
    }
    let arguments = ["get", "org.gnome.desktop.interface", "color-scheme"];
    ask("gsettings", &arguments).map(|scheme| scheme.contains("dark"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_survive_the_round_trip() {
        let store = Store::in_memory().unwrap();
        assert_eq!(Settings::load(&store), Settings::default());
        let changed = Settings {
            theme: ThemeChoice::Dark,
            motion: MotionChoice::Reduced,
            search: SearchEngine::Startpage,
            sleep_after: 0,
            time_travel: false,
            focus_mode: true,
            tabs_at: TabsAt::Side,
            bookmarks_bar: true,
            update_lists: false,
        };
        changed.save(&store).unwrap();
        assert_eq!(Settings::load(&store), changed);
    }

    #[test]
    fn nonsense_falls_back_to_defaults() {
        let store = Store::in_memory().unwrap();
        for key in ["theme", "motion", "search", "sleep-after", "time-travel"] {
            store.set_setting(key, "???").unwrap();
        }
        assert_eq!(Settings::load(&store), Settings::default());
    }
}
