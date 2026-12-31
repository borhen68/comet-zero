//! The toolbar: where you are, and what you can do there. The page hangs from
//! it, so it also shows loading, as a comet crossing the line between them.

use std::time::Instant;

use comet_engine::LoadStatus;
use egui::{
    Area, Color32, Id, Key, LayerId, Order, Painter, Pos2, Rangef, Rect, Response, Sense, Ui, Vec2,
};

use super::kit::{self, bold, icon, icon_button, regular};
use super::menu::Menu;
use super::{Drawer, motion};
use crate::commands::Command;
use crate::core::Core;
use crate::palette::Mode;
use crate::theme::Palette;

const BUTTON: f32 = 32.0;
const GAP: f32 = 2.0;

/// Fills a row from both ends with buttons.
struct Row {
    left: f32,
    right: f32,
    middle: f32,
}

impl Row {
    fn take_left(&mut self, width: f32) -> Rect {
        let rect = self.slot(self.left, width);
        self.left += width + GAP;
        rect
    }

    fn take_right(&mut self, width: f32) -> Rect {
        self.right -= width;
        let rect = self.slot(self.right, width);
        self.right -= GAP;
        rect
    }

    fn slot(&self, left: f32, width: f32) -> Rect {
        let top = self.middle - BUTTON / 2.0;
        Rect::from_min_size(egui::pos2(left, top), Vec2::new(width, BUTTON))
    }
}

fn with_keys(tip: &str, command: Command) -> String {
    let keys = command.shown_keys();
    if keys.is_empty() {
        tip.to_owned()
    } else {
        format!("{tip} ({keys})")
    }
}

pub fn show(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.raised);
    super::window_handle(ui, core, rect, "toolbar");
    let edge = if core.tabs_on_top() {
        8.0
    } else {
        core.top_inset()
    };
    let mut row = Row {
        left: rect.left() + edge,
        right: rect.right() - 8.0,
        middle: rect.center().y,
    };
    let mut run = None;

    let tab = core.spaces.tab();
    let reload = if tab.is_loading() {
        (icon::CLOSE, true, Command::Stop, "Stop loading this page")
    } else {
        let enabled = tab.view.is_some() || tab.stopped;
        (icon::RELOAD, enabled, Command::Reload, "Reload this page")
    };
    for (glyph, enabled, command, tip) in [
        (icon::BACK, tab.trail.can_go_back(), Command::Back, "Back"),
        (
            icon::FORWARD,
            tab.trail.can_go_forward(),
            Command::Forward,
            "Forward",
        ),
        reload,
    ] {
        let tip = with_keys(tip, command);
        if icon_button(ui, p, row.take_left(BUTTON), glyph, enabled, &tip).clicked() {
            run = Some(command);
        }
    }
    row.left += 4.0;

    // From the right: the menu, the workspace, and what the browser is doing.
    let slot = row.take_right(BUTTON);
    core.ui.menu_button = slot;
    if core.ui.menu == Some(Menu::Main) {
        ui.painter().circle_filled(slot.center(), 15.0, p.hover);
    }
    if icon_button(ui, p, slot, icon::MORE, true, "Menu").clicked() {
        toggle(core, Menu::Main);
    }
    if core.is_private() {
        let slot = row.take_right(BUTTON);
        ui.painter().circle_filled(slot.center(), 12.5, p.selected);
        kit::glyph(ui.painter(), slot.center(), icon::PRIVATE, 16.0, p.accent);
    } else {
        let slot = row.take_right(BUTTON);
        core.ui.workspace_button = slot;
        if show_workspace(ui, core, slot).clicked() {
            toggle(core, Menu::Workspaces);
        }
    }
    row.right -= 4.0;
    let slot = row.take_right(BUTTON);
    let tip = with_keys("Downloads", Command::Downloads);
    if icon_button(ui, p, slot, icon::DOWNLOAD, true, &tip).clicked() {
        run = Some(Command::Downloads);
    }
    show_download_progress(ui, core, slot);
    if show_shield(ui, core, &mut row) {
        run = Some(Command::Privacy);
    }
    row.right -= 4.0;

    let address = Rect::from_min_max(
        egui::pos2(row.left, row.middle - 16.0),
        egui::pos2(row.right.max(row.left + 80.0), row.middle + 16.0),
    );
    core.ui.address = Some(address);
    // While it is being typed into, the palette draws it.
    let typing = core.ui.palette.as_ref();
    if typing.is_none_or(|palette| palette.mode != Mode::Address)
        && let Some(command) = show_address(ui, core, address)
    {
        run = Some(command);
    }
    if let Some(command) = run {
        core.run(command);
    }
}

fn toggle(core: &mut Core, menu: Menu) {
    core.ui.menu = (core.ui.menu != Some(menu)).then_some(menu);
}

/// The workspace as a coloured disc with its first letter.
fn show_workspace(ui: &Ui, core: &Core, slot: Rect) -> Response {
    let p = core.palette;
    let workspace = core.spaces.current();
    let response = ui.interact(slot, Id::unique("workspace button"), Sense::click());
    let tip = format!("Workspace: {}", workspace.name);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    if response.hovered() || response.has_focus() || core.ui.menu == Some(Menu::Workspaces) {
        ui.painter().circle_filled(slot.center(), 16.0, p.hover);
    }
    ui.painter().circle_filled(slot.center(), 12.0, p.accent);
    let letter: String = workspace
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_default();
    ui.painter().text(
        slot.center(),
        egui::Align2::CENTER_CENTER,
        letter,
        bold(12.5),
        p.on_accent(),
    );
    response.on_hover_text(tip)
}

/// How much was blocked on this page.
fn show_shield(ui: &Ui, core: &Core, row: &mut Row) -> bool {
    let p = core.palette;
    let tab = core.spaces.tab();
    let (Some(view), Some(host)) = (&tab.view, core.current_host()) else {
        return false;
    };
    let on = core.guard.is_on_for(&host);
    let count = core.guard.blocked_count(view.id());
    let text = match (on, count) {
        (false, _) => "off".to_owned(),
        (true, 0) => String::new(),
        (true, count) => count.to_string(),
    };
    let galley = kit::line(ui.painter(), &text, bold(12.0), p.quiet, 60.0);
    let extra = if text.is_empty() {
        0.0
    } else {
        galley.size().x + 6.0
    };
    let slot = row.take_right(BUTTON + extra);
    let response = ui.interact(slot, Id::unique("shield"), Sense::click());
    let tip = if on {
        format!("{count} ads and trackers blocked on this page")
    } else {
        "Blocking is off on this site".to_owned()
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &tip));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(slot, BUTTON / 2.0, p.hover);
    }
    let glyph = if on { icon::SHIELD } else { icon::SHIELD_OFF };
    let center = egui::pos2(slot.left() + BUTTON / 2.0, slot.center().y);
    kit::glyph(ui.painter(), center, glyph, 18.0, p.quiet);
    let at = egui::pos2(
        slot.left() + BUTTON - 4.0,
        slot.center().y - galley.size().y / 2.0,
    );
    ui.painter().galley(at, galley, p.quiet);
    response.on_hover_text(tip).clicked()
}

/// Where this is. Everything in the field that can be pressed is about the page.
fn show_address(ui: &mut Ui, core: &Core, rect: Rect) -> Option<Command> {
    let p = core.palette;
    let mut run = None;
    let response = ui
        .interact(rect, Id::unique("address"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::Text);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            format!("Address: {}", core.spaces.tab().page_url()),
        )
    });
    let fill = if response.hovered() || response.has_focus() {
        crate::theme::mix(p.field, p.text, 0.04)
    } else {
        p.field
    };
    ui.painter().rect_filled(rect, 16.0, fill);
    if response.clicked() {
        run = Some(Command::Address);
    }
    let tab = core.spaces.tab();
    let mut inner = rect.shrink2(Vec2::new(14.0, 0.0));
    if tab.is_start() {
        let center = egui::pos2(rect.left() + 20.0, rect.center().y);
        kit::glyph(ui.painter(), center, icon::SEARCH, 16.0, p.quiet);
        inner.min.x = rect.left() + 40.0;
        let hint = hint(core);
        kit::text(ui.painter(), inner, &hint, regular(14.0), p.quiet);
        return run;
    }

    let mut row = Row {
        left: rect.left() + 3.0,
        right: rect.right() - 3.0,
        middle: rect.center().y,
    };
    let mut button = |ui: &mut Ui, slot: Rect, glyph, command, tip: &str| {
        let tip = with_keys(tip, command);
        let slot = Rect::from_center_size(slot.center(), Vec2::splat(26.0));
        if icon_button(ui, p, slot, glyph, true, &tip).clicked() {
            run = Some(command);
        }
        slot
    };
    let url = tab.page_url();
    let insecure = url.scheme() == "http" && !is_local(url);
    let (glyph, tip) = match url.scheme() {
        "https" => (icon::LOCK, "The connection is encrypted. About this site"),
        "http" if insecure => (icon::WARNING, "Not encrypted. About this site"),
        _ => (icon::GLOBE, "About this page"),
    };
    button(ui, row.take_left(26.0), glyph, Command::Privacy, tip);

    let marked = core.is_bookmarked(url);
    let tip = if marked {
        "Remove bookmark"
    } else {
        "Bookmark this page"
    };
    let star = button(ui, row.take_right(26.0), icon::STAR, Command::Bookmark, tip);
    if marked {
        kit::star(ui.painter(), star.center(), 7.6, p.accent);
    }
    if tab.readable || tab.reading.is_some() {
        let slot = row.take_right(26.0);
        let tip = if tab.reading.is_some() {
            ui.painter().circle_filled(slot.center(), 13.0, p.selected);
            "Leave reader mode"
        } else {
            "Reader mode"
        };
        button(ui, slot, icon::BOOK, Command::Reader, tip);
    }
    if (tab.zoom - 1.0).abs() > f32::EPSILON {
        let text = format!("{:.0}%", tab.zoom * 100.0);
        let galley = kit::line(ui.painter(), &text, regular(12.5), p.text, 60.0);
        let slot = row
            .take_right(galley.size().x + 18.0)
            .shrink2(Vec2::new(0.0, 4.0));
        let reset = ui.interact(slot, Id::unique("zoom"), Sense::click());
        reset.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Reset zoom"));
        let fill = if reset.hovered() { p.selected } else { p.hover };
        ui.painter().rect_filled(slot, 12.0, fill);
        let at = slot.center() - galley.size() / 2.0;
        ui.painter().galley(at, galley, p.text);
        if reset.on_hover_text("Reset zoom").clicked() {
            run = Some(Command::ZoomReset);
        }
    }

    inner.min.x = row.left + 4.0;
    inner.max.x = row.right - 4.0;
    show_location(ui, p, tab, inner, insecure);
    run
}

/// The site stands out from the rest of the address, because it is the part
/// that says who is asking.
fn show_location(ui: &Ui, p: Palette, tab: &crate::tabs::Tab, inner: Rect, insecure: bool) {
    let painter = ui.painter_at(inner);
    let mut left = inner.left();
    let mut write = |text: &str, font, ink| {
        let area = inner.with_min_x(left);
        left += kit::text(&painter, area, text, font, ink);
    };
    if tab.reading.is_some() {
        write("Reader   ", bold(13.5), p.accent);
    }
    if insecure {
        write("Not secure   ", bold(13.5), p.warning);
    }
    let url = tab.page_url();
    let host = match url.host_str() {
        Some(host) => host.strip_prefix("www.").unwrap_or(host).to_owned(),
        None => format!("{}:", url.scheme()),
    };
    write(&host, regular(14.0), p.text);
    let port = url
        .port()
        .map(|port| format!(":{port}"))
        .unwrap_or_default();
    let path = match (url.path(), url.query()) {
        ("/", None) => String::new(),
        (path, None) => path.to_owned(),
        (path, Some(query)) => format!("{path}?{query}"),
    };
    write(&format!("{port}{path}"), regular(14.0), p.quiet);
}

pub fn hint(core: &Core) -> String {
    format!("Search {} or type an address", core.settings.search.name())
}

/// Where the link under the pointer leads, in the corner it cannot cover.
pub fn show_status(ctx: &egui::Context, core: &Core) {
    let Some(status) = core.status.as_deref().filter(|text| !text.is_empty()) else {
        return;
    };
    let p = core.palette;
    let page = core.page_area();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("status")));
    let galley = kit::line(&painter, status, regular(12.5), p.quiet, page.width() * 0.5);
    let size = galley.size() + Vec2::new(20.0, 10.0);
    let rect = Rect::from_min_size(page.left_bottom() - Vec2::new(0.0, size.y), size);
    let corners = egui::CornerRadius {
        ne: 6,
        ..egui::CornerRadius::ZERO
    };
    painter.rect_filled(rect, corners, p.raised);
    let stroke = egui::Stroke::new(1.0, p.line);
    painter.rect_stroke(rect, corners, stroke, egui::StrokeKind::Inside);
    painter.galley(rect.min + Vec2::new(10.0, 5.0), galley, p.quiet);
}

fn is_local(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(name)) => name == "localhost" || name.ends_with(".localhost"),
        Some(url::Host::Ipv4(address)) => address.is_loopback(),
        Some(url::Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

fn show_download_progress(ui: &Ui, core: &Core, button: Rect) {
    let mut active = core.downloads.active().peekable();
    if active.peek().is_none() {
        return;
    }
    let p = core.palette;
    let fractions: Vec<f32> = active.filter_map(|transfer| transfer.fraction()).collect();
    let done = if fractions.is_empty() {
        0.3
    } else {
        fractions.iter().sum::<f32>() / fractions.len() as f32
    };
    let track = Rect::from_min_size(
        egui::pos2(button.left() + 6.0, button.bottom() - 4.0),
        Vec2::new(button.width() - 12.0, 2.5),
    );
    ui.painter().rect_filled(track, 1.2, p.line);
    let filled = Rect::from_min_size(track.min, Vec2::new(track.width() * done, track.height()));
    ui.painter().rect_filled(filled, 1.2, p.accent);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(100));
}

/// Loading: a comet that slows down as it goes, because nobody can know how
/// far there is left, and that leaves at once when the page is there.
pub fn comet(painter: &Painter, core: &Core, across: Rangef, y: f32) {
    let ctx = painter.ctx();
    let tab = core.spaces.tab();
    let loading = tab.is_loading();
    let id = Id::unique("comet");
    let visible = ctx.animate_bool_with_time(id.with(tab.id.0), loading, motion(core));
    if visible <= 0.0 {
        return;
    }
    let seconds = tab.load_started.elapsed().as_secs_f32();
    let mut progress = 0.9 * (1.0 - (-seconds / 2.4).exp());
    if tab.load == LoadStatus::HeadParsed {
        progress = progress.max(0.45 + progress / 2.0);
    }
    if !loading {
        progress += (1.0 - progress) * (1.0 - visible);
    }
    let progress = ctx.animate_value_with_time(id.with((tab.id.0, "at")), progress, motion(core));
    let head = egui::pos2(egui::lerp(across, progress), y);
    let length = (across.span() * 0.28).min(head.x - across.min);
    let color = core.palette.accent.gamma_multiply(visible);
    tail(painter, head, Vec2::new(-1.0, 0.0), length, 2.4, color);
    painter.circle_filled(head, 2.6, color);
    if core.reduced_motion {
        ctx.request_repaint_after(std::time::Duration::from_millis(500));
    } else {
        ctx.request_repaint();
    }
}

/// A tail that narrows and fades towards its end.
pub fn tail(painter: &Painter, head: Pos2, along: Vec2, length: f32, width: f32, color: Color32) {
    let side = along.rot90() * (width / 2.0);
    let end = head + along * length;
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(head + side, color);
    mesh.colored_vertex(head - side, color);
    mesh.colored_vertex(end, Color32::TRANSPARENT);
    mesh.add_triangle(0, 1, 2);
    painter.add(mesh);
}

/// Find in page: a small bar at the top of the page.
pub fn show_find(ctx: &egui::Context, core: &mut Core) {
    if core.ui.find.is_none() {
        return;
    }
    let p = core.palette;
    let focused = core.spaces.tab().id;
    let Some((_, pane)) = core.pane_rects().into_iter().find(|(id, _)| *id == focused) else {
        return;
    };
    let mut step = None;
    let mut close = false;
    Area::new(Id::unique("find"))
        .order(Order::Foreground)
        .pivot(egui::Align2::RIGHT_TOP)
        .fixed_pos(super::clear_corner(ctx, core, pane) + Vec2::new(-16.0, 8.0))
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(6).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    let Some(find) = &mut core.ui.find else {
                        return;
                    };
                    ui.add_space(8.0);
                    let field = ui.add_sized(
                        [220.0, 28.0],
                        kit::field(&mut find.text, "Find in page", p, 14.0)
                            .align(egui::Align2::LEFT_CENTER),
                    );
                    if std::mem::take(&mut find.take_focus) {
                        field.request_focus();
                        kit::select_all(ui.ctx(), field.id, &find.text);
                    }
                    if field.changed() {
                        find.found = None;
                        step = Some(0);
                    }
                    if ui.input(|input| input.key_pressed(Key::Enter)) {
                        let back = ui.input(|input| input.modifiers.shift);
                        step = Some(if back { -1 } else { 1 });
                        field.request_focus();
                    }
                    let (label, ink) = match &find.found {
                        _ if find.text.is_empty() => (String::new(), p.quiet),
                        Some(found) if found.count == 0 => ("Not found".to_owned(), p.warning),
                        Some(found) => (format!("{} of {}", found.current, found.count), p.quiet),
                        None => (String::new(), p.quiet),
                    };
                    let (slot, _) = ui.allocate_exact_size(Vec2::new(72.0, 28.0), Sense::hover());
                    kit::text(ui.painter(), slot, &label, regular(13.0), ink);
                    for (glyph, by, tip) in [
                        (icon::UP, -1, "Previous match (Shift+Enter)"),
                        (icon::OPEN, 1, "Next match (Enter)"),
                    ] {
                        let (slot, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                        if icon_button(ui, p, slot, glyph, true, tip).clicked() {
                            step = Some(by);
                        }
                    }
                    let (slot, _) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::hover());
                    close = icon_button(ui, p, slot, icon::CLOSE, true, "Close (Esc)").clicked();
                });
            });
        });
    if close {
        core.close_find();
    } else if let Some(step) = step
        && let Some(text) = core.ui.find.as_ref().map(|find| find.text.clone())
    {
        core.find(&text, step);
    }
}

pub fn show_toasts(ctx: &egui::Context, core: &mut Core, window: Rect) {
    if core.toasts.is_empty() {
        return;
    }
    let p = core.palette;
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("toasts")));
    let page = core.page_area();
    let mut bottom = window.bottom() - 18.0;
    for toast in core.toasts.iter().rev() {
        let age = toast.born.elapsed().as_secs_f32();
        let left = toast
            .until
            .saturating_duration_since(Instant::now())
            .as_secs_f32();
        let time = motion(core).max(f32::EPSILON);
        let shown = (age / time).min(left / time).clamp(0.0, 1.0);
        let galley = kit::line(&painter, &toast.text, regular(13.5), p.text, 520.0);
        let size = galley.size() + Vec2::new(28.0, 18.0);
        let min = egui::pos2(
            page.center().x - size.x / 2.0,
            bottom - size.y + (1.0 - shown) * 10.0,
        );
        let rect = Rect::from_min_size(min, size);
        let shadow = egui::Shadow {
            offset: [0, 4],
            blur: 18,
            spread: 0,
            color: p.shadow.gamma_multiply(shown),
        };
        painter.add(shadow.as_shape(rect, egui::CornerRadius::same(8)));
        painter.rect_filled(rect, 8.0, p.raised.gamma_multiply(shown));
        let stroke = egui::Stroke::new(1.0, p.line.gamma_multiply(shown));
        painter.rect_stroke(rect, 8.0, stroke, egui::StrokeKind::Inside);
        painter.galley_with_override_text_color(
            rect.min + Vec2::new(14.0, 9.0),
            galley,
            p.text.gamma_multiply(shown),
        );
        bottom = rect.top() - 8.0;
        if shown < 1.0 {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs_f32((left - time).max(0.01)));
        }
    }
}

impl Drawer {
    pub fn title(self) -> &'static str {
        match self {
            Self::History => "History",
            Self::Bookmarks => "Bookmarks",
            Self::Downloads => "Downloads",
            Self::TimeTravel => "Time travel",
            Self::Privacy => "Privacy",
            Self::Settings => "Settings",
            Self::Shortcuts => "Keyboard",
        }
    }
}
