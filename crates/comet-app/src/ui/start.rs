//! What an empty tab shows: a comet on its orbit, where the time of day puts
//! it, and the ways back to where you have been.

use egui::{Id, Painter, Rect, Sense, Stroke, Ui, Vec2};
use url::Url;

use super::kit::{self, bold, icon, regular};
use crate::commands::Command;
use crate::core::{Core, now};
use crate::theme::{Palette, mix};

const COLUMNS: usize = 5;
const TILE: Vec2 = Vec2::new(112.0, 104.0);

pub fn show(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let rect = ui.max_rect();
    ui.painter().rect_filled(rect, 0.0, p.raised);
    let time = time::OffsetDateTime::now_utc().to_offset(core.local_offset);
    let hours = f32::from(time.hour()) + f32::from(time.minute()) / 60.0;
    // The clock moves on even when nothing else happens.
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_secs(60));

    let width = 580.0_f32.min(rect.width() - 48.0);
    if width < 160.0 {
        return;
    }
    // Sky, field and sites, held together a little above the middle.
    let sky_height = (rect.height() * 0.36).clamp(0.0, 250.0);
    let whole = sky_height + 48.0 + 34.0 + 2.0 * TILE.y;
    let top = rect.top() + ((rect.height() - whole) * 0.32).max(0.0);
    let sky = Rect::from_min_size(
        egui::pos2(rect.left(), top),
        Vec2::new(rect.width(), sky_height),
    );
    if sky.height() > 130.0 {
        draw_orbit(ui.painter(), p, sky, hours);
    }
    let left = rect.center().x - width / 2.0;
    let search = Rect::from_min_size(egui::pos2(left, sky.bottom()), Vec2::new(width, 48.0));
    show_search(ui, core, search);

    let mut top = search.bottom() + 34.0;
    if core.is_private() {
        let note = "Nothing you do in this window is written to disk: no history, no cookies, \
                    no time travel. Only files you download are kept. Websites and your network can still see you.";
        let galley = ui
            .painter()
            .layout(note.to_owned(), regular(14.0), p.quiet, width);
        ui.painter().galley(egui::pos2(left, top), galley, p.quiet);
        return;
    }
    let history = &core.history;
    let sites = core
        .ui
        .favourites
        .get_or_insert_with(|| {
            let found = history.favourites(now(), 2 * COLUMNS);
            found.into_iter().cloned().collect()
        })
        .clone();
    let columns = COLUMNS.min((width / TILE.x) as usize).max(1);
    let mut go = None;
    for row in sites.chunks(columns) {
        if top + TILE.y > rect.bottom() {
            break;
        }
        let mut left = rect.center().x - row.len() as f32 * TILE.x / 2.0;
        for site in row {
            let area = Rect::from_min_size(egui::pos2(left, top), TILE);
            left += TILE.x;
            if show_site(ui, core, site, area) {
                go = Url::parse(&site.url).ok();
            }
        }
        top += TILE.y;
    }
    if let Some(url) = go {
        core.open(url);
    }
}

/// A site that people keep coming back to: its icon on a disc, and its name.
fn show_site(ui: &Ui, core: &mut Core, site: &comet_store::HistoryEntry, area: Rect) -> bool {
    let p = core.palette;
    let host = Url::parse(&site.url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    let name = host.strip_prefix("www.").unwrap_or(&host);
    let label = if name.is_empty() { &site.title } else { name };
    let response = ui
        .interact(area, Id::unique(("site", &site.url)), Sense::click())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, label));
    if response.hovered() || response.has_focus() {
        ui.painter().rect_filled(area.shrink(3.0), 12.0, p.hover);
    }
    let center = egui::pos2(area.center().x, area.top() + 40.0);
    ui.painter().circle_filled(center, 24.0, p.field);
    let texture = core.icon(ui.ctx(), &host);
    if texture.is_some() {
        let tile = Rect::from_center_size(center, Vec2::splat(24.0));
        kit::site_icon(ui.painter(), tile, texture, name, p, false);
    } else {
        let letter = label.chars().find(|c| c.is_alphanumeric());
        let letter: String = letter.map_or(String::new(), |c| c.to_uppercase().collect());
        let middle = egui::Align2::CENTER_CENTER;
        ui.painter()
            .text(center, middle, letter, bold(18.0), p.quiet);
    }
    let galley = kit::line(ui.painter(), label, regular(12.5), p.text, TILE.x - 18.0);
    let at = egui::pos2(center.x - galley.size().x / 2.0, area.top() + 74.0);
    ui.painter().galley(at, galley, p.text);
    let clicked = response.clicked();
    response.on_hover_text(format!("{}\n{}", site.title, site.url));
    clicked
}

fn show_search(ui: &Ui, core: &mut Core, rect: Rect) {
    let p = core.palette;
    let response = ui
        .interact(rect, Id::unique("start search"), Sense::click())
        .on_hover_cursor(egui::CursorIcon::Text);
    let hint = super::toolbar::hint(core);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &hint));
    let shadow = egui::Shadow {
        offset: [0, 1],
        blur: if response.hovered() { 12 } else { 6 },
        spread: 0,
        color: p.shadow.gamma_multiply(0.55),
    };
    ui.painter()
        .add(shadow.as_shape(rect, egui::CornerRadius::same(24)));
    ui.painter().rect_filled(rect, 24.0, p.raised);
    ui.painter().rect_stroke(
        rect,
        24.0,
        Stroke::new(1.0, p.line),
        egui::StrokeKind::Inside,
    );
    let glyph = egui::pos2(rect.left() + 26.0, rect.center().y);
    kit::glyph(ui.painter(), glyph, icon::SEARCH, 18.0, p.quiet);
    let label = Rect::from_min_max(
        egui::pos2(rect.left() + 48.0, rect.top()),
        rect.max - Vec2::new(16.0, 0.0),
    );
    kit::text(ui.painter(), label, &hint, regular(15.5), p.quiet);
    if response.clicked() {
        core.run(Command::Address);
    }
}

/// One revolution a day, nearest the sun at noon. The tail points away from
/// the sun and grows as the comet gets closer, as real ones do.
fn draw_orbit(painter: &Painter, p: Palette, sky: Rect, hours: f32) {
    let half = Vec2::new(
        (sky.width() * 0.36).min(380.0),
        (sky.height() * 0.33).min(120.0),
    );
    let center = sky.center() + Vec2::new(0.0, 4.0);
    let eccentricity = 0.78;
    let sun = center + Vec2::new(half.x * eccentricity, 0.0);
    let tilt = -0.10_f32;
    let turn = |point: Vec2| {
        let (sin, cos) = tilt.sin_cos();
        center + Vec2::new(point.x * cos - point.y * sin, point.x * sin + point.y * cos)
    };
    let sun = turn(sun - center);
    let at = |hours: f32| {
        let angle = (hours - 12.0) / 24.0 * std::f32::consts::TAU;
        turn(Vec2::new(half.x * angle.cos(), half.y * angle.sin()))
    };

    if p.dark {
        for star in 0..70_u32 {
            // The same sky every time.
            let mixed = star.wrapping_mul(2_654_435_761).rotate_left(13) ^ 0x9e37_79b9;
            let x = (mixed & 0xffff) as f32 / 65_535.0;
            let y = (mixed >> 16) as f32 / 65_535.0;
            let point = sky.min + Vec2::new(x, y) * sky.size();
            let size = 0.5 + (mixed % 7) as f32 / 10.0;
            painter.circle_filled(point, size, p.quiet.gamma_multiply(0.45));
        }
    }

    // The way already travelled today is drawn in the accent.
    const STEPS: u32 = 192;
    let step = 24.0 / STEPS as f32;
    for index in 0..STEPS {
        let start = index as f32 * step;
        let color = if start < hours {
            mix(p.line, p.accent, 0.55)
        } else {
            p.line
        };
        painter.line_segment([at(start), at(start + step)], Stroke::new(1.4, color));
    }
    for hour in [0.0_f32, 6.0, 12.0, 18.0] {
        painter.circle_filled(at(hour), 2.4, mix(p.raised, p.quiet, 0.8));
    }
    painter.circle_filled(sun, 7.0, mix(p.raised, p.text, 0.85));
    for ray in 0..12 {
        let direction = Vec2::angled(ray as f32 / 12.0 * std::f32::consts::TAU);
        let ends = [sun + direction * 11.0, sun + direction * 14.5];
        painter.line_segment(ends, Stroke::new(1.2, mix(p.raised, p.quiet, 0.8)));
    }

    let head = at(hours);
    let away = (head - sun).normalized();
    let closeness = 1.0 - ((head - sun).length() / (half.x * (1.0 + eccentricity))).clamp(0.0, 1.0);
    let length = 46.0 + 120.0 * closeness;
    for (turn, reach, width) in [(0.0_f32, 1.0, 9.0), (0.13, 0.72, 7.0), (-0.13, 0.72, 7.0)] {
        let (sin, cos) = turn.sin_cos();
        let along = Vec2::new(away.x * cos - away.y * sin, away.x * sin + away.y * cos);
        let color = p.accent.gamma_multiply(0.55);
        super::toolbar::tail(painter, head, along, length * reach, width, color);
    }
    painter.circle_filled(head, 7.5, p.accent);
    painter.circle_filled(head, 3.6, mix(p.accent, p.raised, 0.75));
    let label = format!(
        "{:02}:{:02}",
        hours as u32,
        (hours.fract() * 60.0).round() as u32
    );
    // Inside the orbit, where neither the path nor the tail can be.
    let side = head + (center - head).normalized() * 38.0;
    painter.text(
        side,
        egui::Align2::CENTER_CENTER,
        label,
        bold(13.0),
        p.quiet,
    );
}
