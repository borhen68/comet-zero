//! One place to type: finds tabs, history, bookmarks and commands, and goes to
//! addresses. The address bar, new tabs and split view all use it.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use comet_store::PageMatch;
use url::Url;

use crate::address;
use crate::commands::Command;
use crate::core::{Core, now};
use crate::search::{Haystack, HistoryIndex, Query, Scratch, familiarity, without_scheme};
use crate::tabs::{TabId, Workspaces};

/// The most results to show.
pub const ROWS: usize = 9;

/// Matches at least this good for each letter typed come before a web search.
const STRONG: u32 = 21;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Mode {
    /// Finds whatever fits best.
    Anything,
    /// The address field: prefers going somewhere in the current tab.
    Address,
    /// Puts what is chosen beside the current page.
    Split,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Go(Url),
    Search(String),
    Tab {
        id: TabId,
        title: String,
        url: String,
        workspace: Option<String>,
    },
    Workspace {
        index: usize,
        name: String,
    },
    Command(Command),
    Bookmark {
        url: String,
        title: String,
    },
    Visited {
        url: String,
        title: String,
    },
    Remembered(PageMatch),
}

pub struct PaletteState {
    pub mode: Mode,
    pub text: String,
    pub items: Vec<Item>,
    pub selected: usize,
    /// The rest of the address that the text is probably the start of. Then
    /// the first item goes there.
    pub completion: Option<String>,
    /// The text that `items` are for.
    searched: Option<String>,
    pub opened: Instant,
    /// Whether the text field has the keyboard yet.
    pub focused: bool,
    /// Whether to select the text, so that typing replaces it.
    pub select: bool,
    /// How long the last search took.
    pub took: Duration,
}

/// How to open what was chosen.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Target {
    #[default]
    Usual,
    NewTab,
    Beside,
}

impl PaletteState {
    pub fn new(mode: Mode, text: String) -> Self {
        Self {
            mode,
            text,
            items: Vec::new(),
            selected: 0,
            completion: None,
            searched: None,
            opened: Instant::now(),
            focused: false,
            select: true,
            took: Duration::ZERO,
        }
    }

    /// Adds text that was typed before the text field could take it.
    pub fn type_text(&mut self, text: &str) {
        if std::mem::take(&mut self.select) {
            self.text.clear();
            self.searched.get_or_insert_default();
        }
        self.text.push_str(text);
    }

    /// Searches again if the text has changed.
    pub fn update(&mut self, core: &Core) {
        if self.searched.as_ref() == Some(&self.text) {
            return;
        }
        let started = Instant::now();
        // An address that has not been touched is not a search yet.
        let untouched = self.searched.is_none() && !self.text.is_empty();
        self.items = if untouched {
            // Enter goes to what the field says, here as always.
            let mut items: Vec<Item> = Url::parse(&self.text)
                .ok()
                .map(Item::Go)
                .into_iter()
                .collect();
            items.extend(suggestions(core, self.mode));
            items.truncate(ROWS);
            items
        } else {
            search(core, self.mode, &self.text)
        };
        // Taking letters away means that the guess was wrong.
        let shortened = self
            .searched
            .as_ref()
            .is_some_and(|before| before.starts_with(&self.text));
        self.completion = None;
        if self.mode == Mode::Address && !untouched && !shortened {
            self.complete();
        }
        self.took = started.elapsed();
        if core.report_timings {
            eprintln!(
                "{:8.1} ms  to search for {:?} in {} pages",
                self.took.as_secs_f64() * 1000.0,
                self.text,
                core.history.len()
            );
        }
        self.selected = 0;
        self.searched = Some(self.text.clone());
    }

    fn complete(&mut self) {
        let known = self.items.iter().filter_map(|item| match item {
            Item::Visited { url, .. } | Item::Bookmark { url, .. } | Item::Tab { url, .. } => {
                Some(url.as_str())
            }
            _ => None,
        });
        let Some((rest, url)) = completion(&self.text, known) else {
            return;
        };
        self.items.retain(|item| match item {
            Item::Visited { url: other, .. } | Item::Bookmark { url: other, .. } => {
                other != url.as_str()
            }
            _ => true,
        });
        self.items.insert(0, Item::Go(url));
        self.items.truncate(ROWS);
        self.completion = Some(rest);
    }

    /// Goes back to exactly what was typed.
    pub fn refuse_completion(&mut self) {
        if self.completion.take().is_some() {
            self.items.remove(0);
            self.selected = self.selected.saturating_sub(1);
        }
    }

    pub fn accept_completion(&mut self) {
        if let Some(rest) = self.completion.take() {
            self.text.push_str(&rest);
        }
    }

    pub fn move_selection(&mut self, by: isize) {
        if !self.items.is_empty() {
            let count = self.items.len() as isize;
            self.selected = (self.selected as isize + by).rem_euclid(count) as usize;
        }
    }
}

/// What to offer before anything has been typed.
fn suggestions(core: &Core, mode: Mode) -> Vec<Item> {
    let spaces = &core.spaces;
    let mut items = Vec::new();
    match mode {
        Mode::Anything | Mode::Split => {
            let shown = |id| spaces.current().is_shown(id);
            let mut tabs: Vec<(usize, &crate::tabs::Tab)> = spaces
                .list
                .iter()
                .enumerate()
                .flat_map(|(space, workspace)| workspace.tabs.iter().map(move |tab| (space, tab)))
                .filter(|(space, tab)| {
                    !tab.is_start()
                        && !shown(tab.id)
                        && (mode == Mode::Anything || *space == spaces.current)
                })
                .collect();
            tabs.sort_by_key(|(_, tab)| std::cmp::Reverse(tab.last_used));
            items.extend(
                tabs.into_iter()
                    .take(6)
                    .map(|(space, tab)| tab_item(spaces, space, tab)),
            );
            if mode == Mode::Anything {
                items.extend(
                    [Command::NewTab, Command::TimeTravel, Command::Settings].map(Item::Command),
                );
            }
        }
        Mode::Address => {}
    }
    if mode != Mode::Anything {
        items.extend(
            core.history
                .favourites(now(), ROWS - items.len())
                .into_iter()
                .map(|entry| Item::Visited {
                    url: entry.url.clone(),
                    title: entry.title.clone(),
                }),
        );
    }
    items.truncate(ROWS);
    items
}

fn tab_item(spaces: &Workspaces, space: usize, tab: &crate::tabs::Tab) -> Item {
    Item::Tab {
        id: tab.id,
        title: tab.label(),
        url: tab.page_url().to_string(),
        workspace: (space != spaces.current).then(|| spaces.list[space].name.clone()),
    }
}

fn search(core: &Core, mode: Mode, text: &str) -> Vec<Item> {
    let typed = text.trim();
    if let Some(rest) = typed.strip_prefix('?') {
        return core
            .store
            .search_pages(rest, ROWS as u32)
            .unwrap_or_default()
            .into_iter()
            .map(Item::Remembered)
            .collect();
    }
    let (only_commands, only_tabs, typed) = match typed.split_at_checked(1) {
        Some((">", rest)) => (true, false, rest.trim()),
        Some(("@", rest)) => (false, true, rest.trim()),
        _ => (false, false, typed),
    };
    let restricted = only_commands || only_tabs;
    if typed.is_empty() && !restricted {
        return suggestions(core, mode);
    }

    let query = Query::new(typed);
    let mut scratch = Scratch::new();
    let mut found: Vec<(u32, Item)> = Vec::new();
    if !only_tabs && (only_commands || mode == Mode::Anything) {
        for command in Command::ALL {
            let haystack = Haystack::new(&[command.label(), command.words()]);
            if let Some(score) = query.score(&haystack, &mut scratch) {
                found.push((score + 14, Item::Command(*command)));
            }
        }
    }
    if !only_commands {
        for (space, workspace) in core.spaces.list.iter().enumerate() {
            if mode == Mode::Anything && space != core.spaces.current {
                let haystack = Haystack::new(&[&workspace.name, "workspace"]);
                if let Some(score) = query.score(&haystack, &mut scratch) {
                    let name = workspace.name.clone();
                    found.push((score + 14, Item::Workspace { index: space, name }));
                }
            }
            for tab in workspace.tabs.iter().filter(|tab| !tab.is_start()) {
                let elsewhere = space != core.spaces.current;
                if mode == Mode::Split && (elsewhere || workspace.is_shown(tab.id)) {
                    continue;
                }
                let label = tab.label();
                let haystack = Haystack::new(&[&label, without_scheme(tab.page_url().as_str())]);
                if let Some(score) = query.score(&haystack, &mut scratch) {
                    found.push((score + 24, tab_item(&core.spaces, space, tab)));
                }
            }
        }
    }
    if !restricted {
        for bookmark in &core.bookmarks {
            let haystack = Haystack::new(&[&bookmark.title, without_scheme(&bookmark.url)]);
            if let Some(score) = query.score(&haystack, &mut scratch) {
                let item = Item::Bookmark {
                    url: bookmark.url.clone(),
                    title: bookmark.title.clone(),
                };
                found.push((score + 18, item));
            }
        }
        found.extend(search_history(&core.history, &query));
    }
    found.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    // Next to a good match, scattered letters that happen to fit are only clutter.
    let best = found.first().map_or(0, |(score, _)| *score);
    found.retain(|(score, _)| *score * 2 >= best);
    let mut seen = HashSet::new();
    found.retain(|(_, item)| match item {
        Item::Tab { url, .. } | Item::Bookmark { url, .. } | Item::Visited { url, .. } => {
            seen.insert(url.clone())
        }
        _ => true,
    });

    let mut items: Vec<Item> = Vec::with_capacity(ROWS + 1);
    if restricted {
        items.extend(found.into_iter().map(|(_, item)| item));
    } else {
        let strong = STRONG * typed.chars().filter(|c| !c.is_whitespace()).count() as u32;
        let direct = match address::parse(typed) {
            Some(url) => Item::Go(url),
            None => Item::Search(typed.to_owned()),
        };
        // In an address bar, what was typed comes first, so that pressing Enter
        // is predictable. Elsewhere, good matches do.
        let position = match (&direct, mode) {
            (Item::Search(_), Mode::Anything | Mode::Split) => found
                .partition_point(|(score, _)| *score >= strong)
                .min(ROWS - 1),
            _ => 0,
        };
        items.extend(found.into_iter().map(|(_, item)| item));
        items.insert(position.min(items.len()), direct);
    }
    items.truncate(ROWS);
    items
}

/// Finds an address that starts with what was typed, and returns the rest of it
/// and where it leads. Until there is a slash, only the site is completed.
fn completion<'a>(typed: &str, known: impl Iterator<Item = &'a str>) -> Option<(String, Url)> {
    if typed.is_empty() || typed.contains(char::is_whitespace) {
        return None;
    }
    let start = typed.to_ascii_lowercase();
    for address in known {
        let Some((_, bare)) = address.split_once("://") else {
            continue;
        };
        let short = bare.strip_prefix("www.").unwrap_or(bare);
        for form in [short, bare] {
            if !form.to_ascii_lowercase().starts_with(&start) {
                continue;
            }
            let rest = &form[typed.len()..];
            let mut url = Url::parse(address).ok()?;
            let rest = if typed.contains('/') {
                rest
            } else {
                url.set_path("/");
                url.set_query(None);
                url.set_fragment(None);
                rest.split('/').next().unwrap_or_default()
            };
            if !rest.is_empty() && matches!(url.scheme(), "http" | "https") {
                return Some((rest.to_owned(), url));
            }
        }
    }
    None
}

fn search_history(history: &HistoryIndex, query: &Query) -> Vec<(u32, Item)> {
    history
        .search(query, now(), ROWS)
        .into_iter()
        .map(|(entry, score)| {
            debug_assert!(score >= familiarity(entry, now()));
            let item = Item::Visited {
                url: entry.url.clone(),
                title: entry.title.clone(),
            };
            (score, item)
        })
        .collect()
}

impl Core {
    /// Carries out what was chosen in the palette.
    pub fn choose(&mut self, item: Item, mode: Mode, target: Target) {
        self.ui.palette = None;
        let target = match (target, mode) {
            (Target::Usual, Mode::Split) => Target::Beside,
            (target, _) => target,
        };
        let address = match item {
            Item::Command(command) => return self.run(command),
            Item::Workspace { index, .. } => return self.show_workspace(index),
            Item::Tab { id, .. } if target == Target::Beside => return self.split_with(id),
            Item::Tab { id, .. } => return self.show_tab(id),
            Item::Go(url) => url,
            Item::Search(words) => self.settings.search.search(&words),
            Item::Bookmark { url, .. }
            | Item::Visited { url, .. }
            | Item::Remembered(PageMatch { url, .. }) => match Url::parse(&url) {
                Ok(url) => url,
                Err(_) => return,
            },
        };
        match target {
            Target::Usual => self.open(address),
            Target::NewTab => {
                self.open_in_new_tab(address, true);
            }
            Target::Beside => {
                if self.spaces.current().panes.len() >= crate::tabs::MAX_PANES {
                    return self.toast("Split view has room for four pages.");
                }
                let id = self.open_in_new_tab(address, false);
                self.split_with(id);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use comet_store::HistoryEntry;

    use super::*;

    #[test]
    fn completes_addresses_people_have_been_to() {
        let known = [
            "https://www.github.com/servo/servo?tab=readme",
            "https://news.example/today",
            "file:///etc/hosts",
        ];
        let complete = |typed: &str| {
            completion(typed, known.into_iter()).map(|(rest, url)| (rest, url.to_string()))
        };
        let found = |rest: &str, url: &str| Some((rest.to_owned(), url.to_owned()));
        // The site first, and the page only once somebody asks for more.
        assert_eq!(complete("gi"), found("thub.com", "https://www.github.com/"));
        assert_eq!(complete("GIT"), found("hub.com", "https://www.github.com/"));
        assert_eq!(
            complete("www.g"),
            found("ithub.com", "https://www.github.com/")
        );
        assert_eq!(
            complete("github.com/servo/s"),
            found("ervo?tab=readme", known[0])
        );
        assert_eq!(complete("news.example"), None);
        assert_eq!(complete("hub"), None);
        assert_eq!(complete("news today"), None);
        assert_eq!(complete("/etc"), None);
        assert_eq!(complete(""), None);
        assert_eq!(complete("é"), None);
    }

    /// The target is 30 ms with 100,000 entries, in release builds. This runs
    /// unoptimised too, so it only guards against something going badly wrong;
    /// `--bench-palette` measures the real thing.
    #[test]
    fn a_large_history_is_searched_quickly() {
        let entries = (0..100_000)
            .map(|n| HistoryEntry {
                url: format!(
                    "https://site{}.example/articles/{n}/a-story-about-comets",
                    n % 977
                ),
                title: format!("Story number {n} about comets and other things"),
                visits: 1 + n % 7,
                last_visit: i64::from(n),
            })
            .collect();
        let index = HistoryIndex::new(entries);
        let started = Instant::now();
        let found = search_history(&index, &Query::new("story 4242 comets"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(matches!(&found[0].1, Item::Visited { title, .. } if title.contains("4242")));
        assert!(found.len() <= ROWS);
    }
}
