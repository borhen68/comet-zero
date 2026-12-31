//! The workspaces and the tab tree.

use egui::{Align, Area, Color32, Id, Key, Order, Rect, Sense, Stroke, Ui, Vec2};

use super::kit::{self, Weight, bold, icon, regular};
use super::motion;
use crate::commands::Command;
use crate::core::Core;
use crate::tabs::{Place, TabId};
use crate::theme::{Palette, ROW};

const INDENT: f32 = 14.0;

/// What a row needs to be drawn, copied so that clicks can change the tree.
struct Row {
    id: TabId,
    depth: usize,
    label: String,
    host: String,
    pinned: bool,
    asleep: bool,
    loading: bool,
    /// Whether it can be heard, or has been muted.
    speaker: bool,
    muted: bool,
    collapsed: bool,
    /// How many tabs are below it.
    below: usize,
    current: bool,
    shown: bool,
    /// The colour of its group.
    group: Option<Color32>,
}

pub fn show(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.surface);

    // The tree steps back while the pointer is busy with the page.
    let near = core
        .ui
        .pointer
        .is_some_and(|pointer| rect.expand(8.0).contains(pointer));
    let presence =
        ui.ctx()
            .animate_bool_with_time(Id::unique("sidebar presence"), near, motion(core));
    ui.set_opacity(0.74 + 0.26 * presence);

    let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 52.0));
    show_workspaces(ui, core, header.shrink2(Vec2::new(12.0, 10.0)));

    let footer = Rect::from_min_max(egui::pos2(rect.left(), rect.bottom() - 40.0), rect.max);
    let tree = Rect::from_min_max(header.left_bottom(), footer.right_top());
    show_tree(ui, core, tree);

    let button = footer.shrink2(Vec2::new(8.0, 4.0));
    let response = ui
        .interact(button, Id::unique("new tab"), Sense::click())
        .on_hover_text(format!("New tab ({})", Command::NewTab.shown_keys()));
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "New tab"));
    let ink = if response.hovered() { p.text } else { p.quiet };
    if response.hovered() {
        ui.painter().rect_filled(button, 6.0, p.hover);
    }
    kit::glyph(
        ui.painter(),
        egui::pos2(button.left() + 16.0, button.center().y),
        icon::PLUS,
        15.0,
        ink,
    );
    let label = Rect::from_min_max(egui::pos2(button.left() + 32.0, button.top()), button.max);
    kit::text(ui.painter(), label, "New tab", regular(13.5), ink);
    if response.clicked() {
        core.run(Command::NewTab);
    }
}

/// The current workspace by name, the others as marks in their own colour.
fn show_workspaces(ui: &mut Ui, core: &mut Core, rect: Rect) {
    let p = core.palette;
    if core.is_private() {
        kit::glyph(
            ui.painter(),
            egui::pos2(rect.left() + 10.0, rect.center().y),
            icon::PRIVATE,
            18.0,
            p.accent,
        );
        let label = Rect::from_min_max(egui::pos2(rect.left() + 28.0, rect.top()), rect.max);
        kit::text(ui.painter(), label, "Private window", bold(14.5), p.text);
        return;
    }
    let mut left = rect.left();
    let mut go_to = None;
    let mut edit = false;
    let count = core.spaces.list.len();
    let others = (count - 1) as f32 * 26.0 + 26.0;
    for (index, workspace) in core.spaces.list.iter().enumerate() {
        let color = Palette::new(p.dark, workspace.accent, false).accent;
        let is_current = index == core.spaces.current;
        if is_current {
            let room = (rect.width() - others).clamp(40.0, 170.0);
            let galley = kit::line(
                ui.painter(),
                &workspace.name,
                bold(14.5),
                p.text,
                room - 30.0,
            );
            let area = Rect::from_min_size(
                egui::pos2(left, rect.top()),
                Vec2::new(galley.size().x + 34.0, rect.height()),
            );
            let response = ui
                .interact(area, Id::unique("workspace name"), Sense::click())
                .on_hover_text("Rename or recolour");
            if response.hovered() {
                ui.painter().rect_filled(area, 6.0, p.hover);
            }
            mark(
                ui.painter(),
                egui::pos2(left + 12.0, rect.center().y),
                color,
                true,
            );
            ui.painter().galley(
                egui::pos2(left + 26.0, rect.center().y - galley.size().y / 2.0),
                galley,
                p.text,
            );
            edit = response.clicked();
            left = area.right() + 4.0;
        } else if left + 24.0 < rect.right() - 24.0 {
            let area = Rect::from_min_size(egui::pos2(left, rect.top()), Vec2::new(24.0, 32.0));
            let response = ui
                .interact(area, Id::unique(("workspace", index)), Sense::click())
                .on_hover_text(&workspace.name);
            if response.hovered() {
                ui.painter().rect_filled(area, 6.0, p.hover);
            }
            mark(ui.painter(), area.center(), color, false);
            if response.clicked() {
                go_to = Some(index);
            }
            left = area.right() + 2.0;
        }
    }
    let add = Rect::from_min_size(
        egui::pos2(rect.right() - 24.0, rect.top() + 4.0),
        Vec2::splat(24.0),
    );
    if kit::icon_button(ui, p, add, icon::PLUS, true, "New workspace").clicked() {
        core.run(Command::NewWorkspace);
    }
    if edit {
        core.run(Command::EditWorkspace);
    }
    if let Some(index) = go_to {
        core.show_workspace(index);
    }
}

/// A little comet: a head with a tail for the current workspace, else a ring.
fn mark(painter: &egui::Painter, center: egui::Pos2, color: egui::Color32, current: bool) {
    if current {
        let head = center + Vec2::new(-2.0, 2.0);
        for (offset, reach) in [(-2.4, 6.0), (0.0, 9.5), (2.4, 6.0)] {
            let start = head + Vec2::new(offset * 0.7, offset * 0.7);
            let end = start + Vec2::new(reach * 0.72, -reach * 0.72);
            painter.line_segment([start, end], Stroke::new(1.4, color.gamma_multiply(0.75)));
        }
        painter.circle_filled(head, 4.6, color);
    } else {
        painter.circle_stroke(center, 4.6, Stroke::new(2.0, color));
    }
}

fn show_tree(ui: &mut Ui, core: &mut Core, rect: Rect) {
    let dark = core.palette.dark;
    let workspace = core.spaces.current();
    let current = workspace.current_id();
    let rows: Vec<Row> = workspace
        .visible()
        .into_iter()
        .map(|(index, depth)| {
            let tab = &workspace.tabs[index];
            Row {
                id: tab.id,
                depth,
                label: tab.label(),
                host: tab.page_url().host_str().unwrap_or_default().to_owned(),
                pinned: tab.pinned,
                asleep: tab.is_asleep(),
                loading: tab.is_loading(),
                speaker: tab.is_sounding() || tab.muted,
                muted: tab.muted,
                collapsed: tab.collapsed,
                below: workspace.descendants(tab.id),
                current: tab.id == current,
                shown: workspace.is_shown(tab.id),
                group: tab
                    .group
                    .and_then(|id| workspace.group(id))
                    .map(|group| Palette::new(dark, group.accent, false).accent),
            }
        })
        .collect();

    let mut ui = ui.new_child(egui::UiBuilder::new().id_salt("tree").max_rect(rect));
    let ui = &mut ui;
    ui.set_clip_rect(rect);
    ui.spacing_mut().item_spacing = Vec2::ZERO;
    // Bring the current tab into view when it changes, not on every frame.
    let follow = core.ui.scroll_to_tab != Some(current);
    core.ui.scroll_to_tab = Some(current);
    let position = rows.iter().position(|row| row.current);

    let mut scroll = egui::ScrollArea::vertical()
        .id_salt(core.spaces.current().id)
        .auto_shrink(false);
    if let Some(position) = position.filter(|_| follow) {
        let top = position as f32 * ROW;
        let id = ui.make_persistent_id(egui::IdSalt::new(core.spaces.current().id));
        let offset =
            egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.clamped_offset().y);
        if top < offset {
            scroll = scroll.vertical_scroll_offset(top);
        } else if top + ROW > offset + rect.height() {
            scroll = scroll.vertical_scroll_offset(top + ROW - rect.height());
        }
    }
    scroll.show_rows(ui, ROW, rows.len(), |ui, range| {
        for row in &rows[range] {
            show_row(ui, core, row);
        }
    });
    finish_drag(ui, core);
}

fn show_row(ui: &mut Ui, core: &mut Core, row: &Row) {
    let p = core.palette;
    let (full, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), ROW),
        Sense::click_and_drag(),
    );
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, row.current, &row.label)
    });
    let rect = full.shrink2(Vec2::new(8.0, 1.0));
    let hovered = ui.rect_contains_pointer(full);
    let painter = ui.painter().clone();
    if row.current {
        painter.rect_filled(rect, 6.0, p.selected);
    } else if hovered {
        painter.rect_filled(rect, 6.0, p.hover);
    }
    if row.shown {
        // Every page on screen carries the mark, the focused one in full.
        let bar = Rect::from_min_size(
            egui::pos2(rect.left(), rect.top() + 7.0),
            Vec2::new(3.0, rect.height() - 14.0),
        );
        let color = if row.current {
            p.accent
        } else {
            p.accent.gamma_multiply(0.5)
        };
        painter.rect_filled(bar, 1.5, color);
    }

    if let Some(color) = row.group {
        // The marks of neighbours meet, so a group has one line along it.
        let line = Rect::from_min_size(full.min, Vec2::new(3.0, full.height()));
        painter.rect_filled(line, 0.0, color);
    }

    // Deep trees stop indenting before the labels run out of room.
    let depth = row.depth.min(7) as f32;
    let mut left = rect.left() + 9.0 + depth * INDENT;
    if row.depth > 0 {
        for level in 0..row.depth.min(7) {
            let x = rect.left() + 17.0 + level as f32 * INDENT;
            painter.vline(x, full.y_range(), Stroke::new(1.0, p.line));
        }
    }

    let tile = Rect::from_min_size(egui::pos2(left, rect.center().y - 8.0), Vec2::splat(16.0));
    let mut fold = false;
    if row.below > 0 && (hovered || row.collapsed) {
        let toggle = ui.interact(
            tile.expand(4.0),
            Id::unique(("fold", row.id)),
            Sense::click(),
        );
        let glyph = if row.collapsed {
            icon::CLOSED
        } else {
            icon::OPEN
        };
        let ink = if toggle.hovered() { p.text } else { p.quiet };
        kit::glyph(&painter, tile.center(), glyph, 14.0, ink);
        fold = toggle.clicked();
    } else if row.loading {
        let time = if core.reduced_motion {
            0.0
        } else {
            ui.ctx().request_repaint();
            ui.input(|input| input.time) as f32
        };
        orbit(&painter, tile.center(), p, time);
    } else {
        let texture = core.icon(ui.ctx(), &row.host);
        let name = row.host.strip_prefix("www.").unwrap_or(&row.host);
        kit::site_icon(&painter, tile, texture, name, p, row.asleep);
    }
    left = tile.right() + 9.0;

    let mut right = rect.right() - 8.0;
    let mut close = response.middle_clicked();
    if hovered && core.ui.dragged.is_none() {
        let button = Rect::from_center_size(
            egui::pos2(rect.right() - 15.0, rect.center().y),
            Vec2::splat(22.0),
        );
        let cross = ui.interact(button, Id::unique(("close", row.id)), Sense::click());
        if cross.hovered() {
            painter.rect_filled(button, 5.0, p.line);
        }
        kit::glyph(&painter, button.center(), icon::CLOSE, 13.0, p.quiet);
        close |= cross.on_hover_text("Close tab").clicked();
        right = button.left() - 4.0;
    } else if row.collapsed && row.below > 0 {
        let count = kit::line(
            &painter,
            &row.below.to_string(),
            regular(12.0),
            p.quiet,
            40.0,
        );
        right -= count.size().x;
        painter.galley(
            egui::pos2(right, rect.center().y - count.size().y / 2.0),
            count,
            p.quiet,
        );
        right -= 6.0;
    } else if row.pinned {
        let at = egui::pos2(right - 5.0, rect.center().y);
        kit::glyph(&painter, at, icon::PIN, 12.0, p.quiet);
        right -= 18.0;
    } else if row.asleep {
        kit::glyph(
            &painter,
            egui::pos2(right - 5.0, rect.center().y),
            icon::MOON,
            12.0,
            p.quiet.gamma_multiply(0.8),
        );
        right -= 18.0;
    }
    if row.speaker {
        // Clear of the close button, also while that is not there yet: a click on
        // the speaker must not close the tab.
        let at = egui::pos2((right - 7.0).min(rect.right() - 37.0), rect.center().y);
        let id = Id::unique(("speaker", row.id));
        if kit::speaker(ui, p, id, at, 14.0, row.muted).clicked() {
            core.toggle_muted(row.id);
        }
        right = at.x - 13.0;
    }
    let label = Rect::from_min_max(
        egui::pos2(left, rect.top()),
        egui::pos2(right, rect.bottom()),
    );
    let ink = if row.asleep { p.quiet } else { p.text };
    let font = if row.current {
        bold(13.5)
    } else {
        regular(13.5)
    };
    kit::text(&painter, label, &row.label, font, ink);

    track_drag(ui, core, row, &response, full);
    if response.secondary_clicked() {
        let at = response.interact_pointer_pos().unwrap_or(rect.center());
        core.ui.tab_menu = Some((row.id, at));
    }
    if fold {
        core.toggle_branch(row.id);
    } else if close {
        core.close_tab(row.id);
    } else if response.clicked() {
        core.show_tab(row.id);
    }
}

/// A small body going round: the page is on its way.
pub fn orbit(painter: &egui::Painter, center: egui::Pos2, p: Palette, time: f32) {
    painter.circle_stroke(center, 6.0, Stroke::new(1.0, p.line));
    let angle = time * 5.0;
    for step in 0..6 {
        let angle = angle - step as f32 * 0.22;
        let at = center + Vec2::angled(angle) * 6.0;
        let fade = 1.0 - step as f32 / 6.0;
        painter.circle_filled(at, 0.8 + 1.4 * fade, p.accent.gamma_multiply(fade));
    }
}

fn track_drag(ui: &Ui, core: &mut Core, row: &Row, response: &egui::Response, rect: Rect) {
    if response.drag_started() {
        core.ui.dragged = Some(row.id);
    }
    let Some(dragged) = core.ui.dragged else {
        return;
    };
    let Some(pointer) = ui.input(|input| input.pointer.latest_pos()) else {
        return;
    };
    if !rect.contains(pointer) || dragged == row.id {
        return;
    }
    let height = (pointer.y - rect.top()) / rect.height();
    let place = match height {
        ..0.28 => Place::Before,
        0.72.. => Place::After,
        _ => Place::Inside,
    };
    core.ui.drop = Some((row.id, place));
    let p = core.palette;
    let left = rect.left() + 17.0 + row.depth.min(7) as f32 * INDENT;
    match place {
        Place::Inside => {
            let stroke = Stroke::new(2.0, p.accent);
            ui.painter().rect_stroke(
                rect.shrink2(Vec2::new(8.0, 1.0)),
                6.0,
                stroke,
                egui::StrokeKind::Inside,
            );
        }
        Place::Before | Place::After => {
            let y = if place == Place::Before {
                rect.top()
            } else {
                rect.bottom()
            };
            let stroke = Stroke::new(2.0, p.accent);
            ui.painter().hline(left..=rect.right() - 8.0, y, stroke);
        }
    }
}

fn finish_drag(ui: &Ui, core: &mut Core) {
    let Some(dragged) = core.ui.dragged else {
        return;
    };
    let p = core.palette;
    if let Some(pointer) = ui.input(|input| input.pointer.latest_pos())
        && let Some((_, tab)) = core.spaces.find(dragged)
    {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
        let painter = ui.ctx().layer_painter(egui::LayerId::new(
            Order::Tooltip,
            Id::unique("dragged tab"),
        ));
        let galley = kit::line(&painter, &tab.label(), regular(13.5), p.text, 180.0);
        let at = Rect::from_min_size(
            pointer + Vec2::new(12.0, 4.0),
            galley.size() + Vec2::new(20.0, 12.0),
        );
        painter.rect_filled(at, 6.0, p.raised);
        painter.rect_stroke(
            at,
            6.0,
            Stroke::new(1.0, p.accent),
            egui::StrokeKind::Inside,
        );
        painter.galley(at.min + Vec2::new(10.0, 6.0), galley, p.text);
    }
    if ui.input(|input| !input.pointer.any_down()) {
        core.ui.dragged = None;
        if let Some((target, place)) = core.ui.drop.take() {
            core.spaces.current_mut().relocate(dragged, target, place);
            core.changed();
        }
    } else {
        ui.ctx().request_repaint();
    }
}

/// The name and colour of a workspace.
pub fn show_editor(ctx: &egui::Context, core: &mut Core) {
    let Some(mut editor) = core.ui.workspace_editor.take() else {
        return;
    };
    let p = core.palette;
    let Some(index) = core.spaces.list.iter().position(|w| w.id == editor.id) else {
        return;
    };
    let mut done = false;
    let mut delete = false;
    let mut accent = None;
    let (pivot, at) = if core.tabs_on_top() {
        let button = core.ui.workspace_button;
        let at = button.right_bottom() + Vec2::new(0.0, 5.0);
        (egui::Align2::RIGHT_TOP, at)
    } else {
        let at = egui::pos2(12.0, core.page_area().top() + 48.0);
        (egui::Align2::LEFT_TOP, at)
    };
    let area = Area::new(Id::unique("workspace editor"))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(at)
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(16).show(ui, |ui| {
                ui.set_width(272.0);
                let field = kit::boxed_field(ui, p, &mut editor.name, "Name");
                if !editor.focused {
                    editor.focused = true;
                    field.request_focus();
                    kit::select_all(ui.ctx(), field.id, &editor.name);
                }
                done = ui.input(|input| input.key_pressed(Key::Enter));
                ui.add_space(10.0);
                accent = kit::accents(ui, p, core.spaces.list[index].accent);
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new("Each workspace has its own cookies and sign-ins.")
                        .size(12.5)
                        .color(p.quiet),
                );
                ui.add_space(10.0);
                ui.with_layout(egui::Layout::right_to_left(Align::Min), |ui| {
                    done |= kit::button(ui, p, "Done", Weight::Primary).clicked();
                    if core.spaces.list.len() > 1 {
                        delete = kit::button(ui, p, "Delete…", Weight::Danger).clicked();
                    }
                });
            });
        });
    if !editor.name.trim().is_empty() {
        core.spaces.list[index].name = editor.name.trim().to_owned();
    }
    if let Some(accent) = accent {
        core.spaces.list[index].accent = accent;
        core.apply_theme();
    }
    if delete {
        core.run(Command::DeleteWorkspace);
    }
    if done || delete || kit::pressed_outside(ctx, area.response.rect) {
        core.save_soon();
    } else {
        core.ui.workspace_editor = Some(editor);
    }
}
