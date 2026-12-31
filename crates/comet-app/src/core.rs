//! The browser itself: owns everything, reacts to the engine and to commands.
//!
//! Changes are made to the model first. [`Core::sync`] then makes the engine's
//! views match it, so there is a single place that starts, shows and sizes them.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use comet_engine::{
    Arriving, ColorScheme, Download, LoadStatus, PixelRect, Pixels, Prompt, PromptId, Reply,
    Storage, ViewEvent, ViewId, ViewOptions, WebEngine, WebView,
};
use comet_shield::Shield;
use comet_store::{Bookmark, HistoryEntry, Icon, SavedDownload, SiteList, Store};
use egui::Rect;
use url::Url;
use winit::dpi::PhysicalSize;
use winit::window::Window;

use crate::address;
use crate::blocking::{self, Guard};
use crate::commands::Command;
use crate::downloads::{self, Contents, Downloads};
use crate::palette::{Mode, PaletteState};
use crate::pdf::Pdf;
use crate::profile::Profile;
use crate::reader::{self, Article};
use crate::scripts;
use crate::search::HistoryIndex;
use crate::settings::{Settings, TabsAt, ThemeChoice};
use crate::source;
use crate::system::{self, DefaultBrowser};
use crate::tabs::{GroupId, Step, Tab, TabId, Told, Workspaces};
use crate::theme::{
    BOOKMARKS_HEIGHT, GUTTER, Palette, SIDEBAR_WIDTH, STRIP_HEIGHT, TOOLBAR_HEIGHT,
};
use crate::ui::{Drawer, UiState};

/// How long to wait after a change before saving, so that a burst of changes
/// is saved once.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// Pages keep adding text for a while after they say they have loaded.
const TEXT_DELAY: Duration = Duration::from_millis(1200);
const COOKIE_INTERVAL: Duration = Duration::from_secs(20);
const SLEEP_CHECK: Duration = Duration::from_secs(20);
/// How often to see whether the filter lists are due, and after how many seconds
/// they are. Their authors ask for four days.
const LISTS_CHECK: Duration = Duration::from_secs(60 * 60);
const LISTS_AGE: i64 = 4 * 24 * 60 * 60;
/// Leaves the network to the first pages.
const LISTS_START: Duration = Duration::from_secs(30);
/// Processes need a moment to end before their memory is back.
const MEMORY_DELAY: Duration = Duration::from_millis(1500);
const TOAST_TIME: Duration = Duration::from_secs(5);
/// The most history to keep ready for searching.
const HISTORY_IN_MEMORY: u32 = 250_000;
/// The setting that lists the storage of deleted workspaces, a name per line,
/// for as long as it is still there.
const STORAGE_TO_DELETE: &str = "storage_to_delete";

pub struct Core {
    // Views must go before the engine, and the engine before the window.
    pub spaces: Workspaces,
    pub prompts: Vec<Pending>,
    file_replies: HashMap<u64, Reply<Option<Vec<PathBuf>>>>,
    pub engine: Box<dyn WebEngine>,
    pub window: Rc<Window>,

    pub guard: Rc<Guard>,
    pub store: Store,
    /// `None` in a private window.
    pub profile: Option<Profile>,
    pub settings: Settings,
    pub history: HistoryIndex,
    pub bookmarks: Vec<Bookmark>,
    pub downloads: Downloads,
    pub saved_downloads: Vec<SavedDownload>,
    pub unremembered: HashSet<String>,
    pub icons: Icons,

    pub ui: UiState,
    pub toasts: Vec<Toast>,
    /// What the page wants to say, usually where a link leads.
    pub status: Option<String>,
    pub palette: Palette,
    pub reduced_motion: bool,
    system_reduced_motion: bool,
    system_dark: bool,
    pub local_offset: time::UtcOffset,
    /// Where each visible page is, in window pixels.
    pub layout: Vec<(TabId, PixelRect)>,
    pub new_frames: HashSet<ViewId>,
    pub should_quit: bool,
    pub report_timings: bool,
    /// When a tab was last asked for, until it has been drawn.
    pub switched: Option<(TabId, Instant)>,

    closed: Vec<Closed>,
    answers: (Sender<Answer>, Receiver<Answer>),
    wake: Arc<dyn Fn() + Send + Sync>,
    save_at: Option<Instant>,
    cookies_at: Instant,
    sleep_check_at: Instant,
    lists_at: Instant,
    pub lists: Lists,
    /// `None` until it has been looked up.
    pub default_browser: Option<DefaultBrowser>,
    read_text_at: Vec<(TabId, Instant)>,
    measuring: Option<Measurement>,
    /// Tabs that should sleep if they turn out to have nothing to lose. The
    /// flag says whether a person asked for it.
    drowsy: HashMap<TabId, bool>,
}

/// What is known about updates of the filter lists.
#[derive(Default)]
pub struct Lists {
    pub fetching: bool,
    /// When they were last fetched, or found to be up to date.
    pub checked: Option<i64>,
    pub problem: Option<String>,
}

/// Results of work done on other threads.
enum Answer {
    History(Vec<HistoryEntry>),
    ReducedMotion(bool),
    /// Only asked where the window system does not say.
    SystemTheme(bool),
    Files(u64, Option<Vec<PathBuf>>),
    /// Where to save the page at an address.
    SaveAt(PathBuf, Url, Contents),
    /// The source of a page, written down for the view that wants it.
    Source(ViewId, Url, String),
    /// New rules, or `None` if the ones in use are the newest.
    Lists(Result<Option<Box<Shield>>, String>),
    DefaultBrowser(DefaultBrowser),
}

struct Measurement {
    before: u64,
    tabs: Vec<TabId>,
    ready_at: Instant,
}

struct Closed {
    workspace: u64,
    parent: Option<TabId>,
    url: Url,
    title: String,
    zoom: f32,
    trail: crate::tabs::Trail,
}

/// A question that is waiting for the person to answer.
pub struct Pending {
    pub id: PromptId,
    pub tab: TabId,
    pub question: Question,
    pub draft: Draft,
    pub born: Instant,
}

pub enum Question {
    Page(Prompt),
    /// A link that another program would have to open.
    OpenElsewhere(Url),
}

/// What has been typed or picked so far.
#[derive(Default)]
pub struct Draft {
    pub text: String,
    pub secret: String,
    pub selected: Vec<usize>,
    pub color: [u8; 3],
    pub focused: bool,
}

pub struct Toast {
    pub text: String,
    pub until: Instant,
    pub born: Instant,
    pub undo: bool,
}

#[derive(Default)]
pub struct Icons {
    textures: HashMap<String, Option<egui::TextureHandle>>,
}

pub struct Setup {
    pub engine: Box<dyn WebEngine>,
    pub window: Rc<Window>,
    pub guard: Rc<Guard>,
    pub store: Store,
    pub profile: Option<Profile>,
    pub addresses: Vec<Url>,
    pub wake: Arc<dyn Fn() + Send + Sync>,
    pub local_offset: time::UtcOffset,
    pub system_dark: bool,
}

pub fn now() -> i64 {
    time::OffsetDateTime::now_utc().unix_timestamp()
}

fn saving(name: &str) -> String {
    format!("Saving {name}")
}

/// Storage failures must not take the browser down, but must not be silent.
fn report<T>(what: &str, result: comet_store::Result<T>) -> Option<T> {
    result
        .map_err(|error| eprintln!("comet-zero: could not {what}: {error}"))
        .ok()
}

impl Core {
    pub fn new(setup: Setup) -> Self {
        let Setup {
            engine,
            window,
            guard,
            store,
            profile,
            addresses,
            wake,
            local_offset,
            system_dark,
        } = setup;
        let settings = Settings::load(&store);
        let is_private = profile.is_none();
        let mut spaces = match report("read the last session", store.load_session()) {
            Some(session) => Workspaces::restore(session),
            None => Workspaces::new(),
        };
        if is_private {
            spaces.current_mut().name = "Private".to_owned();
        }
        let checked = report("read settings", store.setting("lists-checked"))
            .flatten()
            .and_then(|time| time.parse().ok());
        let start = Instant::now();
        let mut core = Self {
            palette: Palette::new(false, 0, is_private),
            bookmarks: report("read bookmarks", store.bookmarks()).unwrap_or_default(),
            saved_downloads: report("read downloads", store.downloads()).unwrap_or_default(),
            unremembered: report("read settings", store.sites(SiteList::Unremembered))
                .unwrap_or_default()
                .into_iter()
                .collect(),
            downloads: Downloads::new(wake.clone()),
            spaces,
            prompts: Vec::new(),
            file_replies: HashMap::new(),
            engine,
            window,
            guard,
            store,
            profile,
            settings,
            history: HistoryIndex::default(),
            icons: Icons::default(),
            ui: UiState::default(),
            toasts: Vec::new(),
            status: None,
            reduced_motion: false,
            system_reduced_motion: false,
            system_dark,
            local_offset,
            layout: Vec::new(),
            new_frames: HashSet::new(),
            should_quit: false,
            report_timings: false,
            switched: None,
            closed: Vec::new(),
            answers: channel(),
            wake,
            save_at: None,
            cookies_at: start + COOKIE_INTERVAL,
            sleep_check_at: start + SLEEP_CHECK,
            lists_at: start + LISTS_START,
            lists: Lists {
                checked,
                ..Lists::default()
            },
            default_browser: None,
            read_text_at: Vec::new(),
            measuring: None,
            drowsy: HashMap::new(),
        };
        core.start_background_work();
        core.finish_deleting_storage();
        for address in addresses {
            core.open_in_new_tab(address, true);
        }
        core.note_crash();
        core.apply_theme();
        core
    }

    pub fn is_private(&self) -> bool {
        self.profile.is_none()
    }

    fn start_background_work(&self) {
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        let database = self.profile.as_ref().map(Profile::database);
        let ask_theme = self.window.theme().is_none();
        let work = move || {
            let history = database.map(|path| {
                Store::open(&path).and_then(|store| store.recent_history(HISTORY_IN_MEMORY, 0))
            });
            if let Some(entries) = history.and_then(|result| report("read history", result)) {
                let _ = sender.send(Answer::History(entries));
                wake();
            }
            let reduced = crate::settings::system_prefers_reduced_motion();
            let _ = sender.send(Answer::ReducedMotion(reduced));
            if ask_theme && let Some(dark) = crate::settings::system_prefers_dark() {
                let _ = sender.send(Answer::SystemTheme(dark));
            }
            wake();
        };
        if let Err(error) = std::thread::Builder::new()
            .name("startup".into())
            .spawn(work)
        {
            eprintln!("comet-zero: could not load history: {error}");
        }
    }

    /// Notices if the last run ended without saying goodbye.
    fn note_crash(&mut self) {
        if self.is_private() {
            return;
        }
        let crashed = self.store.setting("running").ok().flatten().as_deref() == Some("yes");
        report("write settings", self.store.set_setting("running", "yes"));
        if crashed && self.spaces.all_tabs().any(|tab| !tab.is_start()) {
            self.toast("Comet Zero did not close properly last time. Your tabs are back.");
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.add_toast(text.into(), false);
    }

    fn add_toast(&mut self, text: String, undo: bool) {
        let born = Instant::now();
        self.toasts
            .retain(|toast| toast.text != text && !(undo && toast.undo));
        self.toasts.push(Toast {
            text,
            until: born + TOAST_TIME,
            born,
            undo,
        });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
        self.redraw();
    }

    /// Lists of pages have to be read again.
    fn lists_changed(&mut self) {
        self.ui.drawer_stale = true;
        self.ui.favourites = None;
    }

    pub fn redraw(&self) {
        self.window.request_redraw();
    }

    // ---- Appearance ----

    pub fn set_system_theme(&mut self, dark: bool) {
        self.system_dark = dark;
        self.apply_theme();
    }

    pub fn is_dark(&self) -> bool {
        match self.settings.theme {
            ThemeChoice::System => self.system_dark,
            ThemeChoice::Light => false,
            ThemeChoice::Dark => true,
        }
    }

    pub fn apply_theme(&mut self) {
        let dark = self.is_dark();
        self.palette = Palette::new(dark, self.spaces.current().accent, self.is_private());
        self.reduced_motion = self.system_reduced_motion
            || self.settings.motion == crate::settings::MotionChoice::Reduced;
        let scheme = color_scheme(dark);
        for view in self.spaces.all_tabs().filter_map(|tab| tab.view.as_ref()) {
            view.set_color_scheme(scheme);
        }
        self.redraw();
    }

    pub fn change_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        change(&mut self.settings);
        report("save settings", self.settings.save(&self.store));
        self.apply_theme();
        self.sync();
    }

    // ---- Layout ----

    fn fullscreen_tab(&self) -> Option<TabId> {
        let tab = self.spaces.tab();
        (tab.fullscreen && tab.view.is_some()).then_some(tab.id)
    }

    /// Whether the tabs and the toolbar take up room.
    pub fn is_chrome_docked(&self) -> bool {
        !self.settings.focus_mode && self.fullscreen_tab().is_none()
    }

    pub fn tabs_on_top(&self) -> bool {
        self.settings.tabs_at == TabsAt::Top
    }

    /// Room for the window's own buttons at the left of the top row.
    pub fn top_inset(&self) -> f32 {
        if self.window.fullscreen().is_some() {
            8.0
        } else {
            crate::theme::WINDOW_BUTTONS.max(8.0)
        }
    }

    pub fn shows_bookmarks_bar(&self) -> bool {
        !self.bookmarks.is_empty() && (self.settings.bookmarks_bar || self.spaces.tab().is_start())
    }

    /// How tall the rows above the page are together.
    pub fn top_height(&self) -> f32 {
        let strip = if self.tabs_on_top() {
            STRIP_HEIGHT
        } else {
            0.0
        };
        let bookmarks = if self.shows_bookmarks_bar() {
            BOOKMARKS_HEIGHT
        } else {
            0.0
        };
        strip + TOOLBAR_HEIGHT + bookmarks
    }

    /// The part of the window that pages fill, in points.
    pub fn page_area(&self) -> Rect {
        let scale = self.window.scale_factor() as f32;
        let size = self.window.inner_size();
        let full = Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(size.width as f32 / scale, size.height as f32 / scale),
        );
        if !self.is_chrome_docked() {
            return full;
        }
        let left = if self.tabs_on_top() {
            0.0
        } else {
            SIDEBAR_WIDTH.min(full.width())
        };
        Rect::from_min_max(
            egui::pos2(left, self.top_height().min(full.bottom())),
            full.max,
        )
    }

    /// Where every pane is, in points.
    pub fn pane_rects(&self) -> Vec<(TabId, Rect)> {
        let area = self.page_area();
        if let Some(tab) = self.fullscreen_tab() {
            return vec![(tab, area)];
        }
        let panes = &self.spaces.current().panes;
        let width = (area.width() - GUTTER * (panes.len() - 1) as f32).max(0.0);
        let mut left = area.left();
        panes
            .iter()
            .map(|pane| {
                let rect = Rect::from_min_size(
                    egui::pos2(left, area.top()),
                    egui::vec2(width * pane.share, area.height()),
                );
                left = rect.right() + GUTTER;
                (pane.tab, rect)
            })
            .collect()
    }

    /// Makes the engine's views match the model.
    pub fn sync(&mut self) {
        let scale = self.window.scale_factor() as f32;
        let window = self.window.inner_size();
        self.layout = self
            .pane_rects()
            .into_iter()
            .map(|(tab, rect)| {
                let edge =
                    |value: f32, most: u32| ((value * scale).round().max(0.0) as u32).min(most);
                let (left, top) = (
                    edge(rect.left(), window.width),
                    edge(rect.top(), window.height),
                );
                let rect = PixelRect {
                    x: left,
                    y: top,
                    width: edge(rect.right(), window.width).saturating_sub(left),
                    height: edge(rect.bottom(), window.height).saturating_sub(top),
                };
                (tab, rect)
            })
            .collect();
        for (tab, rect) in self.layout.clone() {
            self.start_page(tab, rect);
        }

        let current = self.spaces.tab().id;
        for tab in self.spaces.list.iter_mut().flat_map(|w| &mut w.tabs) {
            let Some(view) = &tab.view else {
                tab.pdf = None;
                continue;
            };
            let rect = self.layout.iter().find(|(id, _)| *id == tab.id);
            let mut wanted = tab.told;
            wanted.visible = rect.is_some();
            wanted.focused = tab.id == current;
            if let Some((_, rect)) = rect {
                wanted.size = (rect.width, rect.height);
            }
            if wanted.size != tab.told.size {
                view.resize(PhysicalSize::new(wanted.size.0, wanted.size.1));
            }
            if wanted.visible != tab.told.visible {
                view.set_visible(wanted.visible);
                self.new_frames.insert(view.id());
            }
            if wanted.focused != tab.told.focused {
                view.set_focused(wanted.focused);
            }
            tab.told = wanted;
        }
        self.update_window_title();
        self.redraw();
    }

    /// Starts the page of a tab that is about to be shown, if it is not running.
    fn start_page(&mut self, id: TabId, rect: PixelRect) {
        let Some((space, tab)) = self.spaces.find(id) else {
            return;
        };
        if tab.view.is_some() || tab.is_start() || tab.stopped {
            return;
        }
        let options = ViewOptions {
            url: tab.page_url().clone(),
            size: PhysicalSize::new(rect.width, rect.height),
            scale_factor: self.window.scale_factor(),
            color_scheme: color_scheme(self.is_dark()),
            storage: self.storage_of(space),
            opened_from: tab.opened_from.clone(),
        };
        match self.engine.create_view(options) {
            Ok(view) => {
                if let Some(tab) = self.spaces.find_mut(id) {
                    if (tab.zoom - 1.0).abs() > f32::EPSILON {
                        view.set_zoom(tab.zoom);
                    }
                    if tab.muted {
                        view.set_muted(true);
                    }
                    tab.view = Some(view);
                    tab.sounding = false;
                    tab.opened_from = None;
                    tab.pdf = None;
                    tab.known_pdfs.clear();
                    tab.reading = None;
                    tab.saved_memory = 0;
                    tab.load = LoadStatus::Started;
                    tab.load_started = Instant::now();
                    tab.restore_scroll = tab.scroll > 0.0;
                    tab.told = Told {
                        visible: true,
                        focused: false,
                        size: (rect.width, rect.height),
                    };
                }
            }
            Err(error) => self.toast(format!("Could not open the page: {error}")),
        }
    }

    pub fn storage_of(&self, space: usize) -> Storage {
        match &self.profile {
            Some(profile) => Storage::Directory(profile.storage(&self.spaces.list[space].storage)),
            None => Storage::Memory,
        }
    }

    fn update_window_title(&self) {
        let tab = self.spaces.tab();
        let name = if self.is_private() {
            "Comet Zero (Private)"
        } else {
            "Comet Zero"
        };
        self.window.set_title(&if tab.is_start() {
            name.to_owned()
        } else {
            format!("{} — {name}", tab.label())
        });
    }

    // ---- Tabs ----

    /// Goes to an address in the current tab.
    pub fn open(&mut self, url: Url) {
        let tab = self.spaces.tab_mut();
        tab.last_used = Instant::now();
        tab.scroll = 0.0;
        match &tab.view {
            Some(view) if tab.trail.has_page() => {
                view.load(url);
                tab.load = LoadStatus::Started;
                tab.load_started = Instant::now();
            }
            _ => {
                // A sleeping tab keeps its history when it goes somewhere new.
                if tab.is_asleep() {
                    tab.trail.older.push(tab.url.clone());
                    tab.trail.newer.clear();
                }
                // The engine cannot send a view elsewhere before its first page
                // has come, so this one starts over.
                tab.view = None;
                tab.stopped = false;
                tab.url = url;
                tab.opened_from = None;
                tab.title.clear();
            }
        }
        self.changed();
    }

    pub fn open_in_new_tab(&mut self, url: Url, show: bool) -> TabId {
        let tab = self.spaces.new_tab(url);
        let id = tab.id;
        let workspace = self.spaces.current_mut();
        // The empty tab that a new workspace starts with has served its purpose.
        let empty = (workspace.tabs.len() == 1 && workspace.tabs[0].is_start())
            .then(|| workspace.tabs[0].id);
        workspace.insert(tab, None);
        if show {
            workspace.show(id);
        }
        if let Some(empty) = empty.filter(|_| show) {
            workspace.remove(empty, || unreachable!("another tab was just added"));
        }
        self.changed();
        id
    }

    pub fn show_tab(&mut self, id: TabId) {
        let Some((space, _)) = self.spaces.find(id) else {
            return;
        };
        let left = self.spaces.tab_mut();
        left.last_used = Instant::now();
        if left.id != id {
            self.switched = Some((id, left.last_used));
        }
        let other_space = space != self.spaces.current;
        self.spaces.current = space;
        self.spaces.current_mut().show(id);
        self.status = None;
        self.ui.find = None;
        self.ui.palette = None;
        if other_space {
            self.apply_theme();
        }
        self.changed();
    }

    pub fn show_workspace(&mut self, index: usize) {
        if index < self.spaces.list.len() {
            let id = self.spaces.list[index].current_id();
            self.show_tab(id);
        }
    }

    pub fn close_tab(&mut self, id: TabId) {
        let Some((space, _)) = self.spaces.find(id) else {
            return;
        };
        let replacement = self.spaces.new_tab(address::start());
        let workspace = &mut self.spaces.list[space];
        let number = workspace.id;
        let was_only_start = workspace.tabs.len() == 1 && workspace.tabs[0].is_start();
        if was_only_start {
            return;
        }
        let Some(mut tab) = workspace.remove(id, || replacement) else {
            return;
        };
        self.prompts.retain(|prompt| prompt.tab != id);
        if let Some(view) = tab.view.take() {
            self.guard.reset(view.id());
        }
        if !tab.is_start() {
            tab.trail.fold();
            self.closed.push(Closed {
                workspace: number,
                parent: tab.parent,
                url: tab.page_url().clone(),
                title: tab.title,
                zoom: tab.zoom,
                trail: tab.trail,
            });
            if self.closed.len() > 50 {
                self.closed.remove(0);
            }
        }
        self.changed();
    }

    pub fn recently_closed(&self) -> impl Iterator<Item = (&str, &Url)> {
        self.closed
            .iter()
            .rev()
            .map(|closed| (closed.title.as_str(), &closed.url))
    }

    /// Makes a recently closed tab the next one to be reopened.
    pub fn bring_forward(&mut self, from_last: usize) {
        if let Some(index) = self.closed.len().checked_sub(from_last + 1) {
            let closed = self.closed.remove(index);
            self.closed.push(closed);
        }
    }

    pub fn reopen_tab(&mut self) {
        let Some(closed) = self.closed.pop() else {
            self.toast("There is no closed tab to reopen.");
            return;
        };
        if let Some(space) = self
            .spaces
            .list
            .iter()
            .position(|workspace| workspace.id == closed.workspace)
        {
            self.spaces.current = space;
        }
        let mut tab = self.spaces.new_tab(closed.url);
        tab.title = closed.title;
        tab.zoom = closed.zoom;
        tab.trail = closed.trail;
        let id = tab.id;
        self.spaces.current_mut().insert(tab, closed.parent);
        self.show_tab(id);
        self.apply_theme();
    }

    /// The tabs in the order they are on screen, without the hidden ones.
    fn tabs_in_order(&self) -> Vec<TabId> {
        let workspace = self.spaces.current();
        if self.tabs_on_top() {
            let current = workspace.current_id();
            let tabs = workspace.tabs.iter();
            return tabs
                .filter(|tab| tab.id == current || !workspace.is_folded(tab))
                .map(|tab| tab.id)
                .collect();
        }
        let rows = workspace.visible().into_iter();
        rows.map(|(index, _)| workspace.tabs[index].id).collect()
    }

    fn step_tab(&mut self, by: isize) {
        let tabs = self.tabs_in_order();
        let current = self.spaces.current().current_id();
        let at = tabs.iter().position(|id| *id == current).unwrap_or(0);
        let next = (at as isize + by).rem_euclid(tabs.len() as isize) as usize;
        self.show_tab(tabs[next]);
    }

    /// Shows a tab by its place, counting from zero. The ninth shortcut means
    /// the last tab when they are in a row, as in other browsers.
    pub fn show_row(&mut self, row: usize) {
        let tabs = self.tabs_in_order();
        let last = self.tabs_on_top() && row == 8;
        if let Some(id) = if last { tabs.last() } else { tabs.get(row) } {
            self.show_tab(*id);
        }
    }

    fn step_back(&mut self, back: bool) {
        let tab = self.spaces.tab_mut();
        let here = tab.page_url().clone();
        let step = if back {
            tab.trail.back(&here)
        } else {
            tab.trail.forward(&here)
        };
        match step {
            Some(Step::Engine(by)) => {
                if let Some(view) = &tab.view {
                    view.go(by);
                }
            }
            Some(Step::Reopen(url)) => {
                tab.view = None;
                tab.stopped = false;
                tab.reading = None;
                tab.scroll = 0.0;
                tab.url = url;
                self.changed();
            }
            None => {}
        }
    }

    /// Call after changing which tabs there are or which are shown.
    pub fn changed(&mut self) {
        self.save_soon();
        self.sync();
    }

    pub fn save_soon(&mut self) {
        if !self.is_private() && self.save_at.is_none() {
            self.save_at = Some(Instant::now() + SAVE_DELAY);
        }
    }

    fn save_session(&mut self) {
        self.save_at = None;
        if !self.is_private() {
            let session = self.spaces.save();
            report("save your tabs", self.store.save_session(&session));
        }
    }

    /// Saves everything because the browser is about to close.
    pub fn finish(&mut self) {
        self.downloads.cancel_all();
        self.save_session();
        if !self.is_private() {
            let scale = self.window.scale_factor();
            let size = self.window.inner_size().to_logical::<f64>(scale);
            let maximized = u8::from(self.window.is_maximized());
            if self.window.fullscreen().is_none() {
                let size = format!("{} {} {maximized}", size.width, size.height);
                report("write settings", self.store.set_setting("window", &size));
            }
            report("write settings", self.store.set_setting("running", "no"));
        }
    }

    // ---- Commands ----

    pub fn run(&mut self, command: Command) {
        use Command as C;
        match command {
            C::NewTab => self.new_tab(None),
            C::CloseTab => self.close_tab(self.spaces.tab().id),
            C::ReopenTab => self.reopen_tab(),
            C::DuplicateTab => {
                let tab = self.spaces.tab();
                let (id, url) = (tab.id, tab.page_url().clone());
                let copy = self.spaces.new_tab(url);
                let copy_id = copy.id;
                self.spaces.current_mut().insert(copy, Some(id));
                self.show_tab(copy_id);
            }
            C::PinTab => self.toggle_pinned(self.spaces.tab().id),
            C::GroupTab => self.group_tab(self.spaces.tab().id),
            C::MuteTab => self.toggle_muted(self.spaces.tab().id),
            C::CloseOthers => self.close_others(self.spaces.tab().id),
            C::CloseRight => self.close_right(self.spaces.tab().id),
            C::SearchTabs => {
                self.open_palette(Mode::Anything);
                if let Some(palette) = &mut self.ui.palette {
                    palette.text = "@".to_owned();
                    palette.select = false;
                }
            }
            C::NextTab => self.step_tab(1),
            C::PreviousTab => self.step_tab(-1),
            C::CloseBranch => self.close_branch(self.spaces.tab().id),
            C::ToggleBranch => {
                let id = self.spaces.tab().id;
                self.toggle_branch(id);
            }
            C::SleepTab => {
                let space = self.spaces.current_mut();
                let id = space.current_id();
                if space.panes.len() > 1 {
                    space.remove_pane(space.focus);
                } else if space.tabs.len() > 1 {
                    self.step_tab(1);
                }
                self.request_sleep(vec![id], true);
            }
            C::SleepOthers => {
                let current = self.spaces.current();
                let ids = self
                    .spaces
                    .all_tabs()
                    .filter(|tab| tab.view.is_some() && !current.is_shown(tab.id))
                    .map(|tab| tab.id)
                    .collect();
                self.request_sleep(ids, true);
            }
            C::Address => self.open_palette(Mode::Address),
            C::Palette => self.open_palette(Mode::Anything),
            C::Back => self.step_back(true),
            C::Forward => self.step_back(false),
            C::Reload => self.reload(),
            C::Stop => self.stop(),
            C::CopyAddress => {
                if !self.spaces.tab().is_start() {
                    self.ui.copy = Some(self.spaces.tab().page_url().to_string());
                    self.toast("Address copied");
                }
            }
            C::ViewSource => self.view_source(),
            C::SavePage => self.save_page(),
            C::Find => {
                if self.spaces.tab().view.is_some() {
                    let find = self.ui.find.get_or_insert_default();
                    find.take_focus = true;
                    self.redraw();
                }
            }
            C::ZoomIn => self.zoom(|zoom| zoom * 1.1),
            C::ZoomOut => self.zoom(|zoom| zoom / 1.1),
            C::ZoomReset => self.zoom(|_| 1.0),
            C::Reader => self.toggle_reader(),
            C::Split => self.open_palette(Mode::Split),
            C::ClosePane => {
                let workspace = self.spaces.current_mut();
                let focus = workspace.focus;
                workspace.remove_pane(focus);
                self.changed();
            }
            C::NextPane => {
                let workspace = self.spaces.current_mut();
                workspace.focus = (workspace.focus + 1) % workspace.panes.len();
                self.changed();
            }
            C::EvenPanes => {
                self.spaces.current_mut().even_out();
                self.changed();
            }
            C::Focus => {
                self.change_settings(|settings| settings.focus_mode = !settings.focus_mode);
            }
            C::TabsAtSide => self.change_settings(|settings| {
                settings.tabs_at = match settings.tabs_at {
                    TabsAt::Top => TabsAt::Side,
                    TabsAt::Side => TabsAt::Top,
                };
            }),
            C::BookmarksBar => {
                self.change_settings(|settings| settings.bookmarks_bar = !settings.bookmarks_bar);
                if self.settings.bookmarks_bar && self.bookmarks.is_empty() {
                    self.toast("The bookmarks bar appears once you have a bookmark.");
                }
            }
            C::Fullscreen => {
                let is_full = self.window.fullscreen().is_some();
                self.window.set_fullscreen(
                    (!is_full).then_some(winit::window::Fullscreen::Borderless(None)),
                );
            }
            C::NewWorkspace => {
                if self.is_private() {
                    self.toast("Private windows have a single workspace.");
                    return;
                }
                let number = self.spaces.list.len() + 1;
                let index = self.spaces.add(format!("Workspace {number}"));
                self.show_workspace(index);
                self.ui.edit_workspace(&self.spaces.list[index]);
            }
            C::EditWorkspace => {
                let workspace = self.spaces.current();
                self.ui.edit_workspace(workspace);
                self.redraw();
            }
            C::NextWorkspace => {
                let count = self.spaces.list.len();
                self.show_workspace((self.spaces.current + 1) % count);
            }
            C::PreviousWorkspace => {
                let count = self.spaces.list.len();
                self.show_workspace((self.spaces.current + count - 1) % count);
            }
            C::DeleteWorkspace => self.ui.confirm = Some(Confirm::DeleteWorkspace),
            C::PrivateWindow => self.open_private_window(None),
            C::Bookmark => self.toggle_bookmark(),
            C::Bookmarks => self.toggle_drawer(Drawer::Bookmarks),
            C::History => self.toggle_drawer(Drawer::History),
            C::TimeTravel => self.toggle_drawer(Drawer::TimeTravel),
            C::Downloads => self.toggle_drawer(Drawer::Downloads),
            C::Privacy => self.toggle_drawer(Drawer::Privacy),
            C::ToggleBlocking => self.toggle_blocking(),
            C::ToggleMemory => {
                if let Some(host) = self.current_host() {
                    let excluded = self.unremembered.contains(&host);
                    self.set_remembered(&host, excluded);
                }
            }
            C::ClearHour => self.ui.confirm = Some(Confirm::ClearHour),
            C::ClearHistory => self.ui.confirm = Some(Confirm::ClearHistory),
            C::ClearCookies => self.ui.confirm = Some(Confirm::ClearCookies),
            C::Settings => self.toggle_drawer(Drawer::Settings),
            C::Shortcuts => self.toggle_drawer(Drawer::Shortcuts),
            C::ThemeLight => self.change_settings(|s| s.theme = ThemeChoice::Light),
            C::ThemeDark => self.change_settings(|s| s.theme = ThemeChoice::Dark),
            C::ThemeSystem => self.change_settings(|s| s.theme = ThemeChoice::System),
            C::Quit => self.should_quit = true,
        }
        self.redraw();
    }

    /// Carries out something that asked for confirmation first.
    pub fn confirmed(&mut self, confirm: Confirm) {
        match confirm {
            Confirm::DeleteWorkspace => self.delete_workspace(),
            Confirm::ClearHour => self.clear_history(now() - 3600),
            Confirm::ClearHistory => self.clear_history(0),
            Confirm::ClearCookies => self.clear_site_data(),
        }
    }

    /// Opens an empty tab, ready to type in: at the end, or after another tab.
    pub fn new_tab(&mut self, after: Option<TabId>) {
        let tab = self.spaces.new_tab(address::start());
        let id = tab.id;
        let workspace = self.spaces.current_mut();
        workspace.insert(tab, None);
        if let Some(index) = after.and_then(|after| workspace.index(after)) {
            workspace.reorder(id, index + 1);
            if let Some(group) = workspace.tabs[index].group {
                workspace.join_group(id, group);
            }
        }
        self.show_tab(id);
        self.open_palette(Mode::Address);
    }

    pub fn toggle_pinned(&mut self, id: TabId) {
        let workspace = self.spaces.current_mut();
        let Some(pinned) = workspace.tab(id).map(|tab| tab.pinned) else {
            return;
        };
        workspace.set_pinned(id, !pinned);
        self.changed();
    }

    /// Puts a tab in a group of its own and asks what to call that.
    pub fn group_tab(&mut self, id: TabId) {
        let group = self.spaces.new_group();
        self.ui.edit_group(&group);
        self.spaces.current_mut().start_group(id, group);
        self.changed();
    }

    pub fn join_group(&mut self, id: TabId, group: GroupId) {
        self.spaces.current_mut().join_group(id, group);
        self.changed();
    }

    pub fn leave_group(&mut self, id: TabId) {
        self.spaces.current_mut().leave_group(id);
        self.changed();
    }

    pub fn dissolve_group(&mut self, group: GroupId) {
        self.spaces.current_mut().dissolve_group(group);
        self.changed();
    }

    pub fn close_group(&mut self, group: GroupId) {
        self.close_all(|_, tab| tab.group == Some(group));
    }

    pub fn new_tab_in(&mut self, group: GroupId) {
        let workspace = self.spaces.current();
        let last = workspace.members(group).next_back();
        self.new_tab(last.map(|index| workspace.tabs[index].id));
    }

    /// Hides the tabs of a group, or shows them again.
    pub fn toggle_group(&mut self, id: GroupId) {
        let workspace = self.spaces.current();
        let Some(group) = workspace.group(id) else {
            return;
        };
        let collapse = !group.collapsed;
        if collapse && workspace.current().group == Some(id) {
            // The page on screen has to have a tab that can be seen.
            let members = workspace.members(id);
            let (before, after) = (
                &workspace.tabs[..members.start],
                &workspace.tabs[members.end..],
            );
            let open = |tab: &&Tab| !workspace.is_folded(tab);
            let next = after.iter().find(open);
            match next.or_else(|| before.iter().rfind(open)).map(|tab| tab.id) {
                Some(next) => self.show_tab(next),
                None => {
                    self.open_in_new_tab(address::start(), true);
                }
            }
        }
        if let Some(group) = self.spaces.current_mut().group_mut(id) {
            group.collapsed = collapse;
        }
        self.changed();
    }

    pub fn toggle_muted(&mut self, id: TabId) {
        if let Some(tab) = self.spaces.find_mut(id) {
            tab.muted = !tab.muted;
            if let Some(view) = &tab.view {
                view.set_muted(tab.muted);
            }
            self.changed();
        }
    }

    pub fn move_tab(&mut self, id: TabId, to: usize) {
        self.spaces.current_mut().reorder(id, to);
        self.changed();
    }

    /// Closes every other tab of the workspace that is not pinned.
    pub fn close_others(&mut self, id: TabId) {
        self.close_all(|_, tab| tab.id != id);
        self.show_tab(id);
    }

    pub fn close_right(&mut self, id: TabId) {
        let Some(at) = self.spaces.current().index(id) else {
            return;
        };
        self.close_all(|index, _| index > at);
    }

    fn close_all(&mut self, which: impl Fn(usize, &Tab) -> bool) {
        let tabs = self.spaces.current().tabs.iter().enumerate();
        let ids: Vec<TabId> = tabs
            .filter(|(index, tab)| !tab.pinned && which(*index, tab))
            .map(|(_, tab)| tab.id)
            .collect();
        for id in ids {
            self.close_tab(id);
        }
    }

    fn open_palette(&mut self, mode: Mode) {
        let text = match mode {
            Mode::Address if !self.spaces.tab().is_start() => {
                self.spaces.tab().page_url().to_string()
            }
            _ => String::new(),
        };
        self.ui.palette = Some(PaletteState::new(mode, text));
        self.redraw();
    }

    fn toggle_drawer(&mut self, drawer: Drawer) {
        self.ui.drawer = (self.ui.drawer != Some(drawer)).then_some(drawer);
        self.ui.drawer_text.clear();
        self.ui.drawer_focus = true;
        self.redraw();
    }

    /// Stops the page in front, and keeps as much of it as has arrived.
    pub fn stop(&mut self) {
        let tab = self.spaces.tab_mut();
        if !tab.is_loading() {
            return;
        }
        if tab.trail.has_page() {
            if let Some(view) = &tab.view {
                view.stop();
            }
        } else {
            tab.view = None;
            tab.stopped = true;
        }
        tab.load = LoadStatus::Stopped;
        self.changed();
    }

    fn reload(&mut self) {
        let tab = self.spaces.tab_mut();
        if std::mem::take(&mut tab.stopped) {
            return self.changed();
        }
        if let Some(view) = &tab.view {
            self.guard.reset(view.id());
            view.reload();
            tab.load = LoadStatus::Started;
            tab.load_started = Instant::now();
        }
    }

    fn zoom(&mut self, change: impl FnOnce(f32) -> f32) {
        let tab = self.spaces.tab_mut();
        if tab.is_start() {
            return;
        }
        // A PDF can be as wide as the window, which is any size.
        let pdf = tab.pdf.as_ref().filter(|_| tab.shows_pdf());
        let now = pdf.map_or(tab.zoom, |pdf| pdf.zoom());
        // Whole percentages, so that zooming in and out again ends at 100%.
        let mut zoom = (change(now) * 100.0).round() / 100.0;
        if (zoom - 1.0).abs() < 0.03 {
            zoom = 1.0;
        }
        let id = tab.id;
        self.set_zoom(id, zoom);
    }

    pub fn set_zoom(&mut self, id: TabId, zoom: f32) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        tab.zoom = zoom.clamp(0.3, 5.0);
        if let Some(view) = &tab.view {
            view.set_zoom(tab.zoom);
        }
        if let Some(pdf) = &mut tab.pdf {
            pdf.fit = false;
        }
        self.save_soon();
        self.redraw();
    }

    pub fn toggle_branch(&mut self, id: TabId) {
        let workspace = self.spaces.current_mut();
        if workspace.descendants(id) > 0
            && let Some(tab) = workspace.tab_mut(id)
        {
            tab.collapsed = !tab.collapsed;
            self.save_soon();
        }
    }

    pub fn close_branch(&mut self, id: TabId) {
        let Some((space, _)) = self.spaces.find(id) else {
            return;
        };
        let workspace = &self.spaces.list[space];
        let Some(index) = workspace.index(id) else {
            return;
        };
        let count = workspace.descendants(id) + 1;
        let ids: Vec<TabId> = workspace.tabs[index..index + count]
            .iter()
            .map(|tab| tab.id)
            .collect();
        // Children first, so that none of them moves up in between.
        for id in ids.into_iter().rev() {
            self.close_tab(id);
        }
    }

    /// Opens an address below the tab it came from, without going there.
    pub fn open_child(&mut self, url: Url, parent: TabId) -> TabId {
        let mut tab = self.spaces.new_tab(url);
        tab.opened_from = self
            .spaces
            .find(parent)
            .map(|(_, parent)| parent.page_url().clone());
        let id = tab.id;
        self.spaces.current_mut().insert(tab, Some(parent));
        self.changed();
        id
    }

    /// The page starts again there, because it gets other cookies.
    pub fn move_to_workspace(&mut self, id: TabId, target: usize) {
        let Some((from, _)) = self.spaces.find(id) else {
            return;
        };
        let replacement = self.spaces.new_tab(address::start());
        let Some(mut tab) = self.spaces.list[from].remove(id, || replacement) else {
            return;
        };
        self.prompts.retain(|prompt| prompt.tab != id);
        tab.url = tab.page_url().clone();
        tab.reading = None;
        tab.view = None;
        tab.stopped = false;
        tab.trail.fold();
        self.spaces.list[target].insert(tab, None);
        let name = self.spaces.list[target].name.clone();
        self.toast(format!("Moved to {name}"));
        self.changed();
    }

    pub fn split_with(&mut self, id: TabId) {
        if self.spaces.current().is_shown(id) {
            self.show_tab(id);
        } else if self.spaces.current_mut().split(id) {
            self.changed();
        } else {
            self.toast("Split view has room for four pages.");
        }
    }

    pub fn open_private_window(&mut self, page: Option<&Url>) {
        // A process of its own shares no memory and no files with this one.
        let result = std::env::current_exe().and_then(|program| {
            std::process::Command::new(program)
                .arg("--private")
                .args(page.map(Url::as_str))
                .spawn()
        });
        if let Err(error) = result {
            self.toast(format!("Could not open a private window: {error}"));
        }
    }

    fn delete_workspace(&mut self) {
        if self.spaces.list.len() < 2 {
            self.toast("The last workspace cannot be deleted.");
            return;
        }
        let index = self.spaces.current;
        self.close_pages(index);
        let storage = self.storage_of(index);
        let removed = self.spaces.list.remove(index);
        self.spaces.current = index.min(self.spaces.list.len() - 1);
        self.prompts
            .retain(|prompt| removed.tab(prompt.tab).is_none());
        self.closed.retain(|closed| closed.workspace != removed.id);
        self.ui.workspace_editor = None;
        // Saved right away: after a crash, the workspace must not come back
        // pointing at a directory that is gone.
        self.save_session();
        report(
            "forget permissions",
            self.store.forget_permissions(&removed.storage),
        );
        self.toast(match self.delete_storage(&storage, &removed.storage) {
            Ok(()) => format!("Deleted {} and its site data", removed.name),
            Err(error) => format!(
                "Deleted {}. Some of its site data is still in use and goes at the next start ({error})",
                removed.name
            ),
        });
        self.apply_theme();
        self.changed();
    }

    /// Ends every page of a workspace, so that nothing uses its storage. The
    /// tabs stay and load again when they are shown.
    fn close_pages(&mut self, space: usize) {
        let workspace = &mut self.spaces.list[space];
        self.prompts
            .retain(|prompt| workspace.tab(prompt.tab).is_none());
        for tab in &mut workspace.tabs {
            let Some(view) = tab.view.take() else {
                continue;
            };
            self.guard.reset(view.id());
            tab.url = tab.page_url().clone();
            tab.reading = None;
            tab.fullscreen = false;
            tab.trail.fold();
            tab.load = LoadStatus::Complete;
        }
    }

    /// Deletes the directory called `name`. It is noted down until that has
    /// worked, so that a crash half way through cannot leave it behind.
    fn delete_storage(&self, storage: &Storage, name: &str) -> std::io::Result<()> {
        let due = self.store.setting(STORAGE_TO_DELETE).ok().flatten();
        let due = due.unwrap_or_default();
        let noted = format!("{due}\n{name}");
        report(
            "write settings",
            self.store.set_setting(STORAGE_TO_DELETE, noted.trim()),
        );
        self.engine.delete_storage(storage)?;
        report(
            "write settings",
            self.store.set_setting(STORAGE_TO_DELETE, &due),
        );
        Ok(())
    }

    /// Deletes what an earlier run could not. Call before any page starts.
    fn finish_deleting_storage(&self) {
        let Some(profile) = &self.profile else { return };
        let Some(due) = report("read settings", self.store.setting(STORAGE_TO_DELETE)).flatten()
        else {
            return;
        };
        for name in self.spaces.unused_storage(&due) {
            let storage = Storage::Directory(profile.storage(name));
            if let Err(error) = self.engine.delete_storage(&storage) {
                eprintln!("comet-zero: could not delete the site data in {name}: {error}");
            }
        }
        // Cleared even if something is left: a new workspace may get the name.
        report(
            "write settings",
            self.store.set_setting(STORAGE_TO_DELETE, ""),
        );
    }

    /// Deletes everything sites have kept in this workspace. Cookies alone would
    /// not do: many sites keep their sign-in in local storage.
    fn clear_site_data(&mut self) {
        let space = self.spaces.current;
        self.close_pages(space);
        let result = self.engine.delete_storage(&self.storage_of(space));
        self.toast(match result {
            Ok(()) => "Cleared. Sites in this workspace have signed you out.".to_owned(),
            Err(error) => format!("Could not clear all site data: {error}"),
        });
        self.changed();
    }

    // ---- History, bookmarks and memory ----

    /// The site of the current page, if it is on the web.
    pub fn current_host(&self) -> Option<String> {
        let url = self.spaces.tab().page_url();
        matches!(url.scheme(), "http" | "https")
            .then(|| url.host_str().map(str::to_owned))
            .flatten()
    }

    pub fn is_bookmarked(&self, url: &Url) -> bool {
        self.bookmarks
            .iter()
            .any(|bookmark| bookmark.url == url.as_str())
    }

    fn toggle_bookmark(&mut self) {
        let tab = self.spaces.tab();
        if tab.is_start() {
            return;
        }
        let (url, title) = (tab.page_url().clone(), tab.label());
        if self.is_bookmarked(&url) {
            self.remove_bookmark(url.as_str());
            self.toast("Bookmark removed");
        } else {
            report(
                "save the bookmark",
                self.store.add_bookmark(url.as_str(), &title, now()),
            );
            self.toast("Bookmarked");
        }
        self.bookmarks = report("read bookmarks", self.store.bookmarks()).unwrap_or_default();
        self.sync();
    }

    pub fn remove_bookmark(&mut self, url: &str) {
        report("remove the bookmark", self.store.remove_bookmark(url));
        self.bookmarks.retain(|bookmark| bookmark.url != url);
        // The bookmarks bar goes when it is empty.
        self.sync();
    }

    pub fn forget_page(&mut self, url: &str) {
        report("forget the page", self.store.forget_page(url));
        self.history.retain(|entry| entry.url != url);
        self.lists_changed();
    }

    fn clear_history(&mut self, since: i64) {
        report("clear history", self.store.forget_since(since));
        self.history.retain(|entry| entry.last_visit < since);
        self.closed.clear();
        self.lists_changed();
        self.toast("Forgotten: visited pages, their text and closed tabs");
    }

    pub fn set_remembered(&mut self, host: &str, remembered: bool) {
        report(
            "save the exception",
            self.store
                .set_site(SiteList::Unremembered, host, !remembered),
        );
        if remembered {
            self.unremembered.remove(host);
            self.toast(format!("Time travel remembers {host} again"));
        } else {
            self.unremembered.insert(host.to_owned());
            report("forget the site", self.store.forget_site_pages(host));
            self.toast(format!("Forgot the text of {host}, and will not keep it"));
        }
        self.lists_changed();
    }

    pub fn save_exception(&mut self, list: SiteList, host: &str, listed: bool) {
        report(
            "save the exception",
            self.store.set_site(list, host, listed),
        );
    }

    pub fn forget_download(&mut self, id: i64) {
        report("forget the download", self.store.forget_download(id));
        self.saved_downloads.retain(|saved| saved.id != id);
    }

    pub fn forget_all_text(&mut self) {
        report("clear time travel", self.store.forget_all_pages());
        self.lists_changed();
        self.toast("Time travel is empty");
    }

    fn toggle_blocking(&mut self) {
        let Some(host) = self.current_host() else {
            return;
        };
        let turn_off = self.guard.is_on_for(&host);
        if turn_off {
            self.guard.off_for.borrow_mut().insert(host.clone());
        } else {
            self.guard.off_for.borrow_mut().remove(&host);
        }
        report(
            "save the exception",
            self.store.set_site(SiteList::Unblocked, &host, turn_off),
        );
        self.toast(format!(
            "Blocking is {} for {host}",
            if turn_off { "off" } else { "on" }
        ));
        self.reload();
    }

    // ---- Reader ----

    fn toggle_reader(&mut self) {
        let tab = self.spaces.tab_mut();
        let Some(view) = &tab.view else { return };
        match tab.reading.clone() {
            // The page itself is one step back in the engine's history.
            Some(_) if matches!(tab.trail.clone().back(&tab.url), Some(Step::Engine(_))) => {
                view.go(-1);
            }
            Some(page) => view.load(page),
            None => view.evaluate(scripts::ARTICLE, "article"),
        }
    }

    fn show_article(&mut self, id: TabId, json: &str) {
        let article = serde_json::from_str::<Option<Article>>(json).ok().flatten();
        let Some(article) = article.filter(|article| !article.is_empty()) else {
            self.toast("There is no article to read on this page.");
            return;
        };
        let html = article.html(self.is_dark(), self.palette.accent);
        if let Some(tab) = self.spaces.find_mut(id)
            && let Some(view) = &tab.view
        {
            view.load_document(reader::address(&tab.url), html);
        }
    }

    /// Shows the source of the current page in a tab of its own.
    /// The address that shows the source of the page in a tab, if it has one.
    pub fn source_of(tab: &Tab) -> Option<Url> {
        let is_text = !tab.shows_pdf();
        is_text.then(|| source::address(tab.page_url())).flatten()
    }

    fn view_source(&mut self) {
        let tab = self.spaces.tab();
        let parent = tab.id;
        match Self::source_of(tab) {
            Some(url) => {
                let id = self.open_child(url, parent);
                self.show_tab(id);
            }
            None => self.toast("There is no source to show here."),
        }
    }

    /// Fetches the page again, because the engine does not keep its text.
    fn write_source(&mut self, space: usize, view: ViewId, url: Url) {
        let Some(page) = source::page(&url) else {
            return;
        };
        let cookies = self
            .engine
            .cookies_for(&self.storage_of(space), &page, None);
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        let started = std::thread::Builder::new()
            .name("view-source".into())
            .spawn(move || {
                let html = source::show(&page, cookies.as_deref());
                let _ = sender.send(Answer::Source(view, url, html));
                wake();
            });
        if let Err(error) = started {
            self.toast(format!("Could not fetch the page: {error}"));
        }
    }

    // ---- Sleep ----

    /// Asks pages whether they could sleep without losing anything.
    fn request_sleep(&mut self, ids: Vec<TabId>, asked: bool) {
        for id in ids {
            let shown = self.spaces.current().is_shown(id);
            if let Some(tab) = self.spaces.find_mut(id)
                && !shown
                && let Some(view) = &tab.view
            {
                self.drowsy.insert(id, asked);
                view.evaluate(scripts::STATE, "state");
            }
        }
    }

    pub fn sleep_tab(&mut self, id: TabId) {
        self.request_sleep(vec![id], true);
    }

    fn fall_asleep(&mut self, id: TabId, scroll: f32) {
        if self.spaces.current().is_shown(id) {
            return;
        }
        let ready_at = Instant::now() + MEMORY_DELAY;
        match &mut self.measuring {
            Some(measurement) => {
                measurement.tabs.push(id);
                measurement.ready_at = ready_at;
            }
            None => {
                self.measuring = self.engine.page_memory().map(|before| Measurement {
                    before,
                    tabs: vec![id],
                    ready_at,
                });
            }
        }
        if let Some(tab) = self.spaces.find_mut(id)
            && let Some(view) = tab.view.take()
        {
            self.guard.reset(view.id());
            tab.url = tab.page_url().clone();
            tab.reading = None;
            tab.trail.fold();
            tab.scroll = match tab.pdf.take() {
                Some(pdf) => pdf.position() as f32,
                None => scroll,
            };
            tab.load = LoadStatus::Complete;
        }
        self.save_soon();
        self.redraw();
    }

    fn finish_measurement(&mut self, measurement: Measurement) {
        let after = self.engine.page_memory().unwrap_or(measurement.before);
        let asleep: Vec<TabId> = measurement
            .tabs
            .into_iter()
            .filter(|id| {
                self.spaces
                    .find(*id)
                    .is_some_and(|(_, tab)| tab.is_asleep())
            })
            .collect();
        let each = measurement.before.saturating_sub(after) / asleep.len().max(1) as u64;
        for id in asleep {
            if let Some(tab) = self.spaces.find_mut(id) {
                tab.saved_memory = each;
            }
        }
        self.redraw();
    }

    /// Memory given back by the tabs that are asleep now.
    pub fn saved_memory(&self) -> u64 {
        self.spaces.all_tabs().map(|tab| tab.saved_memory).sum()
    }

    // ---- Time ----

    /// Does everything that is due and returns when to call this next.
    pub fn tick(&mut self) -> Instant {
        let time = Instant::now();
        if self.save_at.is_some_and(|at| at <= time) {
            self.save_session();
        }
        if self.cookies_at <= time {
            self.cookies_at = time + COOKIE_INTERVAL;
            if !self.is_private() {
                self.engine.save_cookies();
            }
        }
        let due: Vec<TabId> = self
            .read_text_at
            .extract_if(.., |(_, at)| *at <= time)
            .map(|(id, _)| id)
            .collect();
        for id in due {
            if let Some((_, tab)) = self.spaces.find(id)
                && let Some(view) = &tab.view
            {
                view.evaluate(scripts::TEXT, "text");
            }
        }
        if self.sleep_check_at <= time {
            self.sleep_check_at = time + SLEEP_CHECK;
            self.sleep_idle_tabs(time);
        }
        if self.lists_at <= time {
            self.lists_at = time + LISTS_CHECK;
            let age = self.lists.checked.map(|checked| now() - checked);
            // A clock that was set back must not stop the updates.
            let due = age.is_none_or(|age| !(0..LISTS_AGE).contains(&age));
            if due && self.settings.update_lists && !self.is_private() {
                self.update_lists();
            }
        }
        if self.measuring.as_ref().is_some_and(|m| m.ready_at <= time)
            && let Some(measurement) = self.measuring.take()
        {
            self.finish_measurement(measurement);
        }
        let toasts = self.toasts.len();
        self.toasts.retain(|toast| toast.until > time);
        if self.toasts.len() != toasts {
            self.redraw();
        }
        self.receive_answers();
        self.next_deadline()
    }

    fn next_deadline(&self) -> Instant {
        [self.cookies_at, self.sleep_check_at, self.lists_at]
            .into_iter()
            .chain(self.save_at)
            .chain(self.read_text_at.iter().map(|(_, at)| *at))
            .chain(self.measuring.as_ref().map(|m| m.ready_at))
            .chain(self.toasts.iter().map(|toast| toast.until))
            .chain(
                self.spaces
                    .all_tabs()
                    .filter_map(|tab| tab.pdf.as_ref()?.deadline()),
            )
            .min()
            .expect("the list starts with three deadlines")
    }

    /// Runs `work` on another thread and deals with its answer in `tick`.
    fn ask(&self, name: &str, work: impl FnOnce() -> Answer + Send + 'static) {
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        let started = std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                let _ = sender.send(work());
                wake();
            });
        if let Err(error) = started {
            eprintln!("comet-zero: could not start a thread for {name}: {error}");
        }
    }

    pub fn update_lists(&mut self) {
        let Some(cache) = self.profile.as_ref().map(|profile| profile.cache.clone()) else {
            return;
        };
        if self.lists.fetching {
            return;
        }
        self.lists.fetching = true;
        self.lists.problem = None;
        self.ask("filter-lists", move || {
            Answer::Lists(blocking::fetch_lists(&cache).map(|shield| shield.map(Box::new)))
        });
        self.redraw();
    }

    fn lists_fetched(&mut self, result: Result<Option<Box<Shield>>, String>) {
        self.lists.fetching = false;
        match result {
            Ok(shield) => {
                if let Some(shield) = shield {
                    self.guard.replace(*shield);
                }
                let time = now();
                self.lists.checked = Some(time);
                report(
                    "write settings",
                    self.store.set_setting("lists-checked", &time.to_string()),
                );
            }
            Err(problem) => {
                log::warn!("could not update the filter lists: {problem}");
                self.lists.problem = Some(problem);
            }
        }
    }

    /// Looks up whether links in other programs open here.
    pub fn check_default_browser(&self) {
        self.ask("default-browser", || {
            Answer::DefaultBrowser(system::default_browser())
        });
    }

    pub fn become_default_browser(&self) {
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        system::become_default(move || {
            let _ = sender.send(Answer::DefaultBrowser(system::default_browser()));
            wake();
        });
    }

    fn sleep_idle_tabs(&mut self, time: Instant) {
        if self.settings.sleep_after == 0 {
            return;
        }
        let limit = Duration::from_secs(u64::from(self.settings.sleep_after) * 60);
        let idle = self
            .spaces
            .all_tabs()
            .filter(|tab| tab.view.is_some() && !tab.is_loading() && !tab.is_sounding())
            .filter(|tab| time.duration_since(tab.last_used) > limit)
            .map(|tab| tab.id)
            .collect();
        self.request_sleep(idle, false);
    }

    /// Picks up what other threads have finished.
    pub fn receive_answers(&mut self) {
        while let Ok(answer) = self.answers.1.try_recv() {
            match answer {
                Answer::History(entries) => {
                    self.history.merge(HistoryIndex::new(entries));
                    self.lists_changed();
                }
                Answer::ReducedMotion(reduced) => {
                    self.system_reduced_motion = reduced;
                    self.apply_theme();
                }
                Answer::SystemTheme(dark) => self.set_system_theme(dark),
                Answer::Lists(result) => self.lists_fetched(result),
                Answer::DefaultBrowser(answer) => self.default_browser = Some(answer),
                Answer::Files(id, paths) => {
                    if let Some(reply) = self.file_replies.remove(&id) {
                        reply(paths);
                    }
                }
                Answer::SaveAt(path, url, contents) => {
                    match self.downloads.start_at(path, url, contents) {
                        Ok(name) => self.toast(saving(&name)),
                        Err(error) => self.toast(format!("Could not save the page: {error}")),
                    }
                }
                Answer::Source(view, url, html) => {
                    let mut views = self.spaces.all_tabs().filter_map(|tab| tab.view.as_ref());
                    if let Some(view) = views.find(|other| other.id() == view) {
                        view.serve_source(&url, html);
                    }
                }
            }
            self.redraw();
        }
        for id in self.downloads.collect_finished() {
            self.download_finished(id);
        }
        self.hear_from_pdfs();
    }

    fn download_finished(&mut self, id: u64) {
        let Some(transfer) = self.downloads.transfers.iter().find(|t| t.id == id) else {
            return;
        };
        let name = transfer.name();
        let started = saving(&name);
        self.toasts.retain(|toast| toast.text != started);
        match transfer.outcome.clone() {
            Some(Ok(bytes)) => {
                let (url, path) = (transfer.url.clone(), transfer.path.display().to_string());
                if let Some(saved) = report(
                    "record the download",
                    self.store.add_download(url.as_str(), &path, bytes, now()),
                ) {
                    self.saved_downloads.insert(0, saved);
                }
                self.downloads.transfers.retain(|t| t.id != id);
                self.toast(format!("Saved {name}"));
            }
            Some(Err(reason)) if reason == "Cancelled" => {
                self.downloads.transfers.retain(|t| t.id != id);
            }
            Some(Err(reason)) => self.toast(format!("Could not save {name}: {reason}")),
            None => {}
        }
        self.redraw();
    }

    pub fn start_download(&mut self, download: &Download, space: usize) {
        let cookies = self.engine.cookies_for(
            &self.storage_of(space),
            &download.url,
            download.page.as_ref(),
        );
        match self.downloads.start(download, cookies) {
            Ok(name) => self.toast(saving(&name)),
            Err(error) => self.toast(format!("Could not save the file: {error}")),
        }
    }

    /// The page that saving is about: the one behind an article or a source.
    fn page_to_save(tab: &Tab) -> Option<Url> {
        let url = tab.page_url();
        let page = source::page(url).unwrap_or_else(|| url.clone());
        matches!(page.scheme(), "http" | "https" | "file").then_some(page)
    }

    pub fn can_save(tab: &Tab) -> bool {
        tab.view.is_some() && Self::page_to_save(tab).is_some()
    }

    fn save_page(&mut self) {
        let tab = self.spaces.tab();
        match &tab.view {
            Some(_) if tab.shows_pdf() => self.ask_where_to_save(tab.id, "application/pdf"),
            // What it is decides what the file is called.
            Some(view) if Self::can_save(tab) => view.evaluate("document.contentType", "kind"),
            _ => self.toast("There is no page to save here."),
        }
    }

    fn ask_where_to_save(&mut self, id: TabId, kind: &str) {
        let Some((space, tab)) = self.spaces.find(id) else {
            return;
        };
        let Some(url) = Self::page_to_save(tab) else {
            return;
        };
        let pdf = tab.pdf.as_ref().filter(|_| tab.shows_pdf());
        let name = if let Some(pdf) = pdf {
            pdf.name.clone()
        } else if kind.contains("html") {
            downloads::page_name(&tab.title, &url)
        } else {
            downloads::file_name(None, None, &url)
        };
        let contents = match (pdf.and_then(|pdf| pdf.bytes.clone()), url.to_file_path()) {
            (Some(bytes), _) => Contents::Bytes(bytes),
            (_, Ok(path)) if url.scheme() == "file" => Contents::File(path),
            _ => Contents::Web(self.engine.cookies_for(&self.storage_of(space), &url, None)),
        };
        let directory = self.downloads.directory().to_owned();
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        self.show_dialog(move || {
            let dialog = rfd::FileDialog::new()
                .set_directory(directory)
                .set_file_name(name);
            if let Some(path) = dialog.save_file() {
                let _ = sender.send(Answer::SaveAt(path, url, contents));
                wake();
            }
        });
    }

    /// Saves what a page or a link has led to, as it arrives.
    fn save_arriving(&mut self, file: Arriving) {
        let Arriving {
            download,
            length,
            body,
        } = file;
        let name = downloads::file_name(
            download.disposition.as_deref(),
            download.name.as_deref(),
            &download.url,
        );
        // An address that only this page knew says nothing in the list.
        let url = match download.url.scheme() {
            "blob" | "data" => download.page.unwrap_or(download.url),
            _ => download.url,
        };
        let contents = Contents::Arriving(body, length);
        match self.downloads.start_named(&name, url, contents) {
            Ok(name) => self.toast(saving(&name)),
            Err(error) => self.toast(format!("Could not save the file: {error}")),
        }
    }

    // ---- The engine ----

    pub fn run_engine(&mut self) {
        self.engine.pump();
        for (view, event) in self.engine.drain_events() {
            self.handle_engine_event(view, event);
        }
    }

    fn handle_engine_event(&mut self, view: ViewId, event: ViewEvent) {
        let Some((space, id)) = self.spaces.by_view(view) else {
            return;
        };
        let is_current = self.spaces.tab().id == id;
        let is_shown = space == self.spaces.current && self.spaces.current().is_shown(id);
        match event {
            ViewEvent::FrameReady => {
                self.new_frames.insert(view);
                if is_shown {
                    self.redraw();
                }
            }
            ViewEvent::UrlChanged(url) => self.url_changed(id, url),
            ViewEvent::TitleChanged(title) => self.title_changed(id, title.unwrap_or_default()),
            ViewEvent::LoadStatusChanged(status) => self.load_changed(id, status),
            ViewEvent::HistoryChanged { entries, current } => {
                if let Some(tab) = self.spaces.find_mut(id) {
                    tab.trail.engine_moved(entries, current);
                }
                self.save_soon();
                self.redraw();
            }
            ViewEvent::IconChanged(icon) => {
                if let Some(icon) = icon
                    && let Some((_, tab)) = self.spaces.find(id)
                    && let Some(host) = tab.page_url().host_str()
                {
                    let host = host.to_owned();
                    self.remember_icon(&host, icon);
                }
            }
            ViewEvent::StatusChanged(status) => {
                if is_current {
                    self.status = status.filter(|text| !text.trim().is_empty());
                    self.redraw();
                }
            }
            ViewEvent::CursorChanged(cursor) => {
                self.ui.page_cursor = cursor;
                self.redraw();
            }
            ViewEvent::FullscreenChanged(fullscreen) => {
                if let Some(tab) = self.spaces.find_mut(id) {
                    tab.fullscreen = fullscreen;
                }
                self.window.set_fullscreen(
                    fullscreen.then_some(winit::window::Fullscreen::Borderless(None)),
                );
                self.sync();
            }
            ViewEvent::SoundChanged(sounding) => {
                if let Some(tab) = self.spaces.find_mut(id) {
                    tab.sounding = sounding;
                    // It was in use for as long as it could be heard.
                    tab.last_used = Instant::now();
                }
                self.redraw();
            }
            ViewEvent::Crashed(reason) => {
                eprintln!("comet-zero: a page crashed: {reason}");
                if let Some(tab) = self.spaces.find_mut(id) {
                    tab.load = LoadStatus::Stopped;
                    tab.sounding = false;
                }
                self.toast("The page crashed. Reload it to try again.");
            }
            ViewEvent::SourceWanted(url) => self.write_source(space, view, url),
            ViewEvent::Opened(view) => self.page_opened_tab(space, id, view),
            ViewEvent::PopupBlocked => self.toast("Blocked a pop-up"),
            ViewEvent::Prompt(prompt, question) => self.asked(space, id, prompt, question),
            ViewEvent::PromptWithdrawn(prompt) => {
                self.prompts.retain(|pending| pending.id != prompt);
                self.redraw();
            }
            ViewEvent::Download(download) => {
                self.save_arriving(download);
                self.after_download_link(space, id);
            }
            ViewEvent::Pdf(file) => self.pdf_received(id, file),
            ViewEvent::ExternalLink(url) => {
                self.prompts.push(Pending {
                    id: PromptId(u64::MAX),
                    tab: id,
                    question: Question::OpenElsewhere(url),
                    draft: Draft::default(),
                    born: Instant::now(),
                });
                self.redraw();
            }
            ViewEvent::Notification { title, body } => {
                let site = self
                    .spaces
                    .find(id)
                    .map(|(_, tab)| address::site(tab.page_url()));
                let text = [site.unwrap_or_default(), title, body]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" — ");
                self.toast(text);
            }
            ViewEvent::Evaluated { tag, result } => match result {
                Ok(answer) => self.script_answered(id, tag, &answer),
                Err(error) => {
                    log::warn!("the {tag} script failed: {error}");
                    // A page that cannot answer has nothing to lose either, but
                    // only a person may decide to take that chance.
                    if tag == "state" && self.drowsy.remove(&id) == Some(true) {
                        self.fall_asleep(id, 0.0);
                    }
                }
            },
        }
    }

    fn url_changed(&mut self, id: TabId, url: Url) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        tab.reading = (url.scheme() == "comet")
            .then(|| {
                let (_, page) = url.query_pairs().next()?;
                Url::parse(&page).ok()
            })
            .flatten();
        let was_pdf = tab.shows_pdf();
        let moved = tab.url != url;
        tab.url = url;
        if was_pdf && !tab.shows_pdf() {
            tab.leave_pdf();
        }
        if let Some(pdf) = tab.pdf.as_mut().filter(|_| was_pdf && moved) {
            pdf.follow_fragment(&tab.url);
        }
        // The engine kept only the empty page, so the file has to come again.
        if !tab.shows_pdf()
            && let Some(position) = tab.forget_pdf()
            && let Some(view) = &tab.view
        {
            tab.scroll = position as f32;
            tab.restore_scroll = true;
            view.reload();
        }
        // Pages also change their address without loading anything.
        if !tab.is_loading() {
            self.record_visit(id);
        }
        self.save_soon();
        self.update_window_title();
        self.redraw();
    }

    fn title_changed(&mut self, id: TabId, title: String) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        // The empty page under a PDF has no title.
        if title.is_empty() && tab.shows_pdf() {
            return;
        }
        tab.title = title;
        if tab.reading.is_none() && tab.recorded.as_ref() == Some(&tab.url) {
            let (url, title) = (tab.url.to_string(), tab.title.clone());
            report("save the title", self.store.set_title(&url, &title));
            self.history.update(&url, Some(&title), None);
        }
        self.save_soon();
        self.update_window_title();
        self.redraw();
    }

    fn load_changed(&mut self, id: TabId, status: LoadStatus) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        if status == LoadStatus::Started && tab.load != LoadStatus::Started {
            tab.load_started = Instant::now();
        }
        // A page that was stopped still reports what it had begun.
        if tab.load != LoadStatus::Stopped || status == LoadStatus::Started {
            tab.load = status;
        }
        let is_reader = tab.reading.is_some();
        match status {
            // The page before it is still on screen.
            LoadStatus::Started => {}
            LoadStatus::HeadParsed => {
                tab.readable = false;
                // A PDF comes before its page. If the page is a new one, the address
                // has led to something else this time.
                if let Some(pdf) = &mut tab.pdf
                    && pdf.is_at(&tab.url)
                    && std::mem::replace(&mut pdf.has_page, true)
                {
                    tab.pdf = None;
                }
                self.record_visit(id);
                if !is_reader {
                    self.hide_leftovers(id, &[], &[]);
                }
            }
            LoadStatus::Complete => {
                self.record_visit(id);
                self.page_loaded(id);
            }
            LoadStatus::Stopped => {}
        }
        self.redraw();
    }

    fn page_loaded(&mut self, id: TabId) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        let Some(view) = &tab.view else { return };
        if std::mem::take(&mut tab.restore_scroll) {
            view.evaluate(&scripts::scroll_to(tab.scroll), "scroll");
        }
        if tab.reading.is_none() && !tab.is_start() {
            view.evaluate(scripts::NAMES, "names");
            self.read_text_at.retain(|(tab, _)| *tab != id);
            self.read_text_at.push((id, Instant::now() + TEXT_DELAY));
        }
        if self.ui.find.is_some() && self.spaces.tab().id == id {
            self.ui.find = None;
        }
    }

    fn record_visit(&mut self, id: TabId) {
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        let worth_keeping = matches!(tab.url.scheme(), "http" | "https" | "file");
        if !worth_keeping || tab.recorded.as_ref() == Some(&tab.url) {
            return;
        }
        tab.recorded = Some(tab.url.clone());
        let (url, title) = (tab.url.to_string(), tab.title.clone());
        let time = now();
        report("save history", self.store.record_visit(&url, time));
        report("save history", self.store.set_title(&url, &title));
        self.history.update(&url, Some(&title), Some(time));
        self.lists_changed();
    }

    /// A page opened a tab with a link or a script.
    fn page_opened_tab(&mut self, space: usize, opener: TabId, view: Box<dyn WebView>) {
        view.set_color_scheme(color_scheme(self.is_dark()));
        let blank = Url::parse("about:blank").expect("a valid constant");
        let mut tab = self.spaces.new_tab(blank);
        tab.view = Some(view);
        tab.load = LoadStatus::Started;
        tab.told.visible = true;
        let id = tab.id;
        self.spaces.list[space].insert(tab, Some(opener));
        let in_background = std::mem::take(&mut self.ui.open_in_background);
        if space == self.spaces.current && !in_background {
            self.show_tab(id);
        } else {
            self.changed();
        }
    }

    /// Following a link to a file loads no page, so there is nothing to wait
    /// for, and a tab that was opened just for it is no use.
    fn after_download_link(&mut self, space: usize, id: TabId) {
        let workspace = &mut self.spaces.list[space];
        let is_empty = workspace
            .tab(id)
            .is_some_and(|tab| tab.recorded.is_none() && !tab.trail.can_go_back());
        if is_empty && workspace.tabs.len() > 1 {
            let opener = workspace.tab(id).and_then(|tab| tab.parent);
            self.close_tab(id);
            self.closed.pop();
            if let Some(opener) = opener {
                self.show_tab(opener);
            }
        } else if let Some(tab) = workspace.tab_mut(id) {
            tab.load = LoadStatus::Complete;
        }
        self.redraw();
    }

    fn script_answered(&mut self, id: TabId, tag: &'static str, answer: &str) {
        match tag {
            "text" => self.remember_text(id, answer),
            "article" => self.show_article(id, answer),
            "selection" => {
                let menu = self.prompts.iter_mut().find(|pending| {
                    pending.tab == id
                        && matches!(pending.question, Question::Page(Prompt::Menu { .. }))
                });
                if let Some(menu) = menu {
                    menu.draft.text = answer.to_owned();
                    self.redraw();
                }
            }
            "kind" => self.ask_where_to_save(id, answer),
            "names" => {
                if let Ok(names) = serde_json::from_str::<scripts::PageNames>(answer) {
                    self.hide_leftovers(id, &names.classes, &names.ids);
                }
            }
            "find" => {
                if let (Ok(found), Some(find)) = (serde_json::from_str(answer), &mut self.ui.find) {
                    find.found = Some(found);
                    self.redraw();
                }
            }
            "state" => {
                let asked = self.drowsy.remove(&id);
                let state = serde_json::from_str::<scripts::PageState>(answer);
                match (asked, state) {
                    (Some(_), Ok(state)) if !state.unsaved => self.fall_asleep(id, state.scroll),
                    (Some(true), Ok(_)) => {
                        self.toast("Kept a tab awake: it has text you have not sent.");
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }

    fn remember_text(&mut self, id: TabId, answer: &str) {
        let Ok(page) = serde_json::from_str::<scripts::PageText>(answer) else {
            return;
        };
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        if page.url != tab.url.as_str() {
            return;
        }
        tab.readable = page.article;
        let on_the_web = matches!(tab.url.scheme(), "http" | "https");
        let excluded = tab
            .url
            .host_str()
            .is_none_or(|host| self.unremembered.contains(host));
        if self.settings.time_travel
            && !self.profile.is_none()
            && on_the_web
            && !excluded
            && page.text.len() > 40
        {
            let (url, title) = (tab.url.to_string(), tab.title.clone());
            report(
                "remember the page",
                self.store.remember_page(&url, &title, &page.text, now()),
            );
        }
        self.redraw();
    }

    fn hide_leftovers(&mut self, id: TabId, classes: &[String], ids: &[String]) {
        let Some((_, tab)) = self.spaces.find(id) else {
            return;
        };
        let Some(view) = &tab.view else { return };
        let host = tab.url.host_str().unwrap_or_default();
        if !matches!(tab.url.scheme(), "http" | "https") || !self.guard.is_on_for(host) {
            return;
        }
        let css = self.guard.hiding_css(tab.url.as_str(), classes, ids);
        if !css.is_empty() {
            view.evaluate(&scripts::hide(&css), "hide");
        }
    }

    // ---- PDFs ----

    fn pdf_received(&mut self, id: TabId, file: Arriving) {
        let wake = self.wake.clone();
        let Some(tab) = self.spaces.find_mut(id) else {
            return;
        };
        let mut pdf = Box::new(Pdf::new(file, wake));
        if tab.pdf.as_ref().is_some_and(|old| old.is_at(&pdf.file.url)) {
            pdf.go_to(tab.pdf.take().map_or(0.0, |old| old.position()));
        } else if std::mem::take(&mut tab.restore_scroll) {
            pdf.go_to(f64::from(tab.scroll));
        }
        tab.leave_pdf();
        tab.remember_pdf(&pdf.file.url, 0.0);
        tab.pdf = Some(pdf);
        self.redraw();
    }

    fn hear_from_pdfs(&mut self) {
        let current = self.spaces.tab().id;
        let mut titles = Vec::new();
        let mut changed = false;
        for tab in self.spaces.list.iter_mut().flat_map(|w| &mut w.tabs) {
            let shown = tab.shows_pdf();
            let Some(pdf) = &mut tab.pdf else { continue };
            changed |= pdf.poll();
            if shown && let Some(title) = pdf.new_title.take() {
                titles.push((tab.id, title));
            }
            if shown
                && tab.id == current
                && let Some(find) = &mut self.ui.find
            {
                find.found = pdf.matches();
            }
        }
        for (id, title) in titles {
            self.title_changed(id, title);
        }
        if changed {
            self.redraw();
        }
    }

    pub fn save_pdf(&mut self, id: TabId) {
        let Some((space, tab)) = self.spaces.find(id) else {
            return;
        };
        let Some(pdf) = &tab.pdf else { return };
        let Some(bytes) = pdf.bytes.clone() else {
            // It was too large to be shown, or did not arrive.
            let file = pdf.file.clone();
            return self.start_download(&file, space);
        };
        let (name, url) = (pdf.name.clone(), pdf.file.url.clone());
        match self
            .downloads
            .start_named(&name, url, Contents::Bytes(bytes))
        {
            Ok(name) => self.toast(saving(&name)),
            Err(error) => self.toast(format!("Could not save the file: {error}")),
        }
    }

    pub fn find(&mut self, query: &str, step: i32) {
        let tab = self.spaces.tab_mut();
        let shown = tab.shows_pdf();
        if let Some(pdf) = tab.pdf.as_mut().filter(|_| shown) {
            pdf.find(query, step);
            if let Some(find) = &mut self.ui.find {
                find.found = pdf.matches();
            }
            self.redraw();
            return;
        }
        if let Some(view) = &self.spaces.tab().view {
            view.evaluate(&scripts::find(query, step), "find");
        }
    }

    pub fn close_find(&mut self) {
        if self.ui.find.take().is_some() {
            self.find("", 0);
            self.redraw();
        }
    }

    // ---- Questions from pages ----

    fn asked(&mut self, space: usize, tab: TabId, id: PromptId, prompt: Prompt) {
        let mut draft = Draft::default();
        let prompt = match prompt {
            Prompt::Permission { feature, reply } => {
                let origin = self.origin_of(tab);
                let storage = &self.spaces.list[space].storage;
                let decided = report(
                    "read permissions",
                    self.store.permission(storage, &origin, feature.name()),
                )
                .flatten();
                match decided {
                    Some(allowed) => return reply(allowed),
                    None => Prompt::Permission { feature, reply },
                }
            }
            Prompt::Files {
                multiple,
                directory,
                extensions,
                reply,
            } => return self.pick_files(id.0, multiple, directory, extensions, reply),
            other => other,
        };
        match &prompt {
            Prompt::Text { value, .. } => draft.text.clone_from(value),
            Prompt::Select { selected, .. } => draft.selected.clone_from(selected),
            Prompt::Color { value, .. } => draft.color = *value,
            Prompt::Menu { selected: true, .. } => {
                if let Some(view) = self.spaces.find(tab).and_then(|(_, tab)| tab.view.as_ref()) {
                    view.evaluate(scripts::SELECTION, "selection");
                }
            }
            _ => {}
        }
        self.prompts.push(Pending {
            id,
            tab,
            question: Question::Page(prompt),
            draft,
            born: Instant::now(),
        });
        self.redraw();
    }

    pub fn origin_of(&self, tab: TabId) -> String {
        self.spaces
            .find(tab)
            .map(|(_, tab)| tab.page_url().origin().ascii_serialization())
            .unwrap_or_default()
    }

    /// Records a decision about a permission so that the site need not ask again.
    pub fn remember_permission(&mut self, tab: TabId, feature: &str, allowed: Option<bool>) {
        let Some((space, _)) = self.spaces.find(tab) else {
            return;
        };
        let origin = self.origin_of(tab);
        let storage = self.spaces.list[space].storage.clone();
        report(
            "save the permission",
            self.store
                .set_permission(&storage, &origin, feature, allowed),
        );
    }

    fn pick_files(
        &mut self,
        id: u64,
        multiple: bool,
        directory: bool,
        extensions: Vec<String>,
        reply: Reply<Option<Vec<PathBuf>>>,
    ) {
        self.file_replies.insert(id, reply);
        let (sender, wake) = (self.answers.0.clone(), self.wake.clone());
        let choose = move || {
            let mut dialog = rfd::FileDialog::new();
            if !extensions.is_empty() {
                dialog = dialog.add_filter("Accepted files", &extensions);
            }
            let paths = match (directory, multiple) {
                (true, _) => dialog.pick_folder().map(|path| vec![path]),
                (false, true) => dialog.pick_files(),
                (false, false) => dialog.pick_file().map(|path| vec![path]),
            };
            let _ = sender.send(Answer::Files(id, paths));
            wake();
        };
        self.show_dialog(choose);
    }

    fn show_dialog(&mut self, choose: impl FnOnce() + Send + 'static) {
        if cfg!(target_os = "macos") {
            // Dialogs only work on the main thread there.
            choose();
        } else if let Err(error) = std::thread::Builder::new()
            .name("file-dialog".into())
            .spawn(choose)
        {
            self.toast(format!("Could not show the file dialog: {error}"));
        }
    }

    // ---- Icons ----

    fn remember_icon(&mut self, host: &str, icon: Pixels) {
        let icon = shrink(icon, 32);
        report(
            "save the icon",
            self.store.set_icon(
                host,
                &Icon {
                    width: icon.width,
                    height: icon.height,
                    rgba: icon.rgba,
                },
            ),
        );
        self.icons.textures.remove(host);
        self.redraw();
    }

    pub fn icon(&mut self, ctx: &egui::Context, host: &str) -> Option<egui::TextureId> {
        if !self.icons.textures.contains_key(host) {
            let icon = report("read the icon", self.store.icon(host)).flatten();
            let texture = icon
                .filter(|icon| {
                    icon.rgba.len() == icon.width as usize * icon.height as usize * 4
                        && icon.width > 0
                })
                .map(|icon| {
                    let size = [icon.width as usize, icon.height as usize];
                    ctx.load_texture(
                        host,
                        egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba),
                        egui::TextureOptions::LINEAR,
                    )
                });
            self.icons.textures.insert(host.to_owned(), texture);
        }
        self.icons.textures[host].as_ref().map(|t| t.id())
    }
}

/// Things that cannot be undone.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Confirm {
    DeleteWorkspace,
    ClearHour,
    ClearHistory,
    ClearCookies,
}

pub fn color_scheme(dark: bool) -> ColorScheme {
    if dark {
        ColorScheme::Dark
    } else {
        ColorScheme::Light
    }
}

/// Averages blocks of pixels until neither side is longer than `most`.
fn shrink(image: Pixels, most: u32) -> Pixels {
    let step = image.width.max(image.height).div_ceil(most);
    if step <= 1 || image.rgba.len() != (image.width * image.height * 4) as usize {
        return image;
    }
    let (width, height) = ((image.width / step).max(1), (image.height / step).max(1));
    let mut rgba = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let mut sum = [0_u32; 4];
            let mut count = 0;
            for row in (y * step)..((y + 1) * step).min(image.height) {
                for column in (x * step)..((x + 1) * step).min(image.width) {
                    let at = ((row * image.width + column) * 4) as usize;
                    let alpha = u32::from(image.rgba[at + 3]);
                    for channel in 0..3 {
                        sum[channel] += u32::from(image.rgba[at + channel]) * alpha;
                    }
                    sum[3] += alpha;
                    count += 1;
                }
            }
            for channel in 0..3 {
                rgba.push(sum[channel].checked_div(sum[3]).unwrap_or(0) as u8);
            }
            rgba.push((sum[3] / count.max(1)) as u8);
        }
    }
    Pixels {
        width,
        height,
        rgba,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrinking_averages_visible_pixels() {
        let mut rgba = [255, 0, 0, 255].repeat(64 * 64);
        rgba[3] = 0;
        let small = shrink(
            Pixels {
                width: 64,
                height: 64,
                rgba,
            },
            32,
        );
        assert_eq!((small.width, small.height), (32, 32));
        assert_eq!(small.rgba.len(), 32 * 32 * 4);
        assert_eq!(small.rgba[..4], [255, 0, 0, 191]);
        assert_eq!(small.rgba[4..8], [255, 0, 0, 255]);
    }
}
