//! Menus: the browser's own, the one for workspaces, and the one for a tab.

use egui::{Align2, Area, Color32, Id, Order, Rect, Sense, Stroke, Ui, Vec2};
use url::Url;

use super::kit::{self, bold, icon, regular};
use crate::commands::Command;
use crate::core::Core;
use crate::settings::TabsAt;
use crate::tabs::{GroupId, TabId};
use crate::theme::Palette;

const WIDTH: f32 = 276.0;
const ROW: f32 = 30.0;

/// The menus that buttons in the toolbar open.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Menu {
    Main,
    Workspaces,
}

/// What a row in any of these menus does.
#[derive(Clone, Copy, Debug)]
enum Do {
    Run(Command),
    Reopen(usize),
    Workspace(usize),
    NewTabAfter,
    Reload,
    Duplicate,
    Pin,
    NewGroup,
    JoinGroup(GroupId),
    LeaveGroup,
    EditGroup(GroupId),
    NewTabIn(GroupId),
    Dissolve(GroupId),
    CloseGroup(GroupId),
    Mute,
    Split,
    Sleep,
    Copy,
    Move(usize),
    Close,
    CloseOthers,
    CloseRight,
    CloseBranch,
}

enum Line {
    Row {
        label: String,
        keys: String,
        mark: Mark,
        enabled: bool,
        action: Do,
    },
    Rule,
    Heading(&'static str),
}

#[derive(Clone, Copy)]
enum Mark {
    None,
    Glyph(&'static str),
    Checked(bool),
    Dot(Color32, bool),
}

fn row(label: impl Into<String>, mark: Mark, action: Do) -> Line {
    let keys = match action {
        Do::Run(command) => command.shown_keys(),
        _ => String::new(),
    };
    Line::Row {
        label: label.into(),
        keys,
        mark,
        enabled: true,
        action,
    }
}

fn command(label: &str, glyph: &'static str, command: Command) -> Line {
    row(label, Mark::Glyph(glyph), Do::Run(command))
}

fn only_if(enabled: bool, line: Line) -> Line {
    match line {
        Line::Row {
            label,
            keys,
            mark,
            action,
            ..
        } => Line::Row {
            label,
            keys,
            mark,
            enabled,
            action,
        },
        other => other,
    }
}

fn draw_lines(ui: &mut Ui, p: Palette, lines: &[Line]) -> Option<Do> {
    let mut chosen = None;
    for line in lines {
        match line {
            Line::Rule => rule(ui, p),
            Line::Heading(text) => {
                let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 24.0), Sense::hover());
                let area = rect.shrink2(Vec2::new(12.0, 0.0));
                kit::text(ui.painter(), area, text, bold(12.0), p.quiet);
            }
            Line::Row {
                label,
                keys,
                mark,
                enabled,
                action,
            } => {
                if draw_row(ui, p, label, keys, *mark, *enabled).clicked() {
                    chosen = Some(*action);
                }
            }
        }
    }
    chosen
}

fn rule(ui: &mut Ui, p: Palette) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 9.0), Sense::hover());
    let stroke = Stroke::new(1.0, p.line);
    ui.painter()
        .hline(rect.x_range().shrink(4.0), rect.center().y, stroke);
}

fn draw_row(
    ui: &mut Ui,
    p: Palette,
    label: &str,
    keys: &str,
    mark: Mark,
    enabled: bool,
) -> egui::Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(WIDTH, ROW), sense);
    response.widget_info(|| match mark {
        Mark::Checked(on) => egui::WidgetInfo::selected(egui::Role::CheckBox, enabled, on, label),
        _ => egui::WidgetInfo::labeled(egui::Role::Button, enabled, label),
    });
    let painter = ui.painter();
    if enabled && (response.hovered() || response.has_focus()) {
        painter.rect_filled(rect, 6.0, p.hover);
    }
    let faint = |color: Color32| {
        if enabled {
            color
        } else {
            color.gamma_multiply(0.5)
        }
    };
    let center = egui::pos2(rect.left() + 19.0, rect.center().y);
    let mut left = rect.left() + 38.0;
    match mark {
        Mark::None => left = rect.left() + 12.0,
        Mark::Glyph(glyph) => kit::glyph(painter, center, glyph, 16.0, faint(p.quiet)),
        Mark::Checked(true) => kit::check(painter, center, p.accent),
        Mark::Checked(false) => {}
        Mark::Dot(color, current) => {
            painter.circle_filled(center, 5.0, color);
            if current {
                painter.circle_stroke(center, 8.0, Stroke::new(1.5, color));
            }
        }
    }
    let mut right = rect.right() - 12.0;
    if !keys.is_empty() {
        let galley = kit::line(painter, keys, regular(12.5), faint(p.quiet), 120.0);
        right -= galley.size().x;
        let at = egui::pos2(right, rect.center().y - galley.size().y / 2.0);
        painter.galley(at, galley, p.quiet);
        right -= 10.0;
    }
    let area = Rect::from_min_max(
        egui::pos2(left, rect.top()),
        egui::pos2(right, rect.bottom()),
    );
    kit::text(painter, area, label, regular(13.5), faint(p.text));
    response
}

/// A plain row for menus that pages ask for.
pub fn plain_row(
    ui: &mut Ui,
    p: Palette,
    label: &str,
    keys: &str,
    enabled: bool,
) -> egui::Response {
    draw_row(ui, p, label, keys, Mark::None, enabled)
}

pub fn plain_rule(ui: &mut Ui, p: Palette) {
    rule(ui, p);
}

/// The menu that hangs from a button in the toolbar.
pub fn show(ctx: &egui::Context, core: &mut Core, window: Rect) {
    let Some(menu) = core.ui.menu else { return };
    let p = core.palette;
    let anchor = match menu {
        Menu::Main => core.ui.menu_button,
        Menu::Workspaces => core.ui.workspace_button,
    };
    let mut chosen = None;
    let mut zoom = None;
    let area = Area::new(Id::unique("toolbar menu"))
        .order(Order::Foreground)
        .pivot(Align2::RIGHT_TOP)
        .fixed_pos(anchor.right_bottom() + Vec2::new(0.0, 5.0))
        // Otherwise it would never get taller than egui's idea of a window.
        .default_size(Vec2::new(WIDTH + 12.0, window.height()))
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(6).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                egui::ScrollArea::vertical()
                    .max_height((window.bottom() - anchor.bottom() - 30.0).max(120.0))
                    .show(ui, |ui| match menu {
                        Menu::Main => {
                            let (before, after) = main_lines(core);
                            chosen = draw_lines(ui, p, &before);
                            zoom = zoom_row(ui, core);
                            chosen = chosen.or(draw_lines(ui, p, &after));
                        }
                        Menu::Workspaces => chosen = draw_lines(ui, p, &workspace_lines(core)),
                    });
            });
        });
    if let Some(command) = zoom {
        core.run(command);
    }
    // The button itself closes the menu when it is let go.
    let outside = kit::pressed_outside(ctx, area.response.rect.union(anchor));
    if chosen.is_some() || outside {
        core.ui.menu = None;
    }
    if let Some(action) = chosen {
        carry_out(core, action, None);
    }
}

fn main_lines(core: &Core) -> (Vec<Line>, Vec<Line>) {
    use Command as C;
    let start = core.spaces.tab().is_start();
    let readable = core.spaces.tab().readable || core.spaces.tab().reading.is_some();
    let mut before = vec![
        command("New tab", icon::PLUS, C::NewTab),
        command("New private window", icon::PRIVATE, C::PrivateWindow),
        Line::Rule,
        command("History", icon::HISTORY, C::History),
        command("Downloads", icon::DOWNLOAD, C::Downloads),
        command("Bookmarks", icon::BOOKMARKS, C::Bookmarks),
        command("Search pages you have read", icon::SEARCH, C::TimeTravel),
    ];
    if start {
        before.push(Line::Rule);
    }
    let mut after = vec![
        only_if(!start, command("Find in page", icon::FIND, C::Find)),
        only_if(readable, command("Reader mode", icon::BOOK, C::Reader)),
        command("Split view", icon::COLUMNS, C::Split),
        only_if(!start, command("Copy address", icon::LINK, C::CopyAddress)),
        only_if(
            Core::can_save(core.spaces.tab()),
            command("Save page as…", icon::DOWNLOAD, C::SavePage),
        ),
        only_if(
            Core::source_of(core.spaces.tab()).is_some(),
            command("View page source", icon::CODE, C::ViewSource),
        ),
        Line::Rule,
        row(
            "Bookmarks bar",
            Mark::Checked(core.settings.bookmarks_bar),
            Do::Run(C::BookmarksBar),
        ),
        row(
            "Tabs at the side",
            Mark::Checked(core.settings.tabs_at == TabsAt::Side),
            Do::Run(C::TabsAtSide),
        ),
        row(
            "Focus mode",
            Mark::Checked(core.settings.focus_mode),
            Do::Run(C::Focus),
        ),
        Line::Rule,
    ];
    let saved = match core.saved_memory() {
        0 => String::new(),
        saved => format!(" ({} saved so far)", crate::downloads::size(saved)),
    };
    let label = format!("Put other tabs to sleep{saved}");
    after.push(command(&label, icon::MOON, C::SleepOthers));
    after.push(Line::Rule);
    let closed: Vec<Line> = core
        .recently_closed()
        .take(5)
        .enumerate()
        .map(|(index, (title, url))| {
            let title = if title.is_empty() {
                url.as_str()
            } else {
                title
            };
            row(title, Mark::Glyph(icon::HISTORY), Do::Reopen(index))
        })
        .collect();
    if !closed.is_empty() {
        after.push(Line::Heading("Recently closed"));
        after.extend(closed);
        after.push(Line::Rule);
    }
    after.extend([
        command("Clear history…", icon::TRASH, C::ClearHistory),
        command("Keyboard shortcuts", icon::KEYBOARD, C::Shortcuts),
        command("Settings", icon::SETTINGS, C::Settings),
        Line::Rule,
        command("Quit", icon::POWER, C::Quit),
    ]);
    (before, after)
}

/// Zoom and full screen share a row, because people press these repeatedly.
fn zoom_row(ui: &mut Ui, core: &Core) -> Option<Command> {
    let tab = core.spaces.tab();
    if tab.is_start() {
        return None;
    }
    let p = core.palette;
    rule(ui, p);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(WIDTH, 34.0), Sense::hover());
    let label = rect.shrink2(Vec2::new(12.0, 0.0));
    kit::glyph(
        ui.painter(),
        egui::pos2(rect.left() + 19.0, rect.center().y),
        icon::ZOOM,
        16.0,
        p.quiet,
    );
    kit::text(
        ui.painter(),
        label.with_min_x(rect.left() + 38.0),
        "Zoom",
        regular(13.5),
        p.text,
    );
    let slot = |from_right: f32, width: f32| {
        Rect::from_center_size(
            egui::pos2(rect.right() - from_right, rect.center().y),
            Vec2::new(width, 28.0),
        )
    };
    let mut chosen = None;
    for (from_right, glyph, command, tip) in [
        (128.0, icon::MINUS, Command::ZoomOut, "Zoom out"),
        (54.0, icon::PLUS, Command::ZoomIn, "Zoom in"),
        (18.0, icon::FULLSCREEN, Command::Fullscreen, "Full screen"),
    ] {
        if kit::icon_button(ui, p, slot(from_right, 28.0), glyph, true, tip).clicked() {
            chosen = Some(command);
        }
    }
    let percent = slot(91.0, 46.0);
    let reset = ui
        .interact(percent, Id::unique("menu zoom reset"), Sense::click())
        .on_hover_text("Reset zoom");
    if reset.hovered() {
        ui.painter().rect_filled(percent, 6.0, p.hover);
    }
    ui.painter().text(
        percent.center(),
        Align2::CENTER_CENTER,
        format!("{:.0}%", tab.zoom * 100.0),
        regular(13.0),
        p.text,
    );
    if reset.clicked() {
        chosen = Some(Command::ZoomReset);
    }
    rule(ui, p);
    chosen
}

fn workspace_lines(core: &Core) -> Vec<Line> {
    use Command as C;
    let p = core.palette;
    let mut lines = vec![Line::Heading("Workspaces")];
    for (index, workspace) in core.spaces.list.iter().enumerate() {
        let color = Palette::new(p.dark, workspace.accent, false).accent;
        let mark = Mark::Dot(color, index == core.spaces.current);
        lines.push(row(&workspace.name, mark, Do::Workspace(index)));
    }
    lines.extend([
        Line::Rule,
        command("New workspace", icon::PLUS, C::NewWorkspace),
        command("Rename or recolour…", icon::PENCIL, C::EditWorkspace),
        command("Clear its site data…", icon::TRASH, C::ClearCookies),
    ]);
    if core.spaces.list.len() > 1 {
        lines.push(command("Delete it…", icon::CLOSE, C::DeleteWorkspace));
    }
    lines
}

/// The menu for a tab.
pub fn show_tab_menu(ctx: &egui::Context, core: &mut Core) {
    let Some((id, at)) = core.ui.tab_menu else {
        return;
    };
    let Some((space, tab)) = core.spaces.find(id) else {
        core.ui.tab_menu = None;
        return;
    };
    let workspace = &core.spaces.list[space];
    let shown = workspace.is_shown(id);
    let below = workspace.descendants(id);
    let index = workspace.index(id).unwrap_or(0);
    let on_top = core.tabs_on_top();
    let others = workspace.tabs.iter().any(|t| t.id != id && !t.pinned);
    let right = workspace.tabs[index + 1..].iter().any(|t| !t.pinned);
    let start = tab.is_start();
    let glyph = Mark::Glyph;
    let mut lines = vec![
        row(
            if on_top {
                "New tab to the right"
            } else {
                "New tab below"
            },
            glyph(icon::PLUS),
            Do::NewTabAfter,
        ),
        Line::Rule,
        only_if(
            tab.view.is_some(),
            row("Reload", glyph(icon::RELOAD), Do::Reload),
        ),
        row("Duplicate", glyph(icon::COPY), Do::Duplicate),
        if tab.pinned {
            row("Unpin", glyph(icon::UNPIN), Do::Pin)
        } else {
            row("Pin", glyph(icon::PIN), Do::Pin)
        },
        if tab.muted {
            row("Unmute tab", glyph(icon::SOUND), Do::Mute)
        } else {
            row("Mute tab", glyph(icon::MUTED), Do::Mute)
        },
        only_if(!start, row("Copy address", glyph(icon::LINK), Do::Copy)),
        Line::Rule,
    ];
    for group in &workspace.groups {
        if tab.group != Some(group.id) {
            let color = Palette::new(core.palette.dark, group.accent, false).accent;
            let label = format!("Add to {}", workspace.group_label(group));
            lines.push(row(label, Mark::Dot(color, false), Do::JoinGroup(group.id)));
        }
    }
    lines.push(row("Add to a new group", glyph(icon::PLUS), Do::NewGroup));
    if let Some(group) = tab.group {
        lines.extend([
            row("Remove from group", Mark::Checked(false), Do::LeaveGroup),
            row("Edit group…", glyph(icon::PENCIL), Do::EditGroup(group)),
        ]);
    }
    lines.extend([
        Line::Rule,
        only_if(
            !shown,
            row("Open beside this page", glyph(icon::COLUMNS), Do::Split),
        ),
        only_if(
            !shown && tab.view.is_some(),
            row("Put to sleep", glyph(icon::MOON), Do::Sleep),
        ),
    ]);
    for (index, other) in core.spaces.list.iter().enumerate() {
        if index != space && !start {
            let color = Palette::new(core.palette.dark, other.accent, false).accent;
            let label = format!("Move to {}", other.name);
            lines.push(row(label, Mark::Dot(color, false), Do::Move(index)));
        }
    }
    lines.extend([
        Line::Rule,
        row("Close", glyph(icon::CLOSE), Do::Close),
        only_if(
            others,
            row("Close other tabs", Mark::Checked(false), Do::CloseOthers),
        ),
    ]);
    if on_top {
        lines.push(only_if(
            right,
            row(
                "Close tabs to the right",
                Mark::Checked(false),
                Do::CloseRight,
            ),
        ));
    }
    if below > 0 {
        let label = format!("Close with the {below} opened from it");
        lines.push(row(label, Mark::Checked(false), Do::CloseBranch));
    }
    let p = core.palette;
    let mut chosen = None;
    let area = Area::new(Id::unique("tab menu"))
        .order(Order::Foreground)
        .fixed_pos(at)
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(6).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                chosen = draw_lines(ui, p, &lines);
            });
        });
    if chosen.is_some() || kit::pressed_outside(ctx, area.response.rect) {
        core.ui.tab_menu = None;
    }
    if let Some(action) = chosen {
        carry_out(core, action, Some(id));
    }
}

/// The name and colour of a tab group, and what can be done with it.
pub fn show_group_editor(ctx: &egui::Context, core: &mut Core) {
    let Some(mut editor) = core.ui.group_editor.take() else {
        return;
    };
    let p = core.palette;
    let id = editor.id;
    let Some(group) = core.spaces.current_mut().group_mut(id) else {
        return;
    };
    let mut chosen = None;
    let mut accent = None;
    let mut done = false;
    let at = *editor.at.get_or_insert_with(|| {
        let pointer = ctx.input(|input| input.pointer.latest_pos());
        pointer.unwrap_or(egui::pos2(12.0, 80.0))
    });
    let area = Area::new(Id::unique("group editor"))
        .order(Order::Foreground)
        .fixed_pos(at)
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(6).show(ui, |ui| {
                ui.set_width(WIDTH);
                egui::Frame::NONE.inner_margin(8).show(ui, |ui| {
                    let field = kit::boxed_field(ui, p, &mut editor.name, "Name this group");
                    if !editor.focused {
                        editor.focused = true;
                        field.request_focus();
                        kit::select_all(ui.ctx(), field.id, &editor.name);
                    }
                    ui.add_space(10.0);
                    accent = kit::accents(ui, p, group.accent);
                });
                done = ui.input(|input| input.key_pressed(egui::Key::Enter));
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let lines = [
                    Line::Rule,
                    row(
                        "New tab in this group",
                        Mark::Glyph(icon::PLUS),
                        Do::NewTabIn(id),
                    ),
                    row("Ungroup", Mark::Checked(false), Do::Dissolve(id)),
                    row(
                        "Close its tabs",
                        Mark::Glyph(icon::CLOSE),
                        Do::CloseGroup(id),
                    ),
                ];
                chosen = draw_lines(ui, p, &lines);
            });
        });
    let name = editor.name.trim();
    if group.name != name || accent.is_some() {
        group.name = name.to_owned();
        group.accent = accent.unwrap_or(group.accent);
        core.save_soon();
        core.redraw();
    }
    if let Some(action) = chosen {
        carry_out(core, action, None);
    } else if !done && !kit::pressed_outside(ctx, area.response.rect) {
        core.ui.group_editor = Some(editor);
    }
}

fn carry_out(core: &mut Core, action: Do, tab: Option<TabId>) {
    let id = tab.unwrap_or(core.spaces.tab().id);
    match action {
        Do::Run(command) => core.run(command),
        Do::Reopen(index) => {
            core.bring_forward(index);
            core.run(Command::ReopenTab);
        }
        Do::Workspace(index) => core.show_workspace(index),
        Do::NewTabAfter => core.new_tab(Some(id)),
        Do::Reload => {
            core.show_tab(id);
            core.run(Command::Reload);
        }
        Do::Duplicate => {
            core.show_tab(id);
            core.run(Command::DuplicateTab);
        }
        Do::Pin => core.toggle_pinned(id),
        Do::NewGroup => core.group_tab(id),
        Do::JoinGroup(group) => core.join_group(id, group),
        Do::LeaveGroup => core.leave_group(id),
        Do::EditGroup(group) => {
            if let Some(group) = core.spaces.current().group(group) {
                core.ui.edit_group(group);
            }
        }
        Do::NewTabIn(group) => core.new_tab_in(group),
        Do::Dissolve(group) => core.dissolve_group(group),
        Do::CloseGroup(group) => core.close_group(group),
        Do::Mute => core.toggle_muted(id),
        Do::Split => core.split_with(id),
        Do::Sleep => core.sleep_tab(id),
        Do::Copy => {
            let address = |url: &Url| url.to_string();
            core.ui.copy = core.spaces.find(id).map(|(_, tab)| address(tab.page_url()));
        }
        Do::Move(target) => core.move_to_workspace(id, target),
        Do::Close => core.close_tab(id),
        Do::CloseOthers => core.close_others(id),
        Do::CloseRight => core.close_right(id),
        Do::CloseBranch => core.close_branch(id),
    }
}
