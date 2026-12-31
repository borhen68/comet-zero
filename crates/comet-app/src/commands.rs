//! Everything the browser can be told to do, in one table that the palette,
//! the keyboard and the interface all share.

use winit::keyboard::{Key, ModifiersState, NamedKey};

macro_rules! commands {
    ($($name:ident, $label:literal, $words:literal, $keys:expr;)*) => {
        #[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
        pub enum Command { $($name),* }

        impl Command {
            pub const ALL: &[Self] = &[$(Self::$name),*];

            pub fn label(self) -> &'static str {
                match self { $(Self::$name => $label),* }
            }

            /// Other words people might look for it by.
            pub fn words(self) -> &'static str {
                match self { $(Self::$name => $words),* }
            }

            /// The default shortcut, or an empty string.
            pub fn keys(self) -> &'static str {
                match self { $(Self::$name => $keys),* }
            }
        }
    };
}

/// Every other browser has it there too.
const SOURCE_KEYS: &str = if cfg!(target_os = "macos") {
    "Ctrl+Alt+U"
} else {
    "Ctrl+U"
};

commands! {
    NewTab, "New tab", "open create", "Ctrl+T";
    CloseTab, "Close tab", "remove", "Ctrl+W";
    ReopenTab, "Reopen closed tab", "undo restore", "Ctrl+Shift+T";
    DuplicateTab, "Duplicate tab", "copy clone", "";
    PinTab, "Pin or unpin tab", "keep fixed stick", "";
    GroupTab, "Put tab in a new group", "add color colour name", "";
    MuteTab, "Mute or unmute tab", "sound audio silence volume speaker", "";
    CloseOthers, "Close other tabs", "remove all", "";
    CloseRight, "Close tabs to the right", "remove below", "";
    SearchTabs, "Search tabs", "find open list", "Ctrl+Shift+A";
    NextTab, "Next tab", "switch down", "Ctrl+Tab";
    PreviousTab, "Previous tab", "switch up", "Ctrl+Shift+Tab";
    CloseBranch, "Close tab and everything under it", "tree children", "";
    ToggleBranch, "Fold or unfold tab tree", "collapse expand children", "";
    SleepTab, "Put tab to sleep", "memory suspend unload", "";
    SleepOthers, "Put all other tabs to sleep", "memory suspend unload", "";

    Address, "Go to address or search", "url location web", "Ctrl+L";
    Palette, "Find anything", "command palette search", "Ctrl+K";
    Back, "Go back", "history previous", "Alt+Left";
    Forward, "Go forward", "history next", "Alt+Right";
    Reload, "Reload page", "refresh", "Ctrl+R";
    Stop, "Stop loading", "cancel abort halt", "";
    CopyAddress, "Copy page address", "url link share", "Ctrl+Shift+C";
    SavePage, "Save page as", "download keep file html", "Ctrl+S";
    ViewSource, "View page source", "html code markup", SOURCE_KEYS;
    Find, "Find in page", "search text", "Ctrl+F";
    ZoomIn, "Zoom in", "larger bigger", "Ctrl+=";
    ZoomOut, "Zoom out", "smaller", "Ctrl+-";
    ZoomReset, "Reset zoom", "actual size 100%", "Ctrl+0";
    Reader, "Reader mode", "article read clean distraction", "Ctrl+Shift+R";

    Split, "Split view: add a page beside this one", "pane column side", "Ctrl+\\";
    ClosePane, "Split view: close this pane", "unsplit column", "Ctrl+Shift+\\";
    NextPane, "Split view: go to the next pane", "focus column switch", "F6";
    EvenPanes, "Split view: make panes equal", "balance width resize", "";
    Focus, "Focus mode: show only the page", "hide tabs toolbar zen distraction", "Ctrl+B";
    TabsAtSide, "Show tabs on top or at the side", "sidebar vertical horizontal tree layout", "";
    BookmarksBar, "Show or hide the bookmarks bar", "favourites row", "Ctrl+Shift+B";
    Fullscreen, "Full screen", "", "F11";

    NewWorkspace, "New workspace", "create space group cookies", "Ctrl+Shift+K";
    EditWorkspace, "Rename or recolour workspace", "accent color theme name", "";
    NextWorkspace, "Next workspace", "switch space", "Ctrl+Alt+Right";
    PreviousWorkspace, "Previous workspace", "switch space", "Ctrl+Alt+Left";
    DeleteWorkspace, "Delete workspace and its site data", "remove space", "";
    PrivateWindow, "New private window", "incognito secret", "Ctrl+Shift+N";

    Bookmark, "Bookmark this page", "save star favourite", "Ctrl+D";
    Bookmarks, "Show bookmarks", "saved favourites", "Ctrl+Shift+O";
    History, "Show history", "visited", "Ctrl+H";
    TimeTravel, "Time travel: search pages you have read", "full text remember", "Ctrl+Shift+F";
    Downloads, "Show downloads", "files saved", "Ctrl+J";
    Privacy, "Privacy panel: what was blocked here", "tracker shield ads", "Ctrl+Shift+E";
    ToggleBlocking, "Turn blocking on or off for this site", "shield ads trackers allow", "";
    ToggleMemory, "Remember or forget this site in time travel", "exclude private", "";
    ClearHour, "Forget the last hour", "clear delete history", "";
    ClearHistory, "Forget all history", "clear delete everything", "";
    ClearCookies, "Clear this workspace's cookies and site data", "delete sign out storage", "";

    Settings, "Settings", "preferences options", "Ctrl+,";
    Shortcuts, "Keyboard shortcuts", "keys help", "Ctrl+/";
    ThemeLight, "Use the light theme", "appearance colour", "";
    ThemeDark, "Use the dark theme", "appearance night", "";
    ThemeSystem, "Use the system's theme", "appearance auto", "";
    Quit, "Quit", "exit close", "Ctrl+Q";
}

impl Command {
    /// The shortcut as this system writes it.
    pub fn shown_keys(self) -> String {
        if cfg!(target_os = "macos") {
            if matches!(self, Self::History) {
                return "⌘Y".into();
            }
            let control = if self.keys().ends_with("Tab") {
                "⌃"
            } else {
                "⌘"
            };
            self.keys()
                .replace("Ctrl+", control)
                .replace("Shift+", "⇧")
                .replace("Alt+", "⌥")
        } else {
            self.keys().to_owned()
        }
    }

    /// Finds the command for a key press. `key` is what the key types without
    /// any modifiers held.
    pub fn for_key(key: &Key, modifiers: ModifiersState) -> Option<Self> {
        // Keys that work besides the ones shown.
        match (key, held(key, modifiers)) {
            (Key::Named(NamedKey::F5), (false, false, false)) => return Some(Self::Reload),
            (Key::Character(c), (true, _, false)) if c == "+" => return Some(Self::ZoomIn),
            (Key::Character(c), (true, true, false)) if c == "=" => return Some(Self::ZoomIn),
            (Key::Named(NamedKey::PageDown), (true, false, false)) => return Some(Self::NextTab),
            (Key::Named(NamedKey::PageUp), (true, false, false)) => return Some(Self::PreviousTab),
            // Command+H hides the app on macOS, so history is on Y there, as in other browsers.
            (Key::Character(c), (true, false, false))
                if cfg!(target_os = "macos") && c.eq_ignore_ascii_case("y") =>
            {
                return Some(Self::History);
            }
            _ => {}
        }
        Self::ALL
            .iter()
            .copied()
            .find(|command| matches(command.keys(), key, modifiers))
    }
}

fn held(key: &Key, modifiers: ModifiersState) -> (bool, bool, bool) {
    // macOS uses Command where others use Control, except with Tab: Command+Tab
    // switches apps and never reaches us.
    let main = if cfg!(target_os = "macos") && *key != Key::Named(NamedKey::Tab) {
        modifiers.super_key()
    } else {
        modifiers.control_key()
    };
    (main, modifiers.shift_key(), modifiers.alt_key())
}

fn matches(keys: &str, key: &Key, modifiers: ModifiersState) -> bool {
    if keys.is_empty() {
        return false;
    }
    let mut wanted = (false, false, false);
    let mut rest = keys;
    loop {
        if let Some(tail) = rest.strip_prefix("Ctrl+") {
            wanted.0 = true;
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("Shift+") {
            wanted.1 = true;
            rest = tail;
        } else if let Some(tail) = rest.strip_prefix("Alt+") {
            wanted.2 = true;
            rest = tail;
        } else {
            break;
        }
    }
    wanted == held(key, modifiers)
        && match key {
            Key::Character(typed) => typed.eq_ignore_ascii_case(rest),
            Key::Named(NamedKey::ArrowLeft) => rest == "Left",
            Key::Named(NamedKey::ArrowRight) => rest == "Right",
            Key::Named(NamedKey::Tab) => rest == "Tab",
            Key::Named(NamedKey::F6) => rest == "F6",
            Key::Named(NamedKey::F11) => rest == "F11",
            _ => false,
        }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use super::*;

    fn main_key() -> ModifiersState {
        if cfg!(target_os = "macos") {
            ModifiersState::SUPER
        } else {
            ModifiersState::CONTROL
        }
    }

    #[test]
    fn no_two_commands_share_a_shortcut() {
        let mut seen = HashSet::new();
        for command in Command::ALL {
            let keys = command.keys();
            assert!(keys.is_empty() || seen.insert(keys), "{keys} is used twice");
        }
    }

    #[test]
    fn shortcuts_need_exactly_their_modifiers() {
        let key = |text: &str| Key::Character(text.into());
        let main = main_key();
        let shift = ModifiersState::SHIFT;
        assert_eq!(Command::for_key(&key("t"), main), Some(Command::NewTab));
        assert_eq!(
            Command::for_key(&key("T"), main | shift),
            Some(Command::ReopenTab)
        );
        assert_eq!(Command::for_key(&key("t"), ModifiersState::empty()), None);
        assert_eq!(
            Command::for_key(&key("t"), main | ModifiersState::ALT),
            None
        );
        assert_eq!(Command::for_key(&key("\\"), main), Some(Command::Split));
        assert_eq!(
            Command::for_key(&Key::Named(NamedKey::ArrowLeft), ModifiersState::ALT),
            Some(Command::Back)
        );
        assert_eq!(
            Command::for_key(&Key::Named(NamedKey::Tab), ModifiersState::CONTROL | shift),
            Some(Command::PreviousTab)
        );
    }

    #[test]
    fn every_shortcut_can_be_pressed() {
        for command in Command::ALL.iter().filter(|c| !c.keys().is_empty()) {
            let keys = command.keys();
            let mut modifiers = ModifiersState::empty();
            let main = if keys.ends_with("Tab") {
                ModifiersState::CONTROL
            } else {
                main_key()
            };
            modifiers.set(main, keys.contains("Ctrl+"));
            modifiers.set(ModifiersState::SHIFT, keys.contains("Shift+"));
            modifiers.set(ModifiersState::ALT, keys.contains("Alt+"));
            let last = keys.rsplit('+').next().unwrap();
            let key = match last {
                "Left" => Key::Named(NamedKey::ArrowLeft),
                "Right" => Key::Named(NamedKey::ArrowRight),
                "Tab" => Key::Named(NamedKey::Tab),
                "F6" => Key::Named(NamedKey::F6),
                "F11" => Key::Named(NamedKey::F11),
                other => Key::Character(other.into()),
            };
            assert_eq!(Command::for_key(&key, modifiers), Some(*command), "{keys}");
        }
    }
}
