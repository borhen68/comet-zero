//! What appears under the address field while someone types in it, and the
//! palette, which does the same for everything else the browser knows.

use egui::{Area, Color32, Id, Key, Modifiers, Order, Rect, Sense, Ui, Vec2};
use url::Url;

use super::kit::{self, bold, icon, regular};
use super::{motion, veil};
use crate::commands::Command;
use crate::core::Core;
use crate::palette::{Item, Mode, PaletteState, Target};
use crate::search::without_scheme;
use crate::theme::Palette;

const WIDTH: f32 = 660.0;
const INPUT: f32 = 50.0;
const HINTS: f32 = 30.0;

/// Where everything goes, from the top down.
struct Plan {
    panel: Rect,
    input: Rect,
    /// Whether there is anything but the field.
    open: bool,
}

fn plan(core: &Core, state: &PaletteState, window: Rect, rows: f32) -> Plan {
    if state.mode == Mode::Address {
        let input = core.ui.address.unwrap_or_else(|| {
            let width = WIDTH.min(window.width() - 24.0);
            let left = window.center().x - width / 2.0;
            Rect::from_min_size(egui::pos2(left, 12.0), Vec2::new(width, 32.0))
        });
        // An empty tab has its sites on the page already.
        let nothing_typed = state.text.is_empty() && core.spaces.tab().is_start();
        let open = rows > 0.0 && !nothing_typed;
        let mut panel = input.expand2(Vec2::new(5.0, 5.0));
        if open {
            panel.max.y += rows + 3.0;
        }
        return Plan { panel, input, open };
    }
    let page = core.page_area();
    let width = WIDTH.min(page.width() - 24.0).max(280.0);
    let top = page.top() + (page.height() * 0.1).min(80.0);
    let min = egui::pos2(page.center().x - width / 2.0, top);
    let gap = if rows > 0.0 { 6.0 } else { 0.0 };
    Plan {
        panel: Rect::from_min_size(min, Vec2::new(width, INPUT + gap + rows + HINTS)),
        input: Rect::from_min_size(min, Vec2::new(width, INPUT)),
        open: true,
    }
}

pub fn show(ctx: &egui::Context, core: &mut Core, window: Rect) {
    // Taken out while it is drawn, so that searching can look at the rest.
    let Some(mut state) = core.ui.palette.take() else {
        return;
    };
    let p = core.palette;
    let address = state.mode == Mode::Address;
    state.update(core);
    if !address && veil(ctx, "palette veil", window, 40) {
        return;
    }
    let chosen = take_keys(ctx, &mut state);
    let heights: Vec<f32> = state.items.iter().map(height).collect();
    let plan = plan(core, &state, window, heights.iter().sum());
    // Outside of the field, a click belongs to whatever is there.
    if address && kit::pressed_outside(ctx, plan.panel) {
        ctx.request_repaint();
        return;
    }

    let time = motion(core).max(f32::EPSILON);
    let shown = if address {
        1.0
    } else {
        (state.opened.elapsed().as_secs_f32() / time).min(1.0)
    };
    if shown < 1.0 {
        ctx.request_repaint();
    }
    let rise = Vec2::new(0.0, (shown - 1.0) * 10.0);
    let panel = plan.panel.translate(rise);
    let input = plan.input.translate(rise);
    let mut clicked = None;
    Area::new(Id::unique("palette"))
        .order(Order::Foreground)
        .fixed_pos(panel.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.set_opacity(shown);
            ui.allocate_rect(panel, Sense::click());
            if plan.open {
                let frame = kit::panel(p).corner_radius(if address { 20 } else { 14 });
                ui.painter().add(frame.paint(panel));
            }
            if address {
                show_address(ui, core, &mut state, input, plan.open);
            } else {
                show_input(ui, core, &mut state, input);
            }
            if plan.open {
                let mut top = input.bottom() + if address { 4.0 } else { 6.0 };
                for (index, height) in heights.iter().enumerate() {
                    let row = Rect::from_min_max(
                        egui::pos2(panel.left() + 6.0, top),
                        egui::pos2(panel.right() - 6.0, top + height),
                    );
                    if show_row(ui, core, &mut state, index, row) {
                        clicked = Some(index);
                    }
                    top += height;
                }
            }
            if !address {
                let footer = panel.with_min_y(panel.bottom() - HINTS);
                show_hints(ui, p, &state, footer);
            }
        });

    let target = if ctx.input(|input| input.modifiers.command) {
        Target::NewTab
    } else {
        Target::Usual
    };
    if let Some((index, target)) = clicked.map(|index| (index, target)).or(chosen)
        && index < state.items.len()
    {
        let item = state.items.swap_remove(index);
        core.choose(item, state.mode, target);
        ctx.request_repaint();
    } else {
        // Shows results for what was typed just now without another key press.
        state.update(core);
        core.ui.palette = Some(state);
    }
}

fn height(item: &Item) -> f32 {
    match item {
        Item::Remembered(_) => 60.0,
        _ => 38.0,
    }
}

fn take_keys(ctx: &egui::Context, state: &mut PaletteState) -> Option<(usize, Target)> {
    ctx.input_mut(|input| {
        if state.completion.is_some() {
            // The guess at the end works like selected text.
            if input.consume_key(Modifiers::NONE, Key::Backspace)
                || input.consume_key(Modifiers::NONE, Key::Delete)
            {
                state.refuse_completion();
            }
            if input.consume_key(Modifiers::NONE, Key::ArrowRight)
                || input.consume_key(Modifiers::NONE, Key::End)
                || input.consume_key(Modifiers::NONE, Key::Tab)
            {
                state.accept_completion();
                state.focused = false;
            }
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowUp) {
            state.move_selection(-1);
        }
        if input.consume_key(Modifiers::NONE, Key::ArrowDown) {
            state.move_selection(1);
        }
        if input.consume_key(Modifiers::SHIFT, Key::Tab) {
            state.move_selection(-1);
        }
        if input.consume_key(Modifiers::NONE, Key::Tab) {
            state.move_selection(1);
        }
        for (modifiers, target) in [
            (Modifiers::ALT, Target::Beside),
            (Modifiers::COMMAND, Target::NewTab),
            (Modifiers::NONE, Target::Usual),
        ] {
            if input.consume_key(modifiers, Key::Enter) {
                return Some((state.selected, target));
            }
        }
        None
    })
}

/// Puts the keyboard into the field, and the cursor where typing should start.
fn take_focus(ui: &Ui, state: &mut PaletteState, response: &egui::Response) {
    // A field never has focus while another window is in front, so this may
    // go on for a while. What is selected must not change every time.
    if !response.has_focus() {
        response.request_focus();
    }
    // From here on, keys reach the field by themselves.
    if std::mem::replace(&mut state.focused, true) {
        return;
    }
    if std::mem::take(&mut state.select) {
        kit::select_all(ui.ctx(), response.id, &state.text);
    } else {
        kit::cursor_to_end(ui.ctx(), response.id, &state.text);
    }
}

/// The address field while it is being typed into.
fn show_address(ui: &mut Ui, core: &Core, state: &mut PaletteState, rect: Rect, open: bool) {
    let p = core.palette;
    if !open {
        ui.painter().rect_filled(rect, 16.0, p.raised);
        let stroke = egui::Stroke::new(2.0, p.accent);
        ui.painter()
            .rect_stroke(rect, 16.0, stroke, egui::StrokeKind::Inside);
    }
    let glyph = match state.items.get(state.selected) {
        Some(Item::Go(_) | Item::Visited { .. } | Item::Bookmark { .. })
            if !state.text.is_empty() =>
        {
            icon::GLOBE
        }
        _ => icon::SEARCH,
    };
    let center = egui::pos2(rect.left() + 20.0, rect.center().y);
    kit::glyph(ui.painter(), center, glyph, 16.0, p.quiet);
    let field = Rect::from_min_max(
        egui::pos2(rect.left() + 40.0, rect.top()),
        egui::pos2(rect.right() - 16.0, rect.bottom()),
    );
    let hint = super::toolbar::hint(core);
    let response = ui.put(
        field,
        kit::field(&mut state.text, &hint, p, 14.0)
            .id(Id::unique("palette input"))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(field.width()),
    );
    // What was typed just now is searched for after this, so the guess may be
    // for the text before it.
    if let Some(rest) = state.completion.as_ref().filter(|_| !response.changed()) {
        let painter = ui.painter_at(field);
        let typed = kit::line(&painter, &state.text, regular(14.0), p.text, f32::INFINITY);
        let rest = kit::line(&painter, rest, regular(14.0), p.text, f32::INFINITY);
        let left = field.left() + typed.size().x;
        if left + rest.size().x < field.right() {
            let area = Rect::from_min_size(
                egui::pos2(left, field.center().y - rest.size().y / 2.0),
                rest.size(),
            );
            painter.rect_filled(area, 2.0, p.accent.gamma_multiply(0.28));
            painter.galley(area.min, rest, p.text);
        }
    }
    take_focus(ui, state, &response);
}

fn show_input(ui: &mut Ui, core: &Core, state: &mut PaletteState, rect: Rect) {
    let p = core.palette;
    let stroke = egui::Stroke::new(1.0, p.line);
    ui.painter().hline(rect.x_range(), rect.bottom(), stroke);
    let (glyph, hint) = match state.mode {
        Mode::Split => (icon::COLUMNS, "Which page should go beside this one?"),
        _ => (icon::SEARCH, "Find a tab, page or command"),
    };
    let center = egui::pos2(rect.left() + 26.0, rect.center().y);
    kit::glyph(ui.painter(), center, glyph, 19.0, p.accent);
    let field = Rect::from_min_max(
        egui::pos2(rect.left() + 48.0, rect.top()),
        egui::pos2(rect.right() - 16.0, rect.bottom()),
    );
    let response = ui.put(
        field,
        kit::field(&mut state.text, hint, p, 17.0)
            .id(Id::unique("palette input"))
            .align(egui::Align2::LEFT_CENTER)
            .desired_width(field.width()),
    );
    take_focus(ui, state, &response);
}

fn show_hints(ui: &Ui, p: Palette, state: &PaletteState, rect: Rect) {
    let hints = match state.mode {
        Mode::Split => "Enter to open beside · Esc to close",
        _ => {
            "> commands    @ tabs    ? pages you have read    Ctrl+Enter new tab    Alt+Enter beside"
        }
    };
    let hints = if cfg!(target_os = "macos") {
        hints.replace("Ctrl+", "⌘").replace("Alt+", "⌥")
    } else {
        hints.to_owned()
    };
    let inner = Rect::from_min_max(
        rect.min + Vec2::new(18.0, 0.0),
        rect.max - Vec2::new(18.0, 2.0),
    );
    kit::text(ui.painter(), inner, &hints, regular(12.0), p.quiet);
}

fn show_row(
    ui: &mut Ui,
    core: &mut Core,
    state: &mut PaletteState,
    index: usize,
    rect: Rect,
) -> bool {
    let p = core.palette;
    let response = ui.interact(rect, Id::unique(("result", index)), Sense::click());
    // Only a pointer that moves takes over from the keyboard.
    if response.hovered() && ui.input(|input| input.pointer.is_moving()) {
        state.selected = index;
    }
    let selected = state.selected == index;
    if selected {
        ui.painter().rect_filled(rect, 9.0, p.selected);
    }
    let item = &state.items[index];
    let mut row = Row {
        title: String::new(),
        detail: String::new(),
        note: String::new(),
        glyph: None,
        host: String::new(),
    };
    let about = |url: &str| {
        let host = Url::parse(url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_owned));
        (
            without_scheme(url).trim_end_matches('/').to_owned(),
            host.unwrap_or_default(),
        )
    };
    match item {
        Item::Go(url) => {
            row.title = without_scheme(url.as_str())
                .trim_end_matches('/')
                .to_owned();
            row.note = "Go".into();
            row.glyph = Some(icon::GLOBE);
        }
        Item::Search(words) => {
            row.title = words.clone();
            row.note = format!("Search {}", core.settings.search.name());
            row.glyph = Some(icon::SEARCH);
        }
        Item::Tab {
            title,
            url,
            workspace,
            ..
        } => {
            row.title.clone_from(title);
            (row.detail, row.host) = about(url);
            row.note = match workspace {
                Some(name) => format!("Tab in {name}"),
                None => "Tab".into(),
            };
        }
        Item::Workspace { name, .. } => {
            row.title.clone_from(name);
            row.note = "Workspace".into();
            row.glyph = Some(icon::WORKSPACE);
        }
        Item::Command(command) => {
            row.title = command.label().to_owned();
            row.note = command.shown_keys();
            row.glyph = Some(glyph_for(*command));
        }
        Item::Bookmark { url, title } | Item::Visited { url, title } => {
            (row.detail, row.host) = about(url);
            row.title.clone_from(title);
            if matches!(item, Item::Bookmark { .. }) {
                row.note = "Bookmark".into();
            }
        }
        Item::Remembered(page) => {
            row.title.clone_from(&page.title);
            (row.detail, row.host) = about(&page.url);
        }
    }
    if row.title.trim().is_empty() {
        row.title = std::mem::take(&mut row.detail);
    }
    response.widget_info(|| {
        egui::WidgetInfo::selected(egui::Role::ListBoxOption, true, selected, &row.title)
    });
    let line = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 38.0));
    draw(ui, core, &row, line, selected);
    if let Item::Remembered(page) = &state.items[index] {
        let area = Rect::from_min_max(
            egui::pos2(rect.left() + 42.0, rect.top() + 33.0),
            rect.max - Vec2::new(12.0, 4.0),
        );
        excerpt(ui, p, page, area, 1);
    }
    response.clicked()
}

struct Row {
    title: String,
    detail: String,
    note: String,
    glyph: Option<&'static str>,
    host: String,
}

fn draw(ui: &Ui, core: &mut Core, row: &Row, rect: Rect, selected: bool) {
    let p = core.palette;
    let painter = ui.painter_at(rect);
    let center = egui::pos2(rect.left() + 20.0, rect.center().y);
    match row.glyph {
        Some(glyph) => kit::glyph(&painter, center, glyph, 17.0, p.quiet),
        None => {
            let texture = core.icon(ui.ctx(), &row.host);
            let name = row.host.strip_prefix("www.").unwrap_or(&row.host);
            let tile = Rect::from_center_size(center, Vec2::splat(18.0));
            kit::site_icon(&painter, tile, texture, name, p, false);
        }
    }
    let mut right = rect.right() - 12.0;
    if !row.note.is_empty() {
        let note = kit::line(&painter, &row.note, regular(12.5), p.quiet, 220.0);
        right -= note.size().x;
        painter.galley(
            egui::pos2(right, rect.center().y - note.size().y / 2.0),
            note,
            p.quiet,
        );
        right -= 14.0;
    }
    let left = rect.left() + 42.0;
    let room = (right - left).max(0.0);
    let title_room = if row.detail.is_empty() {
        room
    } else {
        room * 0.66
    };
    let area = |left: f32, width: f32| {
        Rect::from_min_size(
            egui::pos2(left, rect.top()),
            Vec2::new(width, rect.height()),
        )
    };
    let font = if selected { bold(14.5) } else { regular(14.5) };
    let used = kit::text(&painter, area(left, title_room), &row.title, font, p.text);
    let detail = area(left + used + 12.0, (room - used - 12.0).max(0.0));
    if detail.width() > 40.0 {
        kit::text(&painter, detail, &row.detail, regular(13.0), p.quiet);
    }
}

/// Text from a page with the words that matched picked out.
pub fn excerpt(ui: &Ui, p: Palette, page: &comet_store::PageMatch, rect: Rect, rows: usize) -> f32 {
    let mut job = egui::text::LayoutJob::default();
    for (part, matched) in page.excerpt_parts() {
        let part = one_line(part);
        let (font, color) = if matched {
            (bold(13.0), p.accent)
        } else {
            (regular(13.0), p.quiet)
        };
        job.append(&part, 0.0, egui::TextFormat::simple(font, color));
    }
    job.wrap = egui::text::TextWrapping {
        max_width: rect.width(),
        max_rows: rows,
        break_anywhere: false,
        ..Default::default()
    };
    let galley = ui.painter().layout_job(job);
    let height = galley.size().y;
    ui.painter().galley(rect.min, galley, Color32::PLACEHOLDER);
    height
}

/// Turns every run of white space into a single space, also at the ends.
fn one_line(text: &str) -> String {
    let mut line = String::with_capacity(text.len());
    for character in text.chars() {
        if !character.is_whitespace() {
            line.push(character);
        } else if !line.ends_with(' ') {
            line.push(' ');
        }
    }
    line
}

fn glyph_for(command: Command) -> &'static str {
    use Command as C;
    match command {
        C::NewTab | C::NewWorkspace => icon::PLUS,
        C::CloseTab | C::CloseBranch | C::ClosePane | C::Quit => icon::CLOSE,
        C::Back => icon::BACK,
        C::Forward => icon::FORWARD,
        C::Reload | C::ReopenTab => icon::RELOAD,
        C::Stop => icon::CLOSE,
        C::SleepTab | C::SleepOthers | C::ThemeDark => icon::MOON,
        C::Find | C::Address | C::ZoomIn | C::ZoomOut | C::ZoomReset => icon::SEARCH,
        C::Reader => icon::BOOK,
        C::Split | C::NextPane | C::EvenPanes => icon::COLUMNS,
        C::EditWorkspace | C::NextWorkspace | C::PreviousWorkspace => icon::WORKSPACE,
        C::DeleteWorkspace | C::ClearHour | C::ClearHistory | C::ClearCookies => icon::TRASH,
        C::PrivateWindow => icon::PRIVATE,
        C::Bookmark | C::Bookmarks => icon::BOOKMARK,
        C::History | C::TimeTravel | C::ToggleMemory => icon::HISTORY,
        C::Downloads => icon::DOWNLOAD,
        C::Privacy | C::ToggleBlocking => icon::SHIELD,
        C::Settings => icon::SETTINGS,
        _ => icon::COMMAND,
    }
}
