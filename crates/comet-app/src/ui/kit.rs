//! The small pieces that everything else is built from.

use std::sync::Arc;

use comet_engine::CursorIcon;
use egui::text::{LayoutJob, TextWrapping};
use egui::{
    Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, Galley, Id, Painter, Pos2,
    Rect, Response, Sense, Stroke, StrokeKind, Ui, Vec2,
};

use crate::theme::{ACCENTS, Palette};

pub mod icon {
    pub const BACK: &str = "\u{e058}";
    pub const FORWARD: &str = "\u{e06c}";
    pub const RELOAD: &str = "\u{e036}";
    pub const CLOSE: &str = "\u{e4f6}";
    pub const PLUS: &str = "\u{e3d4}";
    pub const SHIELD: &str = "\u{e40c}";
    pub const SHIELD_OFF: &str = "\u{e410}";
    pub const BOOK: &str = "\u{e0e6}";
    pub const COLUMNS: &str = "\u{e546}";
    pub const MOON: &str = "\u{e330}";
    pub const BOOKMARK: &str = "\u{e0ea}";
    pub const SEARCH: &str = "\u{e30c}";
    pub const HISTORY: &str = "\u{e1a0}";
    pub const DOWNLOAD: &str = "\u{e20c}";
    pub const SETTINGS: &str = "\u{e270}";
    pub const LOCK: &str = "\u{e308}";
    pub const CLOSED: &str = "\u{e13a}";
    pub const OPEN: &str = "\u{e136}";
    pub const GLOBE: &str = "\u{e288}";
    pub const TRASH: &str = "\u{e4a6}";
    pub const PRIVATE: &str = "\u{e224}";
    pub const COMMAND: &str = "\u{e1c4}";
    pub const FOLDER: &str = "\u{e256}";
    pub const WARNING: &str = "\u{e4e0}";
    pub const WORKSPACE: &str = "\u{e0ee}";
    pub const STAR: &str = "\u{e46a}";
    pub const BOOKMARKS: &str = "\u{e5f0}";
    pub const MORE: &str = "\u{e208}";
    pub const PIN: &str = "\u{e3e2}";
    pub const UNPIN: &str = "\u{e3e4}";
    pub const UP: &str = "\u{e13c}";
    pub const COPY: &str = "\u{e1ca}";
    pub const LINK: &str = "\u{e2e2}";
    pub const MINUS: &str = "\u{e32a}";
    pub const ZOOM: &str = "\u{e310}";
    pub const FIND: &str = "\u{e23a}";
    pub const FULLSCREEN: &str = "\u{e1d0}";
    pub const KEYBOARD: &str = "\u{e2d8}";
    pub const PENCIL: &str = "\u{e3b4}";
    pub const POWER: &str = "\u{e3da}";
    pub const CODE: &str = "\u{e1bc}";
    pub const SOUND: &str = "\u{e44a}";
    pub const MUTED: &str = "\u{e45a}";
    pub const FIT_WIDTH: &str = "\u{e534}";
}

const BOLD: &str = "bold";
const ICONS: &str = "icons";

pub fn regular(size: f32) -> FontId {
    FontId::proportional(size)
}

pub fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub fn icons(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(ICONS.into()))
}

/// The Mac's own font, in the weight asked for, so that the window looks like
/// it belongs there. It ships with the system, so we only read it.
fn mac_font(weight: f32) -> Option<FontData> {
    static FILE: std::sync::OnceLock<Option<&'static [u8]>> = std::sync::OnceLock::new();
    if !cfg!(target_os = "macos") {
        return None;
    }
    let bytes = (*FILE.get_or_init(|| {
        let bytes = std::fs::read("/System/Library/Fonts/SFNS.ttf").ok()?;
        // Fonts are kept until the browser closes, and there is only one of these.
        Some(&*Box::leak(bytes.into_boxed_slice()))
    }))?;
    let mut font = FontData::from_static(bytes);
    font.tweak.coords = egui::epaint::text::VariationCoords::new([("wght", weight)]);
    Some(font)
}

/// The system's font on a Mac. Elsewhere Atkinson Hyperlegible, because telling
/// similar letters apart matters in addresses. Then egui's own fonts, then
/// whatever this computer has for scripts that neither covers.
pub fn fonts(system: Vec<(String, FontData)>) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let fallbacks: Vec<String> = fonts
        .families
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .chain(system.iter().map(|(name, _)| name.clone()))
        .collect();
    for (name, data) in system {
        fonts.font_data.insert(name, Arc::new(data));
    }
    for (name, family, data) in [
        (
            "atkinson",
            FontFamily::Proportional,
            &include_bytes!("../../assets/AtkinsonHyperlegible-Regular.ttf")[..],
        ),
        (
            "atkinson-bold",
            FontFamily::Name(BOLD.into()),
            &include_bytes!("../../assets/AtkinsonHyperlegible-Bold.ttf")[..],
        ),
        (
            "phosphor",
            FontFamily::Name(ICONS.into()),
            &include_bytes!("../../assets/Phosphor.ttf")[..],
        ),
    ] {
        fonts
            .font_data
            .insert(name.to_owned(), Arc::new(FontData::from_static(data)));
        let mut list = vec![name.to_owned()];
        if name != "phosphor" {
            list.extend(fallbacks.iter().cloned());
        }
        fonts.families.insert(family, list);
    }
    for (name, family, weight) in [
        ("system", FontFamily::Proportional, 400.0),
        ("system-bold", FontFamily::Name(BOLD.into()), 600.0),
    ] {
        if let Some(font) = mac_font(weight) {
            fonts.font_data.insert(name.to_owned(), Arc::new(font));
            let list = fonts.families.entry(family).or_default();
            list.insert(0, name.to_owned());
        }
    }
    fonts
}

pub fn apply_style(ctx: &egui::Context, p: Palette) {
    ctx.set_theme(if p.dark {
        egui::Theme::Dark
    } else {
        egui::Theme::Light
    });
    let id = egui::Id::unique("applied style");
    let key = (p.dark, p.accent, p.surface);
    if ctx.data(|data| data.get_temp::<(bool, Color32, Color32)>(id)) == Some(key) {
        return;
    }
    ctx.data_mut(|data| data.insert_temp(id, key));
    ctx.global_style_mut(|style| {
        style.spacing.item_spacing = Vec2::new(8.0, 4.0);
        style.spacing.scroll = egui::style::ScrollStyle::floating();
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.45;
        for font in style.text_styles.values_mut() {
            font.size = 13.5;
        }
        let visuals = &mut style.visuals;
        visuals.override_text_color = Some(p.text);
        visuals.panel_fill = p.surface;
        visuals.window_fill = p.raised;
        visuals.window_stroke = Stroke::new(1.0, p.line);
        visuals.window_corner_radius = 8.into();
        visuals.menu_corner_radius = 6.into();
        visuals.popup_shadow = egui::Shadow {
            offset: [0, 4],
            blur: 16,
            spread: 0,
            color: p.shadow,
        };
        visuals.selection.bg_fill = p.accent.gamma_multiply(0.35);
        visuals.selection.stroke = Stroke::new(1.0, p.text);
        visuals.text_cursor.stroke = Stroke::new(2.0, p.accent);
        visuals.extreme_bg_color = p.sunken;
    });
}

/// One line of text, shortened with an ellipsis if it does not fit.
pub fn line(
    painter: &Painter,
    text: &str,
    font: FontId,
    color: Color32,
    width: f32,
) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.replace(['\n', '\r', '\t'], " "), font, color);
    job.wrap = TextWrapping {
        max_width: width.max(0.0),
        max_rows: 1,
        break_anywhere: true,
        ..TextWrapping::default()
    };
    painter.layout_job(job)
}

/// Draws one line of text centred vertically in `rect` and returns its width.
pub fn text(painter: &Painter, rect: Rect, text: &str, font: FontId, color: Color32) -> f32 {
    let galley = line(painter, text, font, color, rect.width());
    let size = galley.size();
    painter.galley(
        egui::pos2(rect.left(), rect.center().y - size.y / 2.0),
        galley,
        color,
    );
    size.x
}

pub fn glyph(painter: &Painter, center: Pos2, glyph: &str, size: f32, color: Color32) {
    painter.text(center, Align2::CENTER_CENTER, glyph, icons(size), color);
}

/// The sign on a tab that can be heard or has been muted. Pressing it changes that.
pub fn speaker(ui: &Ui, p: Palette, id: Id, center: Pos2, size: f32, muted: bool) -> Response {
    let button = Rect::from_center_size(center, Vec2::splat(size + 7.0));
    let response = ui.interact(button, id, Sense::click());
    let (glyph, tip) = if muted {
        (icon::MUTED, "Unmute tab")
    } else {
        (icon::SOUND, "Mute tab")
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, tip));
    let ink = if response.hovered() { p.text } else { p.quiet };
    self::glyph(ui.painter(), center, glyph, size, ink);
    response.on_hover_text(tip)
}

/// One line that fades out at its end instead of breaking off, over `behind`.
pub fn fading_text(
    painter: &Painter,
    rect: Rect,
    text: &str,
    font: FontId,
    color: Color32,
    behind: Color32,
) {
    let galley = line(painter, text, font, color, f32::INFINITY);
    let (width, height) = (galley.size().x, galley.size().y);
    let painter = painter.with_clip_rect(rect.intersect(painter.clip_rect()));
    let at = egui::pos2(rect.left(), rect.center().y - height / 2.0);
    painter.galley(at, galley, color);
    if width > rect.width() {
        let clear = Color32::from_rgba_unmultiplied(behind.r(), behind.g(), behind.b(), 0);
        let start = (rect.right() - 22.0).max(rect.left());
        let mut mesh = egui::Mesh::default();
        for (x, color) in [(start, clear), (rect.right(), behind)] {
            mesh.colored_vertex(egui::pos2(x, rect.top()), color);
            mesh.colored_vertex(egui::pos2(x, rect.bottom()), color);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(1, 2, 3);
        painter.add(mesh);
    }
}

pub fn check(painter: &Painter, center: Pos2, color: Color32) {
    let points = [(-4.5, 0.2), (-1.3, 3.4), (4.8, -3.6)]
        .map(|(x, y)| center + Vec2::new(x, y))
        .to_vec();
    painter.line(points, Stroke::new(1.8, color));
}

/// A filled star, which the icon font only has in outline.
pub fn star(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    let mut mesh = egui::Mesh::default();
    mesh.colored_vertex(center, color);
    for point in 0..10_u32 {
        let reach = if point % 2 == 0 { radius } else { radius * 0.5 };
        let angle = (point as f32 / 10.0 - 0.25) * std::f32::consts::TAU;
        mesh.colored_vertex(center + Vec2::angled(angle) * reach, color);
        mesh.add_triangle(0, point + 1, (point + 1) % 10 + 1);
    }
    painter.add(mesh);
    glyph(painter, center, icon::STAR, 17.0, color);
}

/// Selects everything in a text field, so that typing replaces it.
pub fn select_all(ctx: &egui::Context, id: egui::Id, text: &str) {
    select(ctx, id, 0, text.chars().count());
}

pub fn cursor_to_end(ctx: &egui::Context, id: egui::Id, text: &str) {
    let end = text.chars().count();
    select(ctx, id, end, end);
}

fn select(ctx: &egui::Context, id: egui::Id, from: usize, to: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut state = egui::TextEdit::load_state(ctx, id).unwrap_or_default();
    let range = CCursorRange::two(CCursor::new(from), CCursor::new(to));
    state.cursor.set_char_range(Some(range));
    egui::TextEdit::store_state(ctx, id, state);
}

/// A square button with an icon.
pub fn icon_button(
    ui: &mut Ui,
    p: Palette,
    rect: Rect,
    icon: &str,
    enabled: bool,
    tip: &str,
) -> Response {
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, ui.scope_id().with(("icon", icon, tip)), sense);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, tip));
    let hovered = enabled && response.hovered();
    if hovered || response.has_focus() {
        ui.painter().rect_filled(rect, rect.height() / 2.0, p.hover);
    }
    let color = match (enabled, hovered) {
        (false, _) => p.quiet.gamma_multiply(0.45),
        (true, true) => p.text,
        (true, false) => p.quiet,
    };
    glyph(ui.painter(), rect.center(), icon, 17.0, color);
    response.on_hover_text(tip)
}

#[derive(Clone, Copy, PartialEq)]
pub enum Weight {
    Primary,
    Quiet,
    Danger,
}

pub fn button(ui: &mut Ui, p: Palette, label: &str, weight: Weight) -> Response {
    let ink = match weight {
        Weight::Primary => p.on_accent(),
        Weight::Quiet => p.text,
        Weight::Danger => p.warning,
    };
    let galley = line(ui.painter(), label, bold(13.5), ink, 400.0);
    let (rect, response) =
        ui.allocate_exact_size(galley.size() + Vec2::new(24.0, 14.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let active = response.hovered() || response.has_focus();
    let painter = ui.painter();
    match weight {
        Weight::Primary => {
            let fill = if active {
                crate::theme::mix(p.accent, p.text, 0.15)
            } else {
                p.accent
            };
            painter.rect_filled(rect, 6.0, fill);
        }
        Weight::Quiet | Weight::Danger => {
            if active {
                painter.rect_filled(rect, 6.0, p.hover);
            }
            let stroke = Stroke::new(
                1.0,
                if weight == Weight::Danger {
                    p.warning
                } else {
                    p.line
                },
            );
            painter.rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);
        }
    }
    painter.galley(rect.center() - galley.size() / 2.0, galley, ink);
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A row with a label, an explanation and a switch. Returns whether it was flipped.
pub fn switch(ui: &mut Ui, p: Palette, label: &str, note: &str, on: bool) -> bool {
    let width = ui.available_width();
    let note = (!note.is_empty()).then(|| {
        ui.painter()
            .layout(note.to_owned(), regular(12.5), p.quiet, width - 56.0)
    });
    let height = 24.0 + note.as_ref().map_or(0.0, |note| note.size().y + 2.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, label));
    let row = Rect::from_min_size(rect.min, Vec2::new(width - 56.0, 24.0));
    text(ui.painter(), row, label, regular(14.0), p.text);
    if let Some(note) = note {
        ui.painter()
            .galley(rect.min + Vec2::new(0.0, 25.0), note, p.quiet);
    }
    let track = Rect::from_min_size(
        egui::pos2(rect.right() - 36.0, rect.top() + 2.0),
        Vec2::new(36.0, 20.0),
    );
    let at = ui.ctx().animate_bool_with_time(response.id, on, 0.12);
    let fill = crate::theme::mix(p.line, p.accent, at);
    ui.painter().rect_filled(track, 10.0, fill);
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_stroke(track, 10.0, Stroke::new(1.5, p.quiet), StrokeKind::Outside);
    }
    let knob = egui::pos2(track.left() + 10.0 + 16.0 * at, track.center().y);
    let ink = crate::theme::mix(p.raised, p.on_accent(), at);
    ui.painter().circle_filled(knob, 7.0, ink);
    response.clicked()
}

/// A row of choices of which one is taken. Returns a newly chosen one.
pub fn choices<T: Copy + PartialEq>(
    ui: &mut Ui,
    p: Palette,
    options: &[(T, &str)],
    current: T,
) -> Option<T> {
    let mut chosen = None;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for (value, label) in options {
            let selected = *value == current;
            let ink = if selected { p.on_accent() } else { p.text };
            let galley = line(ui.painter(), label, regular(13.5), ink, 300.0);
            let size = galley.size() + Vec2::new(20.0, 10.0);
            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, selected, *label)
            });
            let fill = match (selected, response.hovered()) {
                (true, _) => p.accent,
                (false, true) => p.hover,
                (false, false) => p.sunken,
            };
            ui.painter().rect_filled(rect, 5.0, fill);
            if response.has_focus() {
                let stroke = Stroke::new(1.5, p.text);
                ui.painter()
                    .rect_stroke(rect, 5.0, stroke, StrokeKind::Outside);
            }
            ui.painter()
                .galley(rect.center() - galley.size() / 2.0, galley, ink);
            if response.clicked() && !selected {
                chosen = Some(*value);
            }
        }
    });
    chosen
}

/// A text field without egui's usual box around it.
pub fn field<'t>(text: &'t mut String, hint: &str, p: Palette, size: f32) -> egui::TextEdit<'t> {
    egui::TextEdit::singleline(text)
        .font(regular(size))
        .text_color(p.text)
        .hint_text(
            egui::RichText::new(hint)
                .font(regular(size))
                .color(p.quiet.gamma_multiply(0.85)),
        )
        .frame(egui::Frame::NONE)
        .margin(egui::Margin::ZERO)
}

/// A field in a well, as wide as there is room.
pub fn boxed_field(ui: &mut Ui, p: Palette, text: &mut String, hint: &str) -> Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, p.sunken);
    let inner = rect.shrink2(Vec2::new(11.0, 8.0));
    let response = ui.put(
        inner,
        field(text, hint, p, 14.0).desired_width(inner.width()),
    );
    if response.has_focus() {
        let stroke = Stroke::new(1.5, p.accent);
        ui.painter()
            .rect_stroke(rect, 6.0, stroke, StrokeKind::Inside);
    }
    response
}

/// A site's icon, or a tile with its first letter.
pub fn site_icon(
    painter: &Painter,
    rect: Rect,
    texture: Option<egui::TextureId>,
    name: &str,
    p: Palette,
    faded: bool,
) {
    match texture {
        Some(texture) => {
            let uv = Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0));
            let tint = Color32::from_white_alpha(if faded { 110 } else { 255 });
            painter.image(texture, rect, uv, tint);
        }
        None => {
            let letter = name
                .chars()
                .find(|c| c.is_alphanumeric())
                .map(|c| c.to_uppercase().to_string());
            let ink = if faded {
                p.quiet.gamma_multiply(0.7)
            } else {
                p.quiet
            };
            painter.rect_filled(rect, 3.5, p.line);
            match letter {
                Some(letter) => {
                    painter.text(
                        rect.center(),
                        Align2::CENTER_CENTER,
                        letter,
                        bold(10.5),
                        ink,
                    );
                }
                None => glyph(painter, rect.center(), icon::GLOBE, 13.0, ink),
            }
        }
    }
}

/// The floating panel that prompts and menus sit on.
pub fn panel(p: Palette) -> egui::Frame {
    egui::Frame::NONE
        .fill(p.raised)
        .stroke(Stroke::new(1.0, p.line))
        .corner_radius(10)
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 32,
            spread: 0,
            color: p.shadow,
        })
}

pub fn cursor(cursor: CursorIcon) -> egui::CursorIcon {
    use egui::CursorIcon as E;
    match cursor {
        CursorIcon::ContextMenu => E::ContextMenu,
        CursorIcon::Help => E::Help,
        CursorIcon::Pointer => E::PointingHand,
        CursorIcon::Progress => E::Progress,
        CursorIcon::Wait => E::Wait,
        CursorIcon::Cell => E::Cell,
        CursorIcon::Crosshair => E::Crosshair,
        CursorIcon::Text => E::Text,
        CursorIcon::VerticalText => E::VerticalText,
        CursorIcon::Alias => E::Alias,
        CursorIcon::Copy => E::Copy,
        CursorIcon::Move => E::Move,
        CursorIcon::NoDrop => E::NoDrop,
        CursorIcon::NotAllowed => E::NotAllowed,
        CursorIcon::Grab => E::Grab,
        CursorIcon::Grabbing => E::Grabbing,
        CursorIcon::AllScroll => E::AllScroll,
        CursorIcon::EwResize | CursorIcon::ColResize => E::ResizeHorizontal,
        CursorIcon::NsResize | CursorIcon::RowResize => E::ResizeVertical,
        CursorIcon::NeswResize => E::ResizeNeSw,
        CursorIcon::NwseResize => E::ResizeNwSe,
        CursorIcon::EResize => E::ResizeEast,
        CursorIcon::SeResize => E::ResizeSouthEast,
        CursorIcon::SResize => E::ResizeSouth,
        CursorIcon::SwResize => E::ResizeSouthWest,
        CursorIcon::WResize => E::ResizeWest,
        CursorIcon::NwResize => E::ResizeNorthWest,
        CursorIcon::NResize => E::ResizeNorth,
        CursorIcon::NeResize => E::ResizeNorthEast,
        CursorIcon::ZoomIn => E::ZoomIn,
        CursorIcon::ZoomOut => E::ZoomOut,
        _ => E::Default,
    }
}

/// Whether the pointer went down outside `rect`. Unlike egui's `clicked_elsewhere`, this
/// is not true for the end of the click that opened a menu.
pub fn pressed_outside(ctx: &egui::Context, rect: Rect) -> bool {
    ctx.input(|input| {
        input.pointer.any_pressed()
            && input
                .pointer
                .interact_pos()
                .is_some_and(|at| !rect.contains(at))
    })
}

/// A dot for every accent colour. Returns the one that was picked.
pub fn accents(ui: &mut Ui, p: Palette, chosen: u8) -> Option<u8> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        for (number, option) in ACCENTS.iter().enumerate() {
            let color = Palette::new(p.dark, number as u8, false).accent;
            let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
            let chosen = usize::from(chosen) == number;
            response.widget_info(|| {
                egui::WidgetInfo::selected(egui::Role::RadioButton, true, chosen, option.name)
            });
            ui.painter().circle_filled(rect.center(), 9.0, color);
            if chosen || response.hovered() || response.has_focus() {
                let width = if chosen { 2.0 } else { 1.0 };
                let stroke = Stroke::new(width, color);
                ui.painter().circle_stroke(rect.center(), 12.5, stroke);
            }
            if response.on_hover_text(option.name).clicked() {
                picked = Some(number as u8);
            }
        }
    });
    picked
}
