//! The tabs in a row along the top of the window, and the bookmarks bar.

use egui::{Color32, CornerRadius, Id, Painter, Rect, Sense, Stroke, Ui, Vec2};
use url::Url;

use super::kit::{self, bold, icon, icon_button, regular};
use super::motion;
use crate::commands::Command;
use crate::core::Core;
use crate::tabs::{GroupId, TabId};
use crate::theme::{Palette, mix};

/// From the top of the window to the top of a tab.
const ABOVE: f32 = 6.0;
const WIDEST: f32 = 232.0;
const NARROWEST: f32 = 44.0;
const PINNED: f32 = 44.0;
const ROUND: f32 = 10.0;
const BUTTON: f32 = 28.0;
/// Kept free to the right of the tabs, so that the window can always be moved.
const HANDLE: f32 = 44.0;
/// The most room for the name of a group, and the least for one without.
const WIDEST_NAME: f32 = 130.0;
const DOT: f32 = 16.0;
const AROUND_CHIP: f32 = 5.0;

/// What the row shows, copied so that clicks can change the tabs. Places are
/// counted from where the row starts.
struct Row {
    cells: Vec<Cell>,
    chips: Vec<Chip>,
    total: f32,
}

/// The label in front of a group of tabs.
struct Chip {
    id: GroupId,
    name: String,
    label: String,
    color: Color32,
    ink: Color32,
    collapsed: bool,
    start: f32,
    width: f32,
    members: usize,
}

struct Cell {
    id: TabId,
    group: Option<GroupId>,
    start: f32,
    label: String,
    host: String,
    address: String,
    pinned: bool,
    asleep: bool,
    loading: bool,
    /// Whether it can be heard, or has been muted.
    speaker: bool,
    muted: bool,
    current: bool,
    shown: bool,
    width: f32,
}

pub fn show(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.frame);
    super::window_handle(ui, core, rect, "tab strip");

    let mut left = rect.left() + core.top_inset();
    if core.is_private() {
        let badge = Rect::from_min_size(
            egui::pos2(left, rect.center().y - 12.0),
            Vec2::new(82.0, 24.0),
        );
        ui.painter().rect_filled(badge, 12.0, p.selected);
        let glyph = egui::pos2(badge.left() + 15.0, badge.center().y);
        kit::glyph(ui.painter(), glyph, icon::PRIVATE, 15.0, p.accent);
        let text = badge.with_min_x(badge.left() + 28.0);
        kit::text(ui.painter(), text, "Private", bold(12.5), p.text);
        left = badge.right() + 8.0;
    }
    let search = Rect::from_center_size(
        egui::pos2(rect.right() - 22.0, rect.center().y + 1.0),
        Vec2::splat(BUTTON),
    );
    let tip = format!("Search tabs ({})", Command::SearchTabs.shown_keys());
    if icon_button(ui, p, search, icon::OPEN, true, &tip).clicked() {
        core.run(Command::SearchTabs);
    }

    let room = (search.left() - left - BUTTON - HANDLE).max(NARROWEST);
    let tabs = lay_out(ui, core, rect, room);
    let total = tabs.total;
    let offset = scroll(ui, core, &tabs, rect, room);
    let row = Rect::from_min_max(
        egui::pos2(left, rect.top()),
        egui::pos2(left + room.min(total) + ROUND, rect.bottom()),
    );
    show_row(ui, core, &tabs, row, offset);

    let end = ui.ctx().animate_value_with_time(
        Id::unique("end of the tabs"),
        left + total.min(room),
        motion(core),
    );
    let plus = Rect::from_center_size(
        egui::pos2(end + 8.0 + BUTTON / 2.0, rect.center().y + 1.0),
        Vec2::splat(BUTTON),
    );
    let tip = format!("New tab ({})", Command::NewTab.shown_keys());
    if icon_button(ui, p, plus, icon::PLUS, true, &tip).clicked() {
        core.run(Command::NewTab);
    }
}

fn lay_out(ui: &Ui, core: &mut Core, strip: Rect, room: f32) -> Row {
    let dark = core.palette.dark;
    let workspace = core.spaces.current();
    let mut chips: Vec<Chip> = workspace
        .groups
        .iter()
        .map(|group| {
            let look = Palette::new(dark, group.accent, false);
            let ink = look.on_accent();
            let name = kit::line(ui.painter(), &group.name, bold(12.0), ink, WIDEST_NAME);
            let width = if group.name.is_empty() {
                DOT
            } else {
                name.size().x + 18.0
            };
            Chip {
                id: group.id,
                name: group.name.clone(),
                label: workspace.group_label(group),
                color: look.accent,
                ink,
                collapsed: group.collapsed,
                start: 0.0,
                width: width + 2.0 * AROUND_CHIP,
                members: workspace.members(group.id).len(),
            }
        })
        .collect();
    let pinned = workspace.pinned();
    let folded = workspace.tabs.iter().filter(|tab| workspace.is_folded(tab));
    let others = (workspace.tabs.len() - pinned - folded.count()).max(1);
    let taken = pinned as f32 * PINNED + chips.iter().map(|chip| chip.width).sum::<f32>();
    let share = (room - taken) / others as f32;
    // While tabs are being closed one after the other, the next cross stays
    // under the pointer.
    let near = ui
        .input(|input| input.pointer.latest_pos())
        .is_some_and(|pointer| strip.contains(pointer));
    let kept = core.ui.kept_width.filter(|_| near);
    let width = kept.unwrap_or(share).min(share.max(NARROWEST));
    let width = width.clamp(NARROWEST, WIDEST);
    let current = workspace.current_id();
    let mut cells = Vec::with_capacity(workspace.tabs.len());
    let mut total = 0.0;
    let mut group = None;
    for tab in &workspace.tabs {
        if tab.group != group {
            group = tab.group;
            if let Some(chip) = chips.iter_mut().find(|chip| Some(chip.id) == group) {
                chip.start = total;
                total += chip.width;
            }
        }
        if workspace.is_folded(tab) {
            continue;
        }
        let width = if tab.pinned { PINNED } else { width };
        cells.push(Cell {
            id: tab.id,
            group: tab.group,
            start: total,
            label: tab.label(),
            host: tab.page_url().host_str().unwrap_or_default().to_owned(),
            address: crate::address::site(tab.page_url()),
            pinned: tab.pinned,
            asleep: tab.is_asleep(),
            loading: tab.is_loading(),
            speaker: tab.is_sounding() || tab.muted,
            muted: tab.muted,
            current: tab.id == current,
            shown: workspace.is_shown(tab.id),
            width,
        });
        total += width;
    }
    core.ui.kept_width = kept;
    Row {
        cells,
        chips,
        total,
    }
}

/// How far the row is scrolled, for when there are more tabs than fit.
fn scroll(ui: &Ui, core: &mut Core, tabs: &Row, strip: Rect, room: f32) -> f32 {
    let most = (tabs.total - room).max(0.0);
    let mut offset = core.ui.strip_offset;
    if ui.rect_contains_pointer(strip) {
        let by = ui.input(|input| input.smooth_scroll_delta());
        offset -= if by.x.abs() > by.y.abs() { by.x } else { by.y };
    }
    if let Some(cell) = tabs.cells.iter().find(|cell| cell.current)
        && core.ui.strip_follows != Some(cell.id)
    {
        core.ui.strip_follows = Some(cell.id);
        offset = offset.clamp(cell.start + cell.width - room, cell.start.max(0.0));
    }
    core.ui.strip_offset = offset.clamp(0.0, most);
    core.ui.strip_offset
}

fn show_row(ui: &mut Ui, core: &mut Core, tabs: &Row, row: Rect, offset: f32) {
    let cells = &tabs.cells;
    let ctx = ui.ctx().clone();
    let pointer = ctx.input(|input| input.pointer.latest_pos());
    let dragged = core.ui.dragged;
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt("tabs").max_rect(row));
    let ui = &mut child;
    ui.set_clip_rect(row.expand2(Vec2::new(ROUND, 0.0)));

    // Where every tab is right now, on its way to where it belongs.
    let start = row.left() - offset;
    let mut places: Vec<Rect> = Vec::with_capacity(cells.len());
    for cell in cells {
        let id = Id::unique(("place of tab", cell.id));
        let held = (dragged == Some(cell.id)).then_some(pointer).flatten();
        let (left, time) = match held {
            Some(pointer) => {
                let most = (row.right() - ROUND - cell.width).max(row.left());
                let left = (pointer.x - core.ui.grabbed_at).clamp(row.left(), most);
                (left, 0.0)
            }
            None => (start + cell.start, motion(core)),
        };
        let left = ctx.animate_value_with_time(id, left, time);
        let width = ctx.animate_value_with_time(id.with("width"), cell.width, motion(core));
        places.push(Rect::from_min_max(
            egui::pos2(left, row.top() + ABOVE),
            egui::pos2(left + width, row.bottom()),
        ));
    }

    let mut outcome = None;
    let hovered: Vec<bool> = places
        .iter()
        .map(|place| {
            dragged.is_none()
                && pointer.is_some_and(|at| place.contains(at) && row.contains(at))
                && ui.rect_contains_pointer(*place)
        })
        .collect();
    // The tab in front overlaps its neighbours, so it comes last.
    let (behind, front): (Vec<usize>, Vec<usize>) =
        (0..cells.len()).partition(|index| !cells[*index].current);
    let count = behind.len();
    for (turn, index) in behind.into_iter().chain(front).enumerate() {
        if turn == count {
            show_chips(ui, core, tabs, &places, row, start);
        }
        let cell = &cells[index];
        let plain = |index: usize| !cells[index].current && !hovered[index];
        let ruled = index + 1 < cells.len()
            && plain(index)
            && plain(index + 1)
            && cell.group == cells[index + 1].group;
        let chip = tabs.chips.iter().find(|chip| Some(chip.id) == cell.group);
        let color = chip.map(|chip| chip.color);
        let answer = show_cell(ui, core, cell, places[index], hovered[index], ruled, color);
        outcome = outcome.or(answer);
    }

    match outcome {
        Some(Outcome::Show(id)) => core.show_tab(id),
        Some(Outcome::Close(id, width)) => {
            core.ui.kept_width = Some(width);
            core.close_tab(id);
        }
        None => {}
    }
    drag(ui, core, tabs, &places, row, offset);
}

/// The labels of the groups, and the lines that hold their tabs together.
fn show_chips(ui: &Ui, core: &mut Core, tabs: &Row, places: &[Rect], row: Rect, start: f32) {
    let painter = ui.painter();
    for chip in &tabs.chips {
        let id = Id::unique(("place of group", chip.id));
        let left = ui
            .ctx()
            .animate_value_with_time(id, start + chip.start, motion(core));
        let middle = (row.top() + ABOVE + row.bottom() - 5.0) / 2.0;
        let pill = Rect::from_min_max(
            egui::pos2(left + AROUND_CHIP, middle - 10.0),
            egui::pos2(left + chip.width - AROUND_CHIP, middle + 10.0),
        );
        let last = tabs
            .cells
            .iter()
            .zip(places)
            .filter(|(cell, _)| cell.group == Some(chip.id))
            .map(|(_, place)| place.right())
            .reduce(f32::max);
        if let Some(last) = last {
            let y = row.bottom() - 1.0;
            let line = Stroke::new(2.0, chip.color);
            painter.hline(pill.left()..=last - 4.0, y, line);
        }
        let response = ui.interact(pill, id.with("chip"), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, !chip.collapsed, &chip.label)
        });
        if chip.name.is_empty() {
            let size = if response.hovered() { 7.5 } else { 6.5 };
            painter.circle_filled(pill.center(), size, chip.color);
        } else {
            let fill = if response.hovered() {
                mix(chip.color, chip.ink, 0.15)
            } else {
                chip.color
            };
            painter.rect_filled(pill, 7.0, fill);
            let name = kit::line(painter, &chip.name, bold(12.0), chip.ink, WIDEST_NAME);
            painter.galley(pill.center() - name.size() / 2.0, name, chip.ink);
        }
        if response.has_focus() {
            let around = pill.expand(2.0);
            let ring = Stroke::new(1.5, core.palette.text);
            painter.rect_stroke(around, 9.0, ring, egui::StrokeKind::Outside);
        }
        if let Some(editor) = &mut core.ui.group_editor
            && editor.id == chip.id
        {
            editor.at = Some(egui::pos2(pill.left(), row.bottom() + 4.0));
        }
        if response.clicked() {
            core.toggle_group(chip.id);
        } else if response.secondary_clicked()
            && let Some(group) = core.spaces.current().group(chip.id)
        {
            core.ui.edit_group(group);
        }
        let count = match chip.members {
            1 => "1 tab".to_owned(),
            count => format!("{count} tabs"),
        };
        let what = if chip.collapsed { "Show" } else { "Hide" };
        response.on_hover_text(format!("{what} {count}. Right-click to edit the group."));
    }
}

enum Outcome {
    Show(TabId),
    /// With the width that the other tabs should keep for now.
    Close(TabId, f32),
}

fn show_cell(
    ui: &mut Ui,
    core: &mut Core,
    cell: &Cell,
    rect: Rect,
    hovered: bool,
    ruled: bool,
    group: Option<Color32>,
) -> Option<Outcome> {
    let p = core.palette;
    let response = ui.interact(rect, Id::unique(("tab", cell.id)), Sense::click_and_drag());
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::Tab, true, cell.current, &cell.label)
    });
    let painter = ui.painter().clone();
    let inside = Rect::from_min_max(rect.min, rect.max - Vec2::new(0.0, 5.0));
    let behind = if cell.current {
        raised_tab(&painter, rect, p.raised, group);
        p.raised
    } else if hovered || cell.shown {
        let fill = mix(p.frame, p.raised, if hovered { 0.55 } else { 0.35 });
        painter.rect_filled(inside.shrink2(Vec2::new(2.0, 0.0)), 8.0, fill);
        fill
    } else {
        p.frame
    };
    if ruled {
        let line = Stroke::new(1.0, mix(p.frame, p.quiet, 0.45));
        painter.vline(
            rect.right(),
            inside.center().y - 8.0..=inside.center().y + 8.0,
            line,
        );
    }

    let compact = cell.pinned || rect.width() < 64.0;
    let crossed = !cell.pinned && if compact { cell.current } else { true };
    let mut icon_at = egui::pos2(rect.left() + 20.0, inside.center().y);
    if compact {
        icon_at.x = rect.center().x;
    }
    if !(compact && crossed) {
        let tile = Rect::from_center_size(icon_at, Vec2::splat(16.0));
        if cell.loading {
            let time = if core.reduced_motion {
                0.0
            } else {
                ui.ctx().request_repaint();
                ui.input(|input| input.time) as f32
            };
            super::sidebar::orbit(&painter, icon_at, p, time);
        } else {
            let texture = core.icon(ui.ctx(), &cell.host);
            let name = cell.host.strip_prefix("www.").unwrap_or(&cell.host);
            kit::site_icon(&painter, tile, texture, name, p, cell.asleep);
        }
    }

    let mut closed = response.middle_clicked();
    let mut on_cross = false;
    if crossed {
        let center = if compact {
            icon_at
        } else {
            egui::pos2(rect.right() - 17.0, inside.center().y)
        };
        let button = Rect::from_center_size(center, Vec2::splat(20.0));
        let cross = ui.interact(button, Id::unique(("close", cell.id)), Sense::click());
        cross.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Close tab"));
        on_cross = cross.hovered();
        if on_cross {
            painter.circle_filled(center, 9.5, mix(behind, p.text, 0.14));
        }
        let ink = if cell.current || hovered {
            p.text
        } else {
            p.quiet
        };
        kit::glyph(&painter, center, icon::CLOSE, 12.0, ink);
        closed |= cross.clicked();
    }
    // After the cross, which it overlaps on a narrow tab, so that it gets the click.
    let mut on_speaker = false;
    if cell.speaker {
        let (center, size) = if compact {
            (icon_at + Vec2::new(10.0, -6.0), 11.0)
        } else {
            (egui::pos2(rect.right() - 38.0, inside.center().y), 14.0)
        };
        if compact {
            painter.circle_filled(center, 8.0, behind);
        }
        let id = Id::unique(("speaker", cell.id));
        let speaker = kit::speaker(ui, p, id, center, size, cell.muted);
        on_speaker = speaker.hovered();
        if speaker.clicked() {
            core.toggle_muted(cell.id);
        }
    }
    if !compact {
        let label = Rect::from_min_max(
            egui::pos2(rect.left() + 35.0, inside.top()),
            egui::pos2(
                rect.right() - if cell.speaker { 50.0 } else { 29.0 },
                inside.bottom(),
            ),
        );
        let ink = if cell.current { p.text } else { p.quiet };
        kit::fading_text(&painter, label, &cell.label, regular(12.5), ink, behind);
    }

    if response.secondary_clicked() {
        let at = response
            .interact_pointer_pos()
            .unwrap_or(rect.left_bottom());
        core.ui.tab_menu = Some((cell.id, at));
    }
    let on_button = on_cross || on_speaker;
    if response.drag_started()
        && !on_button
        && let Some(origin) = ui.input(|input| input.pointer.press_origin())
    {
        core.ui.dragged = Some(cell.id);
        core.ui.grabbed_at = origin.x - rect.left();
    }
    let pressed = hovered && !on_button && ui.input(|input| input.pointer.primary_pressed());
    if core.ui.dragged.is_none() && core.ui.tab_menu.is_none() && !on_button {
        response.on_hover_ui(|ui| {
            ui.set_max_width(280.0);
            ui.label(
                egui::RichText::new(&cell.label)
                    .font(bold(13.0))
                    .color(p.text),
            );
            if !cell.host.is_empty() {
                let address = egui::RichText::new(&cell.address);
                ui.label(address.font(regular(12.5)).color(p.quiet));
            }
            if cell.asleep {
                let note = egui::RichText::new("Asleep to save memory");
                ui.label(note.font(regular(12.5)).color(p.quiet));
            }
        });
    }
    if closed {
        Some(Outcome::Close(cell.id, rect.width()))
    } else {
        pressed.then_some(Outcome::Show(cell.id))
    }
}

/// The tab in front: round at the top, and flaring out into the toolbar. In a
/// group it has the colour of that around it.
fn raised_tab(painter: &Painter, rect: Rect, fill: Color32, group: Option<Color32>) {
    let round = ROUND as u8;
    let corners = CornerRadius {
        nw: round,
        ne: round,
        sw: 0,
        se: 0,
    };
    painter.rect_filled(rect, corners, fill);
    let mut outline = Vec::new();
    for (corner, side) in [(rect.left_bottom(), -1.0), (rect.right_bottom(), 1.0)] {
        // Everything between the corner and a quarter of a circle.
        let center = corner + Vec2::new(side * ROUND, -ROUND);
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(corner, fill);
        const STEPS: u32 = 12;
        let mut arc = Vec::with_capacity(STEPS as usize + 1);
        for step in 0..=STEPS {
            let angle = step as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            let at = center + Vec2::new(-side * angle.cos(), angle.sin()) * ROUND;
            mesh.colored_vertex(at, fill);
            arc.push(at);
            if step > 0 {
                mesh.add_triangle(0, step, step + 1);
            }
        }
        painter.add(mesh);
        // Meshes have hard edges, and lines do not.
        painter.line(arc.clone(), Stroke::new(1.0, fill));
        // From the toolbar up to the round corner at the top.
        let mut flank: Vec<egui::Pos2> = arc.into_iter().rev().collect();
        let top = egui::pos2(corner.x - side * ROUND, rect.top() + ROUND);
        for step in 0..=STEPS {
            let angle = step as f32 / STEPS as f32 * std::f32::consts::FRAC_PI_2;
            flank.push(top + Vec2::new(side * angle.cos(), -angle.sin()) * ROUND);
        }
        if side > 0.0 {
            flank.reverse();
        }
        outline.extend(flank);
    }
    if let Some(color) = group {
        painter.line(outline, Stroke::new(2.0, color));
    }
}

fn drag(ui: &Ui, core: &mut Core, tabs: &Row, places: &[Rect], row: Rect, offset: f32) {
    let Some(id) = core.ui.dragged else { return };
    let cells = &tabs.cells;
    let held = cells.iter().position(|cell| cell.id == id);
    let (Some(held), Some(from)) = (held, core.spaces.current().index(id)) else {
        core.ui.dragged = None;
        return;
    };
    // It goes where most of it already is. A collapsed group counts as one
    // thing, with all its tabs in it.
    let left = places[held].left() - row.left() + offset;
    let others = cells.iter().filter(|cell| cell.id != id);
    let others = others.map(|cell| (cell.start, cell.width, 1));
    let hidden = tabs.chips.iter().filter(|chip| chip.collapsed);
    let hidden = hidden.map(|chip| (chip.start, chip.width, chip.members));
    let to = others
        .chain(hidden)
        .filter(|(start, width, _)| {
            let gap = if *start > cells[held].start {
                cells[held].width
            } else {
                0.0
            };
            start - gap + width / 2.0 < left
        })
        .map(|(_, _, tabs)| tabs)
        .sum::<usize>();
    let pinned = cells.iter().filter(|cell| cell.pinned).count();
    let to = if cells[held].pinned {
        to.min(pinned - 1)
    } else {
        to.max(pinned)
    };
    if to != from {
        core.move_tab(id, to);
    }
    if ui.input(|input| input.pointer.any_down()) {
        ui.ctx().request_repaint();
    } else {
        core.ui.dragged = None;
        core.redraw();
    }
}

/// Bookmarks in a row under the toolbar, oldest first.
pub fn show_bookmarks(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.raised);
    let mut left = rect.left() + 8.0;
    let end = rect.right() - 44.0;
    let mut go = None;
    let bookmarks = core.bookmarks.clone();
    let mut left_over = false;
    for (index, bookmark) in bookmarks.iter().rev().enumerate() {
        let Ok(url) = Url::parse(&bookmark.url) else {
            continue;
        };
        let title = if bookmark.title.trim().is_empty() {
            crate::address::site(&url)
        } else {
            bookmark.title.clone()
        };
        let galley = kit::line(ui.painter(), &title, regular(12.5), p.text, 130.0);
        let area = Rect::from_min_size(
            egui::pos2(left, rect.top() + 2.0),
            Vec2::new(galley.size().x + 38.0, rect.height() - 6.0),
        );
        if area.right() > end {
            left_over = true;
            break;
        }
        let response = ui.interact(area, Id::unique(("bookmark", index)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &title));
        if response.hovered() || response.has_focus() {
            ui.painter().rect_filled(area, area.height() / 2.0, p.hover);
        }
        let host = url.host_str().unwrap_or_default();
        let texture = core.icon(ui.ctx(), host);
        let tile = Rect::from_center_size(
            egui::pos2(area.left() + 17.0, area.center().y),
            Vec2::splat(16.0),
        );
        let name = host.strip_prefix("www.").unwrap_or(host);
        kit::site_icon(ui.painter(), tile, texture, name, p, false);
        let at = egui::pos2(area.left() + 30.0, area.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, p.text);
        let beside = response.middle_clicked() || ui.input(|input| input.modifiers.command);
        if response.clicked() || response.middle_clicked() {
            go = Some((url, beside));
        }
        response.on_hover_text(format!("{title}\n{}", bookmark.url));
        left = area.right() + 2.0;
    }
    if left_over {
        let more = Rect::from_center_size(
            egui::pos2(rect.right() - 24.0, rect.center().y - 1.0),
            Vec2::splat(26.0),
        );
        if icon_button(ui, p, more, icon::CLOSED, true, "All bookmarks").clicked() {
            core.run(Command::Bookmarks);
        }
    }
    match go {
        Some((url, true)) => {
            core.open_in_new_tab(url, false);
        }
        Some((url, false)) => core.open(url),
        None => {}
    }
}
