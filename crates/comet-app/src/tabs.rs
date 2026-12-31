//! Workspaces and the tab trees inside them.
//!
//! A workspace keeps its tabs in the order they are shown: every tab is followed
//! by its descendants. That makes the common operations simple slices of a list.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Instant;

use comet_engine::{LoadStatus, ViewId, WebView};
use comet_store::{SavedGroup, SavedPane, SavedSession, SavedTab, SavedWorkspace};
use url::Url;

use crate::address;
use crate::pdf::{Pdf, is_same_page};

/// The most pages that can be shown side by side.
pub const MAX_PANES: usize = 4;
/// The least of the window's width that a pane can be squeezed into.
const MIN_SHARE: f32 = 0.12;

#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct TabId(pub u64);

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct GroupId(pub u64);

/// Tabs under a common name and colour. They are always next to each other, and
/// a group without tabs does not exist.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    pub id: GroupId,
    /// May be empty.
    pub name: String,
    pub accent: u8,
    /// Whether its tabs are hidden from the row.
    pub collapsed: bool,
}

pub struct Tab {
    pub id: TabId,
    pub parent: Option<TabId>,
    pub url: Url,
    pub title: String,
    /// Pinned tabs come first and never belong to another tab.
    pub pinned: bool,
    pub group: Option<GroupId>,
    /// Whether the tabs below this one are hidden from the tree.
    pub collapsed: bool,
    pub zoom: f32,
    /// How far down the page was scrolled when it went to sleep.
    pub scroll: f32,
    pub trail: Trail,
    pub load: LoadStatus,
    pub load_started: Instant,
    pub last_used: Instant,
    /// The running page. Without one the tab is asleep, or has not been
    /// anywhere yet.
    pub view: Option<Box<dyn WebView>>,
    /// Memory that putting this tab to sleep gave back.
    pub saved_memory: u64,
    /// The article shown in reader mode, and the page it came from.
    pub reading: Option<Url>,
    pub readable: bool,
    /// The PDF that covers the page, from when it starts to load.
    pub pdf: Option<Box<Pdf>>,
    /// Addresses in the view's history that turned out to be PDFs, and how far
    /// each was read.
    pub known_pdfs: Vec<(Url, f64)>,
    pub fullscreen: bool,
    /// Whether the page can be heard right now.
    pub sounding: bool,
    /// Silenced by the person, on this page and the next ones.
    pub muted: bool,
    /// The person stopped it before there was anything to show.
    pub stopped: bool,
    /// The address last written to history.
    pub recorded: Option<Url>,
    /// Go back to `scroll` once the page has loaded.
    pub restore_scroll: bool,
    /// The page whose link opened this tab, until the tab has gone there.
    pub opened_from: Option<Url>,
    /// What the view was last told, so that it is only told about changes.
    pub told: Told,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Told {
    pub visible: bool,
    pub focused: bool,
    pub size: (u32, u32),
}

/// Addresses to go back and forward to that the engine does not know about.
///
/// The engine forgets a page's history when the page goes to sleep, so the tab
/// carries what lies beyond both ends of the engine's own list.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Trail {
    /// Oldest first.
    pub older: Vec<Url>,
    /// Nearest first.
    pub newer: Vec<Url>,
    entries: Vec<Url>,
    current: usize,
}

#[derive(Debug, PartialEq)]
pub enum Step {
    /// The engine can do it.
    Engine(isize),
    /// The page has to be started again at this address.
    Reopen(Url),
}

impl Trail {
    pub fn engine_moved(&mut self, entries: Vec<Url>, current: usize) {
        // Following a link discards what was ahead, here as in the engine.
        if entries.len() > 1 && current + 1 == entries.len() && entries != self.entries {
            self.newer.clear();
        }
        self.entries = entries;
        self.current = current;
    }

    /// Whether the engine has shown a page since the tab was started.
    pub fn has_page(&self) -> bool {
        !self.entries.is_empty()
    }

    pub fn can_go_back(&self) -> bool {
        self.current > 0 || !self.older.is_empty()
    }

    pub fn can_go_forward(&self) -> bool {
        self.current + 1 < self.entries.len() || !self.newer.is_empty()
    }

    pub fn back(&mut self, here: &Url) -> Option<Step> {
        if self.current > 0 {
            return Some(Step::Engine(-1));
        }
        let target = self.older.pop()?;
        self.fold();
        self.newer.insert(0, here.clone());
        Some(Step::Reopen(target))
    }

    pub fn forward(&mut self, here: &Url) -> Option<Step> {
        if self.current + 1 < self.entries.len() {
            return Some(Step::Engine(1));
        }
        if self.newer.is_empty() {
            return None;
        }
        self.fold();
        self.older.push(here.clone());
        Some(Step::Reopen(self.newer.remove(0)))
    }

    /// Takes over the engine's list because the page is about to stop.
    pub fn fold(&mut self) {
        let mut entries = std::mem::take(&mut self.entries);
        // Reader pages exist only while the engine holds them.
        let before = entries.iter().take(self.current);
        let dropped = before.filter(|url| url.scheme() == "comet").count();
        let here = entries.get(self.current).cloned();
        entries.retain(|url| url.scheme() != "comet" || Some(url) == here.as_ref());
        self.current = (self.current - dropped).min(entries.len().saturating_sub(1));
        if let Some((_, ahead)) = entries.get(self.current..).and_then(<[Url]>::split_first) {
            self.newer.splice(0..0, ahead.iter().cloned());
        }
        self.older.extend(entries.into_iter().take(self.current));
        self.current = 0;
    }
}

impl Tab {
    pub fn new(id: TabId, url: Url) -> Self {
        let now = Instant::now();
        Self {
            id,
            parent: None,
            url,
            title: String::new(),
            pinned: false,
            group: None,
            collapsed: false,
            zoom: 1.0,
            scroll: 0.0,
            trail: Trail::default(),
            load: LoadStatus::Complete,
            load_started: now,
            last_used: now,
            view: None,
            saved_memory: 0,
            reading: None,
            readable: false,
            pdf: None,
            known_pdfs: Vec::new(),
            fullscreen: false,
            sounding: false,
            muted: false,
            stopped: false,
            recorded: None,
            restore_scroll: false,
            told: Told::default(),
            opened_from: None,
        }
    }

    pub fn is_start(&self) -> bool {
        self.url.as_str() == address::START
    }

    pub fn is_asleep(&self) -> bool {
        self.view.is_none() && !self.is_start() && !self.stopped
    }

    /// The page is an empty stand-in then, and `pdf` is drawn over it.
    pub fn shows_pdf(&self) -> bool {
        self.view.is_some() && self.pdf.as_ref().is_some_and(|pdf| pdf.is_at(&self.url))
    }

    pub fn remember_pdf(&mut self, url: &Url, position: f64) {
        self.known_pdfs
            .retain(|(known, _)| !is_same_page(known, url));
        self.known_pdfs.push((url.clone(), position));
    }

    /// Lets go of the PDF because the tab has gone somewhere else.
    pub fn leave_pdf(&mut self) {
        if let Some(pdf) = self.pdf.take() {
            self.remember_pdf(&pdf.file.url, pdf.position());
        }
    }

    /// If the tab is at an address that turned out to be a PDF before, says how
    /// far that was read. Only says so once, in case it is no PDF any more.
    pub fn forget_pdf(&mut self) -> Option<f64> {
        let is_here = |(known, _): &(Url, f64)| is_same_page(known, &self.url);
        let index = self.known_pdfs.iter().position(is_here)?;
        Some(self.known_pdfs.remove(index).1)
    }

    pub fn is_loading(&self) -> bool {
        self.view.is_some() && matches!(self.load, LoadStatus::Started | LoadStatus::HeadParsed)
    }

    pub fn is_sounding(&self) -> bool {
        self.view.is_some() && self.sounding
    }

    /// The address of the page itself, also while its article is being read.
    pub fn page_url(&self) -> &Url {
        self.reading.as_ref().unwrap_or(&self.url)
    }

    pub fn label(&self) -> String {
        if self.is_start() {
            "New tab".to_owned()
        } else if self.title.trim().is_empty() {
            address::site(self.page_url())
        } else {
            self.title.trim().to_owned()
        }
    }
}

/// One of the pages on screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Pane {
    pub tab: TabId,
    /// The part of the width it takes. All shares add up to one.
    pub share: f32,
}

pub struct Workspace {
    pub id: u64,
    pub name: String,
    pub accent: u8,
    /// Names the directory with this workspace's cookies.
    pub storage: String,
    pub groups: Vec<Group>,
    pub tabs: Vec<Tab>,
    /// Never empty, and every tab in it exists.
    pub panes: Vec<Pane>,
    pub focus: usize,
}

/// Where to put a tab that was dragged onto another.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    Before,
    After,
    Inside,
}

impl Workspace {
    pub fn new(id: u64, name: String, accent: u8, first: Tab) -> Self {
        Self {
            id,
            name,
            accent,
            storage: format!("space-{id}"),
            groups: Vec::new(),
            panes: vec![Pane {
                tab: first.id,
                share: 1.0,
            }],
            tabs: vec![first],
            focus: 0,
        }
    }

    pub fn index(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|tab| tab.id == id)
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|tab| tab.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|tab| tab.id == id)
    }

    pub fn current_id(&self) -> TabId {
        self.panes[self.focus].tab
    }

    pub fn current(&self) -> &Tab {
        self.tab(self.current_id())
            .expect("every pane shows a tab that exists")
    }

    pub fn current_mut(&mut self) -> &mut Tab {
        let id = self.current_id();
        self.tab_mut(id)
            .expect("every pane shows a tab that exists")
    }

    pub fn is_shown(&self, id: TabId) -> bool {
        self.panes.iter().any(|pane| pane.tab == id)
    }

    /// A tab and everything below it in the tree.
    fn subtree(&self, index: usize) -> Range<usize> {
        let mut inside = HashSet::from([self.tabs[index].id]);
        let mut end = index + 1;
        while let Some(tab) = self.tabs.get(end)
            && tab.parent.is_some_and(|parent| inside.contains(&parent))
        {
            inside.insert(tab.id);
            end += 1;
        }
        index..end
    }

    pub fn descendants(&self, id: TabId) -> usize {
        self.index(id)
            .map_or(0, |index| self.subtree(index).len() - 1)
    }

    /// The tabs that are not inside a collapsed one, with their depth.
    pub fn visible(&self) -> Vec<(usize, usize)> {
        let mut rows = Vec::with_capacity(self.tabs.len());
        // The open ancestors of the row being looked at.
        let mut path: Vec<(TabId, bool)> = Vec::new();
        for (index, tab) in self.tabs.iter().enumerate() {
            while path.last().is_some_and(|(id, _)| Some(*id) != tab.parent) {
                path.pop();
            }
            let hidden = path.last().is_some_and(|(_, hides)| *hides);
            if !hidden {
                rows.push((index, path.len()));
            }
            path.push((tab.id, hidden || tab.collapsed));
        }
        rows
    }

    /// How many tabs are pinned. They are the first ones.
    pub fn pinned(&self) -> usize {
        self.tabs.iter().take_while(|tab| tab.pinned).count()
    }

    pub fn group(&self, id: GroupId) -> Option<&Group> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub fn group_mut(&mut self, id: GroupId) -> Option<&mut Group> {
        self.groups.iter_mut().find(|group| group.id == id)
    }

    /// Where the tabs of a group are.
    pub fn members(&self, id: GroupId) -> Range<usize> {
        let is_member = |tab: &Tab| tab.group == Some(id);
        let start = self.tabs.iter().position(is_member).unwrap_or(0);
        let length = self.tabs[start..]
            .iter()
            .take_while(|tab| is_member(tab))
            .count();
        start..start + length
    }

    /// What to call a group in menus, also when it has no name.
    pub fn group_label(&self, group: &Group) -> String {
        if !group.name.is_empty() {
            return group.name.clone();
        }
        let members = self.members(group.id);
        let first = self
            .tabs
            .get(members.start)
            .map_or_else(String::new, Tab::label);
        match members.len() {
            0 | 1 => first,
            count => format!("{first} and {} more", count - 1),
        }
    }

    /// Whether the row hides this tab because its group is collapsed.
    pub fn is_folded(&self, tab: &Tab) -> bool {
        let group = tab.group.and_then(|id| self.group(id));
        group.is_some_and(|group| group.collapsed)
    }

    /// The group of a tab that is put at this place. Between two tabs of a group
    /// it joins them. Otherwise it stays in its own, if it touches that or was
    /// the only one in it.
    fn group_at(&self, index: usize, own: Option<GroupId>) -> Option<GroupId> {
        let before = index
            .checked_sub(1)
            .and_then(|index| self.tabs[index].group);
        let after = self.tabs.get(index).and_then(|tab| tab.group);
        if before.is_some() && before == after {
            return before;
        }
        let alone = self.tabs.iter().all(|tab| tab.group != own);
        own.filter(|_| alone || before == own || after == own)
    }

    /// Repairs the groups after tabs were moved: one that was torn apart stays
    /// where most of it is, and an empty one goes.
    fn settle_groups(&mut self) {
        for index in 0..self.tabs.len() {
            let tab = &self.tabs[index];
            let known = tab.group.is_some_and(|id| self.group(id).is_some());
            if !known || tab.pinned {
                self.tabs[index].group = None;
            }
        }
        let mut longest: HashMap<GroupId, Range<usize>> = HashMap::new();
        let mut start = 0;
        for run in self.tabs.chunk_by(|a, b| a.group == b.group) {
            let place = start..start + run.len();
            start = place.end;
            if let Some(id) = run[0].group {
                let kept = longest.entry(id).or_insert(0..0);
                if place.len() > kept.len() {
                    *kept = place;
                }
            }
        }
        for (index, tab) in self.tabs.iter_mut().enumerate() {
            tab.group = tab.group.filter(|id| longest[id].contains(&index));
        }
        self.groups.retain(|group| longest.contains_key(&group.id));
    }

    /// Puts a single tab in the row, in whatever branch is there.
    fn put(&mut self, mut tab: Tab, at: usize, group: Option<GroupId>) {
        tab.parent = self.tabs.get(at).and_then(|next| next.parent);
        tab.group = group;
        self.tabs.insert(at, tab);
        self.settle_groups();
    }

    /// Starts a group with this tab in it.
    pub fn start_group(&mut self, id: TabId, group: Group) {
        self.set_pinned(id, false);
        self.leave_group(id);
        if let Some(tab) = self.tab_mut(id) {
            tab.group = Some(group.id);
            self.groups.push(group);
        }
    }

    /// Moves a tab to the end of a group.
    pub fn join_group(&mut self, id: TabId, group: GroupId) {
        self.set_pinned(id, false);
        let Some(from) = self.index(id) else { return };
        if self.group(group).is_none() || self.tabs[from].group == Some(group) {
            return;
        }
        let tab = self.detach(from);
        let end = self.members(group).end;
        self.put(tab, end, Some(group));
    }

    /// Takes a tab out of its group, and out of the middle of it.
    pub fn leave_group(&mut self, id: TabId) {
        let Some(from) = self.index(id) else { return };
        let Some(group) = self.tabs[from].group else {
            return;
        };
        let members = self.members(group);
        let tab = self.detach(from);
        let at = if from == members.start {
            from
        } else {
            members.end - 1
        };
        self.put(tab, at, None);
    }

    /// Forgets a group. Its tabs stay where they are.
    pub fn dissolve_group(&mut self, id: GroupId) {
        self.groups.retain(|group| group.id != id);
        self.settle_groups();
    }

    /// Takes a single tab out of the tree. Its children move up to its parent.
    fn detach(&mut self, index: usize) -> Tab {
        let tab = self.tabs.remove(index);
        for other in &mut self.tabs {
            if other.parent == Some(tab.id) {
                other.parent = tab.parent;
            }
        }
        tab
    }

    /// Moves a single tab to a place in the row, counted without the tab
    /// itself. It joins whatever branch it lands in.
    pub fn reorder(&mut self, id: TabId, to: usize) {
        let Some(from) = self.index(id) else { return };
        let mut tab = self.detach(from);
        let pinned = self.pinned();
        let to = if tab.pinned {
            to.min(pinned)
        } else {
            to.clamp(pinned, self.tabs.len())
        };
        tab.parent = if tab.pinned {
            None
        } else {
            self.tabs.get(to).and_then(|next| next.parent)
        };
        tab.group = self.group_at(to, tab.group);
        self.tabs.insert(to, tab);
        self.settle_groups();
    }

    pub fn set_pinned(&mut self, id: TabId, pinned: bool) {
        let Some(from) = self.index(id) else { return };
        if self.tabs[from].pinned == pinned {
            return;
        }
        let mut tab = self.detach(from);
        tab.pinned = pinned;
        tab.parent = None;
        tab.collapsed = false;
        tab.group = None;
        // Between the pinned tabs and the others, whichever way it goes.
        let at = self.pinned();
        self.tabs.insert(at, tab);
        self.settle_groups();
    }

    /// Adds a tab as the last child of `parent` and to its group, or at the end
    /// of the tree.
    pub fn insert(&mut self, mut tab: Tab, parent: Option<TabId>) {
        let group = parent.and_then(|id| self.tab(id)?.group);
        let index = match parent.and_then(|id| self.index(id)) {
            Some(index) if self.tabs[index].pinned => {
                tab.parent = None;
                self.pinned()
            }
            Some(index) => {
                tab.parent = parent;
                self.tabs[index].collapsed = false;
                self.subtree(index).end
            }
            None => {
                tab.parent = None;
                self.tabs.len()
            }
        };
        tab.group = self.group_at(index, group);
        self.tabs.insert(index, tab);
    }

    /// Removes a tab. Its children move up to take its place. If it was the
    /// last one, `replacement` provides a new tab.
    pub fn remove(&mut self, id: TabId, replacement: impl FnOnce() -> Tab) -> Option<Tab> {
        let index = self.index(id)?;
        let neighbour = self.neighbour(index);
        let removed = self.detach(index);
        self.settle_groups();
        if self.tabs.is_empty() {
            self.tabs.push(replacement());
        }
        let next = neighbour.unwrap_or(self.tabs[0].id);
        if let Some(pane) = self.panes.iter().position(|pane| pane.tab == id) {
            if self.panes.len() > 1 {
                self.remove_pane(pane);
            } else {
                self.panes[pane].tab = next;
            }
        }
        Some(removed)
    }

    /// The tab to show once the one at `index` has gone: the one that takes its
    /// place on screen, or else the one above.
    fn neighbour(&self, index: usize) -> Option<TabId> {
        let rows = self.visible();
        let row = rows.iter().position(|(i, _)| *i == index)?;
        let (above, below) = (&rows[..row], &rows[row + 1..]);
        // A collapsed group stays closed if there is anything else to show.
        let open = |(i, _): &&(usize, usize)| !self.is_folded(&self.tabs[*i]);
        let next = below.iter().find(open).or_else(|| above.iter().rfind(open));
        next.or(below.first())
            .or(above.last())
            .map(|(i, _)| self.tabs[*i].id)
    }

    /// Moves a tab, with everything below it, next to or into another.
    pub fn relocate(&mut self, id: TabId, target: TabId, place: Place) {
        let (Some(from), Some(to)) = (self.index(id), self.index(target)) else {
            return;
        };
        let moving = self.subtree(from);
        if moving.contains(&to) {
            return;
        }
        if self.tabs[from].pinned || self.tabs[to].pinned {
            // Pinned tabs stay together and have nothing below them.
            let past = usize::from(place != Place::Before);
            return self.reorder(id, to + past - usize::from(from < to));
        }
        let mut branch: Vec<Tab> = self.tabs.drain(moving).collect();
        let to = self.index(target).expect("the target was not drained");
        let (at, parent) = match place {
            Place::Before => (to, self.tabs[to].parent),
            Place::After => (self.subtree(to).end, self.tabs[to].parent),
            Place::Inside => {
                self.tabs[to].collapsed = false;
                (self.subtree(to).end, Some(target))
            }
        };
        branch[0].parent = parent;
        let host = self.tabs[to].group.filter(|_| place == Place::Inside);
        if let Some(group) = self.group_at(at, host) {
            for tab in &mut branch {
                tab.group = Some(group);
            }
        }
        self.tabs.splice(at..at, branch);
        self.settle_groups();
    }

    /// Brings a tab on screen, in the focused pane unless it is already in one.
    pub fn show(&mut self, id: TabId) {
        let Some(index) = self.index(id) else {
            return;
        };
        match self.panes.iter().position(|pane| pane.tab == id) {
            Some(pane) => self.focus = pane,
            None => self.panes[self.focus].tab = id,
        }
        // Make sure that its row can be seen.
        let mut parent = self.tabs[index].parent;
        while let Some(tab) = parent.and_then(|id| self.tab_mut(id)) {
            tab.collapsed = false;
            parent = tab.parent;
        }
        let group = self.tab(id).and_then(|tab| tab.group);
        if let Some(group) = group.and_then(|id| self.group_mut(id)) {
            group.collapsed = false;
        }
        self.current_mut().last_used = Instant::now();
    }

    /// Shows a tab next to the focused one. Returns whether there was room.
    pub fn split(&mut self, id: TabId) -> bool {
        if self.is_shown(id) || self.panes.len() >= MAX_PANES || self.index(id).is_none() {
            return false;
        }
        self.panes.insert(
            self.focus + 1,
            Pane {
                tab: id,
                share: 0.0,
            },
        );
        self.focus += 1;
        self.even_out();
        true
    }

    pub fn even_out(&mut self) {
        let share = 1.0 / self.panes.len() as f32;
        for pane in &mut self.panes {
            pane.share = share;
        }
    }

    /// Takes a page off the screen. Its tab stays open.
    pub fn remove_pane(&mut self, index: usize) {
        if self.panes.len() < 2 || index >= self.panes.len() {
            return;
        }
        let freed = self.panes.remove(index).share;
        let heir = index.min(self.panes.len() - 1);
        self.panes[heir].share += freed;
        if self.focus > index || self.focus >= self.panes.len() {
            self.focus -= 1;
        }
    }

    /// Moves the divider after a pane by a part of the total width.
    pub fn drag_divider(&mut self, index: usize, by: f32) {
        let Some([left, right]) = self.panes.get_mut(index..index + 2) else {
            return;
        };
        let by = by.clamp(
            (MIN_SHARE - left.share).min(0.0),
            (right.share - MIN_SHARE).max(0.0),
        );
        left.share += by;
        right.share -= by;
    }

    fn save(&self) -> SavedWorkspace {
        let addresses = |urls: &[Url]| urls.iter().map(|url| url.as_str().to_owned()).collect();
        SavedWorkspace {
            id: self.id,
            name: self.name.clone(),
            accent: self.accent,
            storage: self.storage.clone(),
            groups: self
                .groups
                .iter()
                .map(|group| SavedGroup {
                    id: group.id.0,
                    name: group.name.clone(),
                    accent: group.accent,
                    collapsed: group.collapsed,
                })
                .collect(),
            tabs: self
                .tabs
                .iter()
                .map(|tab| {
                    let mut trail = tab.trail.clone();
                    trail.fold();
                    SavedTab {
                        id: tab.id.0,
                        parent: tab.parent.map(|id| id.0),
                        url: tab.page_url().as_str().to_owned(),
                        title: tab.title.clone(),
                        collapsed: tab.collapsed,
                        zoom: tab.zoom,
                        scroll: tab.scroll,
                        older: addresses(&trail.older),
                        newer: addresses(&trail.newer),
                        pinned: tab.pinned,
                        group: tab.group.map(|id| id.0),
                    }
                })
                .collect(),
            panes: self
                .panes
                .iter()
                .enumerate()
                .map(|(index, pane)| SavedPane {
                    tab: pane.tab.0,
                    share: pane.share,
                    focused: index == self.focus,
                })
                .collect(),
        }
    }

    /// Rebuilds a workspace, repairing anything that does not add up.
    fn restore(saved: SavedWorkspace) -> Option<Self> {
        let addresses = |list: Vec<String>| {
            list.iter()
                .filter_map(|text| Url::parse(text).ok())
                .collect()
        };
        let mut tabs: Vec<Tab> = Vec::with_capacity(saved.tabs.len());
        let mut seen = HashSet::new();
        for saved in saved.tabs {
            let Ok(url) = Url::parse(&saved.url) else {
                continue;
            };
            let mut tab = Tab::new(TabId(saved.id), url);
            tab.parent = saved.parent.map(TabId).filter(|id| seen.contains(id));
            tab.title = saved.title;
            tab.pinned = saved.pinned && tabs.iter().all(|tab: &Tab| tab.pinned);
            tab.group = saved.group.map(GroupId);
            tab.collapsed = saved.collapsed;
            if tab.pinned {
                tab.parent = None;
                tab.collapsed = false;
            }
            tab.zoom = if saved.zoom.is_finite() {
                saved.zoom.clamp(0.3, 5.0)
            } else {
                1.0
            };
            tab.scroll = saved.scroll;
            tab.trail.older = addresses(saved.older);
            tab.trail.newer = addresses(saved.newer);
            seen.insert(tab.id);
            tabs.push(tab);
        }
        let first = tabs.first()?.id;
        let mut panes = Vec::new();
        let mut focus = 0;
        for pane in saved.panes {
            let tab = TabId(pane.tab);
            let duplicate = panes.iter().any(|pane: &Pane| pane.tab == tab);
            if seen.contains(&tab) && !duplicate && panes.len() < MAX_PANES {
                if pane.focused {
                    focus = panes.len();
                }
                panes.push(Pane {
                    tab,
                    share: pane.share,
                });
            }
        }
        if panes.is_empty() {
            panes.push(Pane {
                tab: first,
                share: 1.0,
            });
        }
        let mut workspace = Self {
            id: saved.id,
            name: saved.name,
            accent: saved.accent,
            storage: saved.storage,
            groups: saved
                .groups
                .into_iter()
                .map(|group| Group {
                    id: GroupId(group.id),
                    name: group.name,
                    accent: group.accent,
                    collapsed: group.collapsed,
                })
                .collect(),
            tabs,
            panes,
            focus,
        };
        workspace.settle_groups();
        let total: f32 = workspace.panes.iter().map(|pane| pane.share).sum();
        let sane = workspace
            .panes
            .iter()
            .all(|pane| pane.share >= MIN_SHARE * 0.9);
        if !sane || (total - 1.0).abs() > 0.01 {
            workspace.even_out();
        }
        Some(workspace)
    }
}

/// Every workspace, and which one is on screen.
pub struct Workspaces {
    pub list: Vec<Workspace>,
    pub current: usize,
    next_id: u64,
}

impl Workspaces {
    pub fn new() -> Self {
        let mut workspaces = Self {
            list: Vec::new(),
            current: 0,
            next_id: 1,
        };
        workspaces.add("Personal".to_owned());
        workspaces
    }

    pub fn restore(saved: SavedSession) -> Self {
        let mut workspaces = Self {
            list: Vec::new(),
            current: 0,
            next_id: 1,
        };
        for (index, workspace) in saved.workspaces.into_iter().enumerate() {
            let Some(workspace) = Workspace::restore(workspace) else {
                continue;
            };
            if index == saved.current {
                workspaces.current = workspaces.list.len();
            }
            let tabs = workspace.tabs.iter().map(|tab| tab.id.0);
            let groups = workspace.groups.iter().map(|group| group.id.0);
            let largest = tabs.chain(groups).max();
            workspaces.next_id = workspaces
                .next_id
                .max(workspace.id + 1)
                .max(largest.unwrap_or(0) + 1);
            workspaces.list.push(workspace);
        }
        if workspaces.list.is_empty() {
            return Self::new();
        }
        workspaces
    }

    pub fn save(&self) -> SavedSession {
        SavedSession {
            workspaces: self.list.iter().map(Workspace::save).collect(),
            current: self.current,
        }
    }

    /// Picks the directories that may go from those that were due to be deleted.
    /// Numbers are used again after a restart, so a name can belong to a newer
    /// workspace by now.
    pub fn unused_storage<'a>(&self, due: &'a str) -> Vec<&'a str> {
        due.lines()
            .filter(|name| {
                name.strip_prefix("space-")
                    .is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
            })
            .filter(|name| self.list.iter().all(|workspace| workspace.storage != *name))
            .collect()
    }

    fn next_id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id - 1
    }

    pub fn new_tab(&mut self, url: Url) -> Tab {
        Tab::new(TabId(self.next_id()), url)
    }

    /// Makes a group for the current workspace, in a colour that stands out.
    pub fn new_group(&mut self) -> Group {
        let id = GroupId(self.next_id());
        let workspace = self.current();
        let used = |accent: &u8| {
            workspace.accent == *accent || workspace.groups.iter().any(|g| g.accent == *accent)
        };
        let count = crate::theme::ACCENTS.len() as u8;
        Group {
            id,
            name: String::new(),
            accent: (0..count)
                .find(|accent| !used(accent))
                .unwrap_or((id.0 % u64::from(count)) as u8),
            collapsed: false,
        }
    }

    /// Adds a workspace with one empty tab, without switching to it.
    pub fn add(&mut self, name: String) -> usize {
        let id = self.next_id();
        let first = self.new_tab(address::start());
        // The first accent nobody uses yet, or else simply the next one.
        let accent = (0..crate::theme::ACCENTS.len() as u8)
            .find(|accent| self.list.iter().all(|other| other.accent != *accent))
            .unwrap_or((id % crate::theme::ACCENTS.len() as u64) as u8);
        self.list.push(Workspace::new(id, name, accent, first));
        self.list.len() - 1
    }

    pub fn current(&self) -> &Workspace {
        &self.list[self.current]
    }

    pub fn current_mut(&mut self) -> &mut Workspace {
        &mut self.list[self.current]
    }

    pub fn tab(&self) -> &Tab {
        self.current().current()
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        self.current_mut().current_mut()
    }

    pub fn find(&self, id: TabId) -> Option<(usize, &Tab)> {
        self.list
            .iter()
            .enumerate()
            .find_map(|(index, workspace)| Some((index, workspace.tab(id)?)))
    }

    pub fn find_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.list
            .iter_mut()
            .find_map(|workspace| workspace.tab_mut(id))
    }

    pub fn by_view(&self, view: ViewId) -> Option<(usize, TabId)> {
        self.list.iter().enumerate().find_map(|(index, workspace)| {
            let tab = workspace
                .tabs
                .iter()
                .find(|tab| tab.view.as_ref().is_some_and(|v| v.id() == view))?;
            Some((index, tab.id))
        })
    }

    pub fn all_tabs(&self) -> impl Iterator<Item = &Tab> {
        self.list.iter().flat_map(|workspace| &workspace.tabs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(name: &str) -> Url {
        Url::parse(&format!("https://{name}.example/")).unwrap()
    }

    /// Builds `a(b(c) d) e`: `a` holds `b` and `d`, and `b` holds `c`.
    fn tree() -> (Workspaces, [TabId; 5]) {
        let mut workspaces = Workspaces::new();
        let mut ids = Vec::new();
        for (name, parent) in [
            ("a", None),
            ("b", Some(0)),
            ("c", Some(1)),
            ("d", Some(0)),
            ("e", None),
        ] {
            let tab = workspaces.new_tab(url(name));
            let parent = parent.map(|index: usize| ids[index]);
            ids.push(tab.id);
            workspaces.current_mut().insert(tab, parent);
        }
        let start = workspaces.current().tabs[0].id;
        workspaces.current_mut().show(ids[0]);
        workspaces.current_mut().remove(start, || unreachable!());
        (workspaces, ids.try_into().unwrap())
    }

    fn shape(workspace: &Workspace) -> String {
        workspace
            .visible()
            .iter()
            .map(|(index, depth)| {
                let name = &workspace.tabs[*index].url.host_str().unwrap()[..1];
                format!("{name}{depth}")
            })
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn a_tab_moves_along_the_row_by_itself() {
        let (mut spaces, [a, b, _, _, e]) = tree();
        let workspace = spaces.current_mut();
        // Its children stay where they were, one step up.
        workspace.reorder(b, 4);
        assert_eq!(shape(workspace), "a0 c1 d1 e0 b0");
        // Between two tabs of a branch, it becomes part of the branch.
        workspace.reorder(e, 2);
        assert_eq!(shape(workspace), "a0 c1 e1 d1 b0");
        workspace.reorder(a, 99);
        assert_eq!(shape(workspace), "c0 e0 d0 b0 a0");
    }

    #[test]
    fn pinned_tabs_stay_in_front_and_alone() {
        let (mut spaces, [a, b, c, _, e]) = tree();
        let workspace = spaces.current_mut();
        workspace.set_pinned(e, true);
        workspace.set_pinned(b, true);
        assert_eq!(shape(workspace), "e0 b0 a0 c1 d1");
        assert_eq!(workspace.pinned(), 2);
        // Neither dragging nor opening links gets between them.
        workspace.reorder(a, 0);
        assert_eq!(shape(workspace), "e0 b0 a0 c0 d0");
        workspace.reorder(e, 4);
        assert_eq!(shape(workspace), "b0 e0 a0 c0 d0");
        workspace.relocate(c, b, Place::Inside);
        assert_eq!(shape(workspace), "b0 e0 c0 a0 d0");
        let opened = spaces.new_tab(url("f"));
        let workspace = spaces.current_mut();
        workspace.insert(opened, Some(b));
        assert_eq!(shape(workspace), "b0 e0 f0 c0 a0 d0");
        workspace.set_pinned(b, false);
        assert_eq!(shape(workspace), "e0 b0 f0 c0 a0 d0");

        let restored = Workspaces::restore(spaces.save());
        assert_eq!(restored.current().pinned(), 1);
        assert_eq!(shape(restored.current()), "e0 b0 f0 c0 a0 d0");
    }

    #[test]
    fn children_follow_their_parents() {
        let (workspaces, ids) = tree();
        assert_eq!(shape(workspaces.current()), "a0 b1 c2 d1 e0");
        assert_eq!(workspaces.current().descendants(ids[0]), 3);
    }

    #[test]
    fn collapsing_hides_everything_below() {
        let (mut workspaces, ids) = tree();
        let workspace = workspaces.current_mut();
        workspace.tab_mut(ids[0]).unwrap().collapsed = true;
        assert_eq!(shape(workspace), "a0 e0");
        // Showing a hidden tab has to reveal it.
        workspace.show(ids[2]);
        assert_eq!(shape(workspace), "a0 b1 c2 d1 e0");
    }

    #[test]
    fn closing_a_parent_keeps_its_children() {
        let (mut workspaces, ids) = tree();
        let workspace = workspaces.current_mut();
        workspace.show(ids[1]);
        workspace.remove(ids[1], || unreachable!());
        assert_eq!(shape(workspace), "a0 c1 d1 e0");
        assert_eq!(workspace.current_id(), ids[2]);
    }

    #[test]
    fn closing_the_bottom_tab_shows_the_one_above() {
        let (mut workspaces, ids) = tree();
        let workspace = workspaces.current_mut();
        workspace.show(ids[4]);
        workspace.remove(ids[4], || unreachable!());
        assert_eq!(workspace.current_id(), ids[3]);
    }

    #[test]
    fn a_workspace_never_runs_out_of_tabs() {
        let mut workspaces = Workspaces::new();
        let replacement = workspaces.new_tab(address::start());
        let expected = replacement.id;
        let only = workspaces.current().current_id();
        workspaces.current_mut().remove(only, || replacement);
        assert_eq!(workspaces.current().current_id(), expected);
    }

    #[test]
    fn branches_move_as_a_whole() {
        let (mut workspaces, ids) = tree();
        let workspace = workspaces.current_mut();
        workspace.relocate(ids[1], ids[4], Place::Inside);
        assert_eq!(shape(workspace), "a0 d1 e0 b1 c2");
        workspace.relocate(ids[4], ids[0], Place::Before);
        assert_eq!(shape(workspace), "e0 b1 c2 a0 d1");
        workspace.relocate(ids[1], ids[0], Place::After);
        assert_eq!(shape(workspace), "e0 a0 d1 b0 c1");
        // A tab cannot be moved inside itself.
        workspace.relocate(ids[1], ids[2], Place::Inside);
        assert_eq!(shape(workspace), "e0 a0 d1 b0 c1");
    }

    #[test]
    fn panes_share_the_width() {
        let (mut workspaces, ids) = tree();
        let workspace = workspaces.current_mut();
        assert!(workspace.split(ids[1]));
        assert!(!workspace.split(ids[1]), "already on screen");
        workspace.drag_divider(0, 0.2);
        assert!((workspace.panes[0].share - 0.7).abs() < 1e-6);
        workspace.drag_divider(0, 9.0);
        assert!((workspace.panes[1].share - MIN_SHARE).abs() < 1e-6);
        workspace.split(ids[2]);
        workspace.split(ids[3]);
        assert!(!workspace.split(ids[4]), "no room for a fifth");
        workspace.remove(ids[2], || unreachable!());
        let total: f32 = workspace.panes.iter().map(|pane| pane.share).sum();
        assert!((total - 1.0).abs() < 1e-6);
        assert_eq!(workspace.panes.len(), 3);
        assert_eq!(workspace.current_id(), ids[3]);
    }

    #[test]
    fn a_session_comes_back_as_it_was() {
        let (mut workspaces, ids) = tree();
        workspaces.current_mut().split(ids[3]);
        workspaces.current_mut().tab_mut(ids[1]).unwrap().collapsed = true;
        let other = workspaces.add("Work".into());
        workspaces.current = other;
        let saved = workspaces.save();
        let mut restored = Workspaces::restore(saved.clone());
        assert_eq!(restored.save(), saved);
        assert_eq!(shape(&restored.list[0]), "a0 b1 d1 e0");
        let fresh = restored.new_tab(address::start());
        assert!(restored.find(fresh.id).is_none(), "ids are not reused");
    }

    #[test]
    fn only_storage_that_nobody_uses_is_deleted() {
        let mut workspaces = Workspaces::new();
        let added = workspaces.add("Work".to_owned());
        let used = workspaces.list[added].storage.clone();
        assert_eq!(
            workspaces.unused_storage(&format!("{used}\nspace-99")),
            ["space-99"]
        );
        // Nothing but the name of a workspace directory will do.
        assert!(
            workspaces
                .unused_storage("\n..\n/\nspace-\nspace-1/..\nspace-x\ncomet.db")
                .is_empty()
        );
    }

    #[test]
    fn a_new_workspace_can_get_the_name_of_a_deleted_one() {
        let mut workspaces = Workspaces::new();
        let work = workspaces.add("Work".to_owned());
        let storage = workspaces.list.remove(work).storage;
        let mut workspaces = Workspaces::restore(workspaces.save());
        let next = workspaces.add("Shopping".to_owned());
        // This is why deleting a workspace has to delete its directory.
        assert_eq!(workspaces.list[next].storage, storage);
    }

    #[test]
    fn a_damaged_session_is_repaired() {
        let (workspaces, _) = tree();
        let mut saved = workspaces.save();
        let workspace = &mut saved.workspaces[0];
        workspace.tabs[1].parent = Some(999);
        workspace.tabs[3].url = "not an address".into();
        workspace.tabs[4].zoom = f32::NAN;
        workspace.panes = vec![SavedPane {
            tab: 999,
            share: 0.1,
            focused: true,
        }];
        let restored = Workspaces::restore(saved);
        assert_eq!(shape(restored.current()), "a0 b0 c1 e0");
        assert_eq!(restored.current().panes[0].share, 1.0);
        assert_eq!(restored.current().tabs[3].zoom, 1.0);
        assert_eq!(
            Workspaces::restore(SavedSession::default()).list.len(),
            1,
            "an empty session becomes a fresh one"
        );
    }

    #[test]
    fn going_back_works_across_sleep() {
        let [a, b, c] = ["a", "b", "c"].map(url);
        let mut trail = Trail::default();
        trail.engine_moved(vec![a.clone(), b.clone(), c.clone()], 1);
        assert_eq!(trail.back(&b), Some(Step::Engine(-1)));

        // Asleep on `b`, then woken: the engine only knows `b`.
        trail.fold();
        trail.engine_moved(vec![b.clone()], 0);
        assert!(trail.can_go_back() && trail.can_go_forward());
        assert_eq!(trail.back(&b), Some(Step::Reopen(a.clone())));
        trail.engine_moved(vec![a.clone()], 0);
        assert!(!trail.can_go_back());
        assert_eq!(trail.newer, [b.clone(), c.clone()]);
        assert_eq!(trail.forward(&a), Some(Step::Reopen(b.clone())));
        trail.engine_moved(vec![b.clone()], 0);
        assert_eq!(trail.forward(&b), Some(Step::Reopen(c.clone())));
        assert_eq!(trail.older, [a, b]);
    }

    #[test]
    fn following_a_link_discards_what_was_ahead() {
        let [a, b, c] = ["a", "b", "c"].map(url);
        let mut trail = Trail {
            newer: vec![c],
            ..Trail::default()
        };
        trail.engine_moved(vec![a.clone()], 0);
        assert!(trail.can_go_forward());
        trail.engine_moved(vec![a, b], 1);
        assert!(!trail.can_go_forward());
    }

    /// The row with every group in brackets.
    fn grouped(workspace: &Workspace) -> String {
        let mut text = String::new();
        let mut open = None;
        for tab in &workspace.tabs {
            if tab.group != open {
                text.push_str(if open.is_some() { "]" } else { "" });
                text.push_str(if tab.group.is_some() { "[" } else { "" });
                open = tab.group;
            }
            text.push_str(&tab.url.host_str().unwrap()[..1]);
        }
        text.push_str(if open.is_some() { "]" } else { "" });
        text
    }

    /// Five tabs in a row with `b`, `c` and `d` in a group.
    fn group_of_three() -> (Workspaces, [TabId; 5], GroupId) {
        let (mut spaces, ids) = tree();
        let group = spaces.new_group();
        let id = group.id;
        let workspace = spaces.current_mut();
        workspace.start_group(ids[1], group);
        workspace.join_group(ids[2], id);
        workspace.join_group(ids[3], id);
        assert_eq!(grouped(workspace), "a[bcd]e");
        (spaces, ids, id)
    }

    #[test]
    fn tabs_join_and_leave_groups_by_where_they_are() {
        let (mut spaces, [a, b, c, d, e], group) = group_of_three();
        let workspace = spaces.current_mut();
        // In the middle it joins, and at the edge it stays a member.
        workspace.reorder(e, 2);
        assert_eq!(grouped(workspace), "a[becd]");
        workspace.reorder(e, 4);
        assert_eq!(grouped(workspace), "a[bcde]");
        workspace.reorder(e, 0);
        assert_eq!(grouped(workspace), "ea[bcd]");
        // Taken out of the middle, it does not tear the group apart.
        workspace.leave_group(c);
        assert_eq!(grouped(workspace), "ea[bd]c");
        workspace.leave_group(b);
        assert_eq!(grouped(workspace), "eab[d]c");
        // The last one takes the group along.
        workspace.reorder(d, 0);
        assert_eq!(grouped(workspace), "[d]eabc");
        workspace.set_pinned(d, true);
        assert_eq!(grouped(workspace), "deabc");
        assert!(workspace.group(group).is_none());
        assert_eq!(workspace.index(a), Some(2));
    }

    #[test]
    fn groups_survive_whatever_happens_to_the_tree() {
        let (mut spaces, [a, b, _, d, e], group) = group_of_three();
        let opened = spaces.new_tab(url("n"));
        let workspace = spaces.current_mut();
        // A link opens in the group of its page.
        workspace.insert(opened, Some(d));
        assert_eq!(grouped(workspace), "a[bcdn]e");
        workspace.relocate(e, b, Place::After);
        assert_eq!(grouped(workspace), "a[becdn]");
        workspace.relocate(a, d, Place::Inside);
        let members = workspace.members(group);
        assert!(members.contains(&workspace.index(a).unwrap()));
        // A tab dragged away does not take the group along.
        workspace.relocate(b, d, Place::After);
        for id in [a, d, e] {
            workspace.remove(id, || unreachable!());
        }
        assert_eq!(workspace.groups.len(), 1);
        workspace.dissolve_group(group);
        assert!(workspace.tabs.iter().all(|tab| tab.group.is_none()));
    }

    #[test]
    fn a_collapsed_group_opens_only_for_its_own_tabs() {
        let (mut spaces, [a, _, c, _, e], group) = group_of_three();
        let workspace = spaces.current_mut();
        workspace.group_mut(group).unwrap().collapsed = true;
        // Closing the tab before it goes past it.
        workspace.show(a);
        workspace.remove(a, || unreachable!());
        assert_eq!(workspace.current_id(), e);
        assert!(workspace.group(group).unwrap().collapsed);
        workspace.show(c);
        assert!(!workspace.group(group).unwrap().collapsed);
    }

    #[test]
    fn groups_are_saved_and_repaired() {
        let (mut spaces, [_, b, ..], group) = group_of_three();
        let saved = spaces.save();
        let restored = Workspaces::restore(saved.clone());
        assert_eq!(grouped(restored.current()), "a[bcd]e");
        assert_eq!(restored.save(), saved);
        assert!(restored.next_id > group.0);
        // A database that somebody changed by hand must not break anything.
        let mut torn = saved;
        torn.workspaces[0].tabs[4].group = Some(group.0);
        torn.workspaces[0].tabs[3].group = None;
        torn.workspaces[0].tabs[0].group = Some(12345);
        let restored = Workspaces::restore(torn);
        assert_eq!(grouped(restored.current()), "a[bc]de");
        spaces.current_mut().leave_group(b);
        assert_eq!(grouped(spaces.current()), "ab[cd]e");
    }
}
