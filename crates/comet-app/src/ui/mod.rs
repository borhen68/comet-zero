//! Draws the interface over the pages.

mod drawer;
mod kit;
mod menu;
mod palette;
mod pdf;
mod prompts;
mod sidebar;
mod start;
mod strip;
mod toolbar;

use comet_engine::CursorIcon;
use egui::{
    Area, Color32, CornerRadius, FontId, Id, LayerId, Order, Pos2, Rect, Sense, Ui, UiBuilder,
};

pub use self::kit::fonts;
use self::menu::Menu;
use crate::core::{Confirm, Core};
use crate::palette::{Mode, PaletteState};
use crate::scripts::Found;
use crate::tabs::{Group, GroupId, Place, TabId, Workspace};
use crate::theme::{
    BOOKMARKS_HEIGHT, DRAWER_WIDTH, GUTTER, MOTION, Palette, SIDEBAR_WIDTH, STRIP_HEIGHT,
    TOOLBAR_HEIGHT,
};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Drawer {
    History,
    Bookmarks,
    Downloads,
    TimeTravel,
    Privacy,
    Settings,
    Shortcuts,
}

/// Everything about the interface that is not worth saving.
pub struct UiState {
    pub palette: Option<PaletteState>,
    pub find: Option<FindState>,
    pub drawer: Option<Drawer>,
    /// The drawer that is sliding out of view.
    last_drawer: Drawer,
    pub drawer_text: String,
    pub drawer_focus: bool,
    /// Whether what the drawer shows has changed underneath it.
    pub drawer_stale: bool,
    drawer_data: drawer::Data,
    /// The sites on the start page. Empty when it has to be worked out again.
    pub favourites: Option<Vec<comet_store::HistoryEntry>>,
    pub confirm: Option<Confirm>,
    pub workspace_editor: Option<WorkspaceEditor>,
    pub group_editor: Option<GroupEditor>,
    /// Text to put on the clipboard.
    pub copy: Option<String>,
    pub page_cursor: Option<CursorIcon>,
    /// The next tab a page opens should not take over the screen.
    pub open_in_background: bool,
    pub pointer: Option<Pos2>,
    sidebar_revealed: bool,
    top_revealed: bool,
    /// The menu that hangs from the toolbar.
    menu: Option<Menu>,
    menu_button: Rect,
    workspace_button: Rect,
    /// Where the address field is, while there is a toolbar.
    address: Option<Rect>,
    /// Whether the pointer is on a part of the top that moves the window.
    pub on_window_handle: bool,
    tab_menu: Option<(TabId, Pos2)>,
    dragged: Option<TabId>,
    /// How far into the dragged tab the pointer took hold of it.
    grabbed_at: f32,
    /// How wide tabs stay while they are being closed one by one.
    kept_width: Option<f32>,
    strip_offset: f32,
    /// The tab that the row of tabs last scrolled to.
    strip_follows: Option<TabId>,
    drop: Option<(TabId, Place)>,
    scroll_to_tab: Option<TabId>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            palette: None,
            find: None,
            drawer: None,
            last_drawer: Drawer::History,
            drawer_text: String::new(),
            drawer_focus: false,
            drawer_stale: true,
            drawer_data: drawer::Data::default(),
            favourites: None,
            confirm: None,
            workspace_editor: None,
            group_editor: None,
            copy: None,
            page_cursor: Some(CursorIcon::Default),
            open_in_background: false,
            pointer: None,
            sidebar_revealed: false,
            top_revealed: false,
            menu: None,
            menu_button: Rect::ZERO,
            workspace_button: Rect::ZERO,
            address: None,
            on_window_handle: false,
            tab_menu: None,
            dragged: None,
            grabbed_at: 0.0,
            kept_width: None,
            strip_offset: 0.0,
            strip_follows: None,
            drop: None,
            scroll_to_tab: None,
        }
    }
}

#[derive(Default)]
pub struct FindState {
    pub text: String,
    pub found: Option<Found>,
    pub take_focus: bool,
}

pub struct WorkspaceEditor {
    pub id: u64,
    pub name: String,
    focused: bool,
}

pub struct GroupEditor {
    pub id: GroupId,
    name: String,
    /// Under the group's label, if that is on screen.
    at: Option<Pos2>,
    focused: bool,
}

impl UiState {
    pub fn edit_group(&mut self, group: &Group) {
        self.group_editor = Some(GroupEditor {
            id: group.id,
            name: group.name.clone(),
            at: None,
            focused: false,
        });
    }

    pub fn edit_workspace(&mut self, workspace: &Workspace) {
        self.workspace_editor = Some(WorkspaceEditor {
            id: workspace.id,
            name: workspace.name.clone(),
            focused: false,
        });
    }

    /// Follows the pointer and says whether the interface has to react to it.
    /// `top` is how far down the rows above the page reach.
    pub fn pointer_moved(&mut self, to: Option<Pos2>, top: f32, docked: bool) -> bool {
        self.pointer = to;
        let before = (self.sidebar_revealed, self.top_revealed);
        if docked {
            (self.sidebar_revealed, self.top_revealed) = (false, false);
        } else if let Some(to) = to {
            self.sidebar_revealed = to.x <= 3.0
                || (self.sidebar_revealed && to.x < SIDEBAR_WIDTH + 24.0)
                || self.dragged.is_some();
            self.top_revealed =
                to.y <= 3.0 || (self.top_revealed && to.y < top + 24.0) || self.dragged.is_some();
        }
        before != (self.sidebar_revealed, self.top_revealed)
    }

    /// Closes whatever is in front of everything else. Says whether there was
    /// anything.
    pub fn close_topmost_dialog(&mut self) -> bool {
        self.palette.take().is_some()
            || self.confirm.take().is_some()
            || self.workspace_editor.take().is_some()
            || self.group_editor.take().is_some()
            || self.tab_menu.take().is_some()
            || self.menu.take().is_some()
    }
}

/// Whether something other than a page should get what is typed.
pub fn wants_keyboard(core: &Core) -> bool {
    let ui = &core.ui;
    ui.palette.is_some()
        || ui.confirm.is_some()
        || ui.workspace_editor.is_some()
        || ui.group_editor.is_some()
        || ui.tab_menu.is_some()
        || ui.menu.is_some()
        || prompts::is_waiting(core)
}

/// How long animations take: no time at all for people who prefer that.
pub fn motion(core: &Core) -> f32 {
    if core.reduced_motion { 0.0 } else { MOTION }
}

pub fn show(root: &mut Ui, core: &mut Core) {
    let ctx = root.ctx().clone();
    kit::apply_style(&ctx, core.palette);
    let window = ctx.viewport_rect();
    core.ui.on_window_handle = false;
    core.ui.address = None;
    if core.is_chrome_docked() {
        let top = Rect::from_min_size(window.min, egui::vec2(window.width(), core.top_height()));
        in_rect(root, "top", top, |ui| show_top(ui, core));
        if !core.tabs_on_top() {
            let sidebar = Rect::from_min_max(
                top.left_bottom(),
                egui::pos2(core.page_area().left(), window.bottom()),
            );
            in_rect(root, "sidebar", sidebar, |ui| sidebar::show(ui, core));
        }
    } else {
        reveal_chrome(&ctx, core, window);
    }

    show_panes(root, core);
    drawer::show(&ctx, core, window);
    prompts::show(&ctx, core, window);
    toolbar::show_status(&ctx, core);
    toolbar::show_find(&ctx, core);
    toolbar::show_toasts(&ctx, core, window);
    menu::show(&ctx, core, window);
    menu::show_tab_menu(&ctx, core);
    menu::show_group_editor(&ctx, core);
    sidebar::show_editor(&ctx, core);
    palette::show(&ctx, core, window);

    if let Some(text) = core.ui.copy.take() {
        ctx.copy_text(text);
    }
    set_page_cursor(&ctx, core);
}

/// The rows above the page: tabs, the toolbar, and bookmarks.
fn show_top(ui: &mut Ui, core: &mut Core) {
    let mut left = ui.max_rect();
    let mut row = |height: f32| {
        let rect = Rect::from_min_size(left.min, egui::vec2(left.width(), height));
        left.min.y += height;
        rect
    };
    let strip = core.tabs_on_top().then(|| row(STRIP_HEIGHT));
    let toolbar = row(TOOLBAR_HEIGHT);
    let bookmarks = core.shows_bookmarks_bar().then(|| row(BOOKMARKS_HEIGHT));
    if let Some(rect) = strip {
        in_rect(ui, "strip", rect, |ui| strip::show(ui, core));
    }
    in_rect(ui, "toolbar", toolbar, |ui| toolbar::show(ui, core));
    if let Some(rect) = bookmarks {
        in_rect(ui, "bookmarks", rect, |ui| strip::show_bookmarks(ui, core));
    }
    let end = ui.max_rect().bottom();
    let across = ui.max_rect().x_range();
    if !core.spaces.tab().is_start() {
        let line = egui::Stroke::new(1.0, core.palette.line);
        ui.painter().hline(across, end - 0.5, line);
    }
    toolbar::comet(ui.painter(), core, across, end - 1.5);
}

/// Lets people move the window by a part of it, and zoom it with two clicks.
fn window_handle(ui: &Ui, core: &mut Core, rect: Rect, name: &str) {
    let handle = ui.interact(rect, Id::unique(("window handle", name)), Sense::click());
    core.ui.on_window_handle |= handle.hovered();
    if handle.double_clicked() {
        core.window.set_maximized(!core.window.is_maximized());
    }
}

/// Whether the rows above the page can be seen.
pub fn is_top_visible(core: &Core) -> bool {
    core.is_chrome_docked() || (!core.spaces.tab().fullscreen && is_top_revealed(core))
}

fn is_top_revealed(core: &Core) -> bool {
    let typing = core.ui.palette.as_ref();
    core.ui.top_revealed
        || core.ui.menu.is_some()
        || typing.is_some_and(|palette| palette.mode == Mode::Address)
}

fn in_rect(ui: &mut Ui, name: &str, rect: Rect, contents: impl FnOnce(&mut Ui)) {
    let mut child = ui.new_child(UiBuilder::new().id_salt(name).max_rect(rect));
    child.set_clip_rect(rect);
    contents(&mut child);
}

/// In focus mode, the interface comes back when the pointer reaches its edge.
fn reveal_chrome(ctx: &egui::Context, core: &mut Core, window: Rect) {
    if core.spaces.tab().fullscreen {
        return;
    }
    let time = motion(core);
    let shadow = egui::Shadow {
        offset: [0, 0],
        blur: 28,
        spread: 0,
        color: core.palette.shadow,
    };
    let sidebar = ctx.animate_bool_with_time(
        Id::unique("sidebar revealed"),
        core.ui.sidebar_revealed && !core.tabs_on_top(),
        time,
    );
    if sidebar > 0.0 {
        let rect = Rect::from_min_size(
            egui::pos2((sidebar - 1.0) * SIDEBAR_WIDTH, 0.0),
            egui::vec2(SIDEBAR_WIDTH, window.height()),
        );
        floating(ctx, "floating sidebar", rect, |ui| {
            ui.painter()
                .clone()
                .with_clip_rect(window)
                .add(shadow.as_shape(rect, CornerRadius::ZERO));
            sidebar::show(ui, core);
        });
    }
    let loading = core.spaces.tab().is_loading();
    let top = ctx.animate_bool_with_time(Id::unique("top revealed"), is_top_revealed(core), time);
    if top > 0.0 {
        let height = core.top_height();
        let rect = Rect::from_min_size(
            egui::pos2(0.0, (top - 1.0) * height),
            egui::vec2(window.width(), height),
        );
        floating(ctx, "floating top", rect, |ui| {
            ui.painter()
                .clone()
                .with_clip_rect(window)
                .add(shadow.as_shape(rect, CornerRadius::ZERO));
            show_top(ui, core);
        });
    } else if loading {
        let painter = ctx.layer_painter(LayerId::new(Order::Middle, Id::unique("lone comet")));
        toolbar::comet(&painter, core, window.x_range(), 1.5);
    }
}

fn floating(ctx: &egui::Context, name: &str, rect: Rect, contents: impl FnOnce(&mut Ui)) {
    Area::new(Id::unique(name))
        .order(Order::Middle)
        .fixed_pos(rect.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_clip_rect(rect);
            in_rect(ui, name, rect, contents);
            ui.allocate_rect(rect, Sense::hover());
        });
}

fn show_panes(root: &mut Ui, core: &mut Core) {
    let rects = core.pane_rects();
    let p = core.palette;
    let several = rects.len() > 1;
    let focused = core.spaces.tab().id;
    let mut go_to = None;
    for (id, rect) in &rects {
        let Some((_, tab)) = core.spaces.find(*id) else {
            continue;
        };
        if tab.is_start() {
            in_rect(root, "start", *rect, |ui| start::show(ui, core));
            let empty = root.interact(*rect, Id::unique(("start", id)), Sense::click());
            if empty.clicked() {
                go_to = Some(*id);
            }
        } else if tab.shows_pdf() {
            in_rect(root, &format!("pdf {}", id.0), *rect, |ui| {
                pdf::show(ui, core, *id)
            });
            let pressed = root.input(|input| input.pointer.any_pressed());
            if pressed
                && core.ui.pointer.is_some_and(|at| {
                    pane_at(root.ctx(), core, at).is_some_and(|(under, _)| under == *id)
                })
            {
                go_to = Some(*id);
            }
        } else if tab.view.is_none() {
            root.painter().rect_filled(*rect, 0.0, p.surface);
            if tab.stopped {
                let site = crate::address::site(tab.page_url());
                let middle = rect.center() - egui::vec2(0.0, rect.height() * 0.12);
                show_stopped(root, p, middle, &site);
            }
        }
        if several && *id == focused {
            // The page that the toolbar and the keyboard belong to.
            let line = Rect::from_min_size(rect.min, egui::vec2(rect.width(), 2.0));
            root.ctx()
                .layer_painter(LayerId::new(Order::Middle, Id::unique("focused pane")))
                .rect_filled(line, 0.0, p.accent);
        }
    }
    if let Some(id) = go_to.filter(|id| *id != focused) {
        core.show_tab(id);
    }
    if several {
        show_dividers(root, core, &rects);
    }
}

/// Stands in for a page that was stopped before any of it arrived.
fn show_stopped(root: &Ui, p: Palette, middle: Pos2, site: &str) {
    let painter = root.painter();
    kit::glyph(painter, middle, kit::icon::CLOSE, 30.0, p.quiet);
    let line = |down: f32, text: String, size: f32, color| {
        let at = middle + egui::vec2(0.0, down);
        painter.text(
            at,
            egui::Align2::CENTER_CENTER,
            text,
            FontId::proportional(size),
            color,
        );
    };
    line(38.0, format!("You stopped {site}"), 16.0, p.text);
    line(62.0, "Reload to try again.".to_owned(), 13.0, p.quiet);
}

fn show_dividers(root: &mut Ui, core: &mut Core, rects: &[(TabId, Rect)]) {
    let p = core.palette;
    let total: f32 = rects.iter().map(|(_, rect)| rect.width()).sum();
    for (index, pair) in rects.windows(2).enumerate() {
        let gap = Rect::from_x_y_ranges(pair[0].1.right()..=pair[1].1.left(), pair[0].1.y_range());
        let divider = root
            .interact(gap, Id::unique(("divider", index)), Sense::click_and_drag())
            .on_hover_cursor(egui::CursorIcon::ResizeHorizontal);
        root.painter().rect_filled(gap, 0.0, p.surface);
        let active = divider.hovered() || divider.dragged();
        let grip = Rect::from_center_size(gap.center(), egui::vec2(GUTTER * 0.4, 36.0));
        root.painter()
            .rect_filled(grip, 2.0, if active { p.accent } else { p.line });
        if divider.dragged() && total > 0.0 {
            let by = divider.drag_delta().x / total;
            if by != 0.0 {
                core.spaces.current_mut().drag_divider(index, by);
                core.changed();
            }
        }
        if divider.double_clicked() {
            core.spaces.current_mut().even_out();
            core.changed();
        }
    }
}

/// The pane at a position, if nothing covers it there.
fn pane_at(ctx: &egui::Context, core: &Core, position: Pos2) -> Option<(TabId, Rect)> {
    if ctx
        .layer_id_at(position)
        .is_some_and(|layer| layer.order != Order::Background)
    {
        return None;
    }
    let mut panes = core.pane_rects().into_iter();
    panes.find(|(_, rect)| rect.contains(position))
}

/// Whether a position belongs to a page rather than to the interface.
pub fn page_at(ctx: &egui::Context, core: &Core, position: Pos2) -> Option<(TabId, Rect)> {
    pane_at(ctx, core, position).filter(|(id, _)| {
        let tab = core.spaces.find(*id).map(|(_, tab)| tab);
        tab.is_some_and(|tab| tab.view.is_some() && !tab.shows_pdf())
    })
}

fn set_page_cursor(ctx: &egui::Context, core: &Core) {
    let Some(pointer) = core.ui.pointer else {
        return;
    };
    if page_at(ctx, core, pointer).is_some() && !ctx.egui_is_using_pointer() {
        ctx.set_cursor_icon(match core.ui.page_cursor {
            Some(cursor) => kit::cursor(cursor),
            None => egui::CursorIcon::None,
        });
    }
}

/// Dims what is behind something that needs an answer first.
fn veil(ctx: &egui::Context, name: &str, window: Rect, alpha: u8) -> bool {
    let response = Area::new(Id::unique(name))
        .order(Order::Foreground)
        .fixed_pos(window.min)
        .fade_in(false)
        .show(ctx, |ui| {
            let response = ui.allocate_rect(window, Sense::click());
            ui.painter()
                .rect_filled(window, 0.0, Color32::from_black_alpha(alpha));
            response
        });
    response.inner.clicked()
}

/// Where a drawer goes: over the page, against the right edge.
/// The top right corner of a page, or of what the drawer and the rows above the
/// page leave of it.
fn clear_corner(ctx: &egui::Context, core: &Core, pane: Rect) -> Pos2 {
    let mut corner = pane.right_top();
    if core.ui.drawer.is_some() {
        corner.x = corner
            .x
            .min(drawer_rect(core, ctx.content_rect(), 1.0).left());
    }
    if is_top_visible(core) {
        corner.y = corner.y.max(core.top_height());
    }
    if core.spaces.tab().shows_pdf() {
        corner.y = corner.y.max(pane.top() + pdf::BAR);
    }
    corner
}

fn drawer_rect(core: &Core, window: Rect, shown: f32) -> Rect {
    let width = DRAWER_WIDTH.min(window.width() - 32.0).max(200.0);
    let left = window.right() - width * shown;
    Rect::from_min_size(
        egui::pos2(left, core.page_area().top()),
        egui::vec2(width, core.page_area().height()),
    )
}
