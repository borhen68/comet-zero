//! Shows a PDF where a page would be: a slim bar with the page number and the
//! size, and below it the pages.

use egui::{
    Align2, Color32, Event, Id, Key, Modifiers, Painter, Pos2, Rect, Sense, Stroke, StrokeKind, Ui,
    Vec2,
};

use super::kit::{self, Weight, bold, icon, icon_button, regular};
use crate::core::Core;
use crate::downloads;
use crate::pdf::{Pdf, Stage};
use crate::tabs::TabId;
use crate::theme::{Palette, mix};

pub const BAR: f32 = 38.0;
const BUTTON: f32 = 28.0;
/// How far an arrow key goes.
const STEP: f32 = 48.0;

/// Things that the bar or the page ask of the browser.
#[derive(Default)]
struct Wants {
    zoom: Option<f32>,
    save: bool,
    unlock: Option<String>,
    copied: Option<String>,
}

pub fn show(ui: &mut Ui, core: &mut Core, id: TabId) {
    let p = core.palette;
    let is_current = core.spaces.tab().id == id;
    let Some(tab) = core.spaces.find_mut(id) else {
        return;
    };
    let zoom = tab.zoom;
    let Some(pdf) = &mut tab.pdf else { return };
    let glides = !core.reduced_motion;
    let mut wants = Wants::default();
    let rect = ui.max_rect();
    let view = rect.with_min_y(rect.top() + BAR);
    // Behind white paper, whatever the theme.
    let behind = if p.dark {
        mix(p.surface, Color32::WHITE, 0.12)
    } else {
        mix(p.surface, Color32::BLACK, 0.2)
    };
    ui.painter().rect_filled(view, 0.0, behind);
    let longest_side = ui.input(|input| input.max_texture_side);
    pdf.lay_out(view.size(), ui.pixels_per_point(), longest_side, zoom);
    pdf.upload(ui.ctx());
    if matches!(pdf.stage, Stage::Open) {
        move_around(ui, pdf, view, is_current, &mut wants);
        let seconds = if glides {
            ui.input(|input| input.stable_dt.min(0.1))
        } else {
            f32::INFINITY
        };
        if pdf.move_on(seconds) {
            ui.ctx().request_repaint();
        }
        select(ui, pdf, view, is_current);
        show_pages(ui, p, pdf, view);
        show_scrollbars(ui, pdf, view);
    } else {
        show_note(ui, p, pdf, view, is_current, &mut wants);
    }
    show_bar(ui, p, pdf, rect.with_max_y(view.top()), &mut wants);
    if pdf.is_settling() {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(130));
    }
    wants.copied = pdf.copied.take();

    if let Some(password) = wants.unlock {
        pdf.unlock(password);
    }
    if let Some(zoom) = wants.zoom {
        core.set_zoom(id, zoom);
    }
    if wants.save {
        core.save_pdf(id);
    }
    if wants.copied.is_some() {
        core.ui.copy = wants.copied;
    }
}

/// Scrolling, by wheel, touchpad and keyboard, and changing the size with the
/// first two. The keyboard does that through the browser's own commands.
fn move_around(ui: &Ui, pdf: &mut Pdf, view: Rect, is_current: bool, wants: &mut Wants) {
    let pointer = ui.ctx().pointer_latest_pos();
    let is_over = pointer.is_some_and(|at| view.contains(at))
        && pointer.and_then(|at| ui.ctx().layer_id_at(at)) == Some(ui.layer_id());
    if is_over && let Some(at) = pointer {
        let (by, zoom) = ui.input(|input| (input.smooth_scroll_delta(), input.zoom_delta()));
        pdf.scroll_by(-by);
        if zoom != 1.0 {
            let zoom = (pdf.zoom() * zoom).clamp(0.3, 5.0);
            pdf.set_zoom(zoom, at - view.min);
            wants.zoom = Some(zoom);
        }
    }
    let has_keyboard = is_current && ui.ctx().memory(|memory| memory.focused().is_none());
    if !has_keyboard {
        return;
    }
    let page = view.height() - 40.0;
    let end = pdf.scroll_range()[1] as f32;
    let (mut by, mut select_all, mut copy) = (Vec2::ZERO, false, false);
    let mut go_to = None;
    ui.input(|input| {
        for event in &input.events {
            let Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } = event
            else {
                copy |= matches!(event, Event::Copy);
                continue;
            };
            let plain = modifiers.is_none() || *modifiers == Modifiers::SHIFT;
            match key {
                Key::A if modifiers.command => select_all = true,
                Key::ArrowUp if modifiers.command => go_to = Some(0.0),
                Key::ArrowDown if modifiers.command => go_to = Some(end),
                _ if !plain => {}
                Key::ArrowUp => by.y -= STEP,
                Key::ArrowDown => by.y += STEP,
                Key::ArrowLeft => by.x -= STEP,
                Key::ArrowRight => by.x += STEP,
                Key::PageUp => by.y -= page,
                Key::Space if modifiers.shift => by.y -= page,
                Key::PageDown | Key::Space => by.y += page,
                Key::Home => go_to = Some(0.0),
                Key::End => go_to = Some(end),
                _ => {}
            }
        }
    });
    pdf.glide(by);
    if let Some(y) = go_to {
        pdf.scroll_to(pdf.scroll()[0], f64::from(y));
    }
    if select_all {
        pdf.select_all();
    }
    if copy {
        pdf.copy();
    }
}

fn select(ui: &Ui, pdf: &mut Pdf, view: Rect, is_current: bool) {
    let response = ui.interact(view, ui.scope_id().with("pages"), Sense::click_and_drag());
    let Some(pointer) = response.interact_pointer_pos().or(response.hover_pos()) else {
        return;
    };
    let at = (pointer - view.min).to_pos2();
    if response.hovered() && (response.dragged() || pdf.is_over_text(at)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Text);
    }
    let (pressed, extend) = ui.input(|input| {
        let pressed = input.pointer.primary_pressed();
        (pressed, input.modifiers.shift)
    });
    if response.is_pointer_button_down_on() && pressed {
        ui.ctx().memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        let place = pdf.text_at(at);
        pdf.selection = match (pdf.selection, place) {
            (Some((from, _)), Some(place)) if extend => Some((from, place)),
            (_, place) => place.map(|place| (place, place)),
        };
    } else if response.triple_clicked() || response.double_clicked() {
        if let Some(place) = pdf.text_at(at) {
            pdf.select_around(place, response.triple_clicked());
        }
    } else if response.dragged_by(egui::PointerButton::Primary) {
        if let (Some((from, _)), Some(place)) = (pdf.selection, pdf.text_at(at)) {
            pdf.selection = Some((from, place));
        }
        // Dragging past the edge moves on.
        let beyond = (pointer.y - view.bottom()).max(0.0) - (view.top() - pointer.y).max(0.0);
        if beyond != 0.0 && is_current {
            pdf.scroll_by(Vec2::new(0.0, beyond.clamp(-40.0, 40.0)));
            ui.ctx().request_repaint();
        }
    }
}

fn show_pages(ui: &Ui, p: Palette, pdf: &Pdf, view: Rect) {
    let painter = ui.painter().with_clip_rect(view.intersect(ui.clip_rect()));
    let uv = Rect::from_min_max(Pos2::ZERO, egui::pos2(1.0, 1.0));
    let density = ui.pixels_per_point();
    for page in pdf.shown_pages() {
        let place = pdf.place_of(page as usize).translate(view.min.to_vec2());
        let shadow = egui::Shadow {
            offset: [0, 1],
            blur: 6,
            spread: 0,
            color: Color32::from_black_alpha(70),
        };
        painter.add(shadow.as_shape(place, 0));
        painter.rect_filled(place, 0.0, Color32::WHITE);
        let drawn = pdf.drawn(page);
        let pictures = drawn
            .into_iter()
            .flat_map(|drawn| [&drawn.whole, &drawn.detail])
            .flatten();
        for picture in pictures {
            let tile = &picture.tile;
            // One to one if it was drawn for this size, so that it stays sharp.
            let ratio = pdf.scale / tile.scale;
            let ratio = if (ratio * density - 1.0).abs() < 0.001 {
                1.0 / density
            } else {
                ratio
            };
            let min = place.min + Vec2::new(tile.x as f32, tile.y as f32) * ratio;
            let size = Vec2::new(tile.width as f32, tile.height as f32) * ratio;
            let area = Rect::from_min_size(min, size);
            painter.image(picture.texture.id(), area, uv, Color32::WHITE);
        }
        if drawn.is_some_and(|drawn| drawn.failed && drawn.whole.is_none()) {
            painter.text(
                place.intersect(view).center(),
                Align2::CENTER_CENTER,
                "This page could not be drawn",
                regular(14.0),
                Color32::from_gray(90),
            );
        }
        let mark = |[left, top, right, bottom]: [f32; 4], color: Color32| {
            let area = Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom));
            let area = (area * pdf.scale).translate(place.min.to_vec2());
            painter.rect_filled(area, 1.0, color);
        };
        for (area, is_current) in pdf.match_boxes(page) {
            mark(
                area,
                if is_current {
                    Color32::from_rgba_unmultiplied(255, 120, 0, 120)
                } else {
                    Color32::from_rgba_unmultiplied(255, 214, 0, 100)
                },
            );
        }
        // The accent is chosen to be read on light or dark; paper is always light.
        let accent = Palette::new(false, 4, false).accent;
        let ink = if p.dark { accent } else { p.accent };
        for area in pdf.selected_boxes(page) {
            mark(area, ink.gamma_multiply(0.32));
        }
    }
}

fn show_scrollbars(ui: &Ui, pdf: &mut Pdf, view: Rect) {
    const WIDTH: f32 = 12.0;
    let most = pdf.scroll_range();
    for axis in [0, 1] {
        if most[axis] <= 0.0 {
            continue;
        }
        let track = if axis == 0 {
            view.with_min_y(view.bottom() - WIDTH)
                .with_max_x(view.right() - WIDTH)
        } else {
            view.with_min_x(view.right() - WIDTH)
        };
        let length = track.size()[axis];
        let whole = most[axis] as f32 + view.size()[axis];
        let thumb = (length * view.size()[axis] / whole).clamp(36.0_f32.min(length), length);
        let free = f64::from(length - thumb);
        let response = ui.interact(
            track,
            ui.scope_id().with(("scrollbar", axis)),
            Sense::click_and_drag(),
        );
        let mut at = pdf.scroll();
        let start = track.min[axis] + (at[axis] / most[axis] * free) as f32;
        if let Some(pointer) = response.interact_pointer_pos()
            && response.is_pointer_button_down_on()
        {
            let grabbed = ui.scope_id().with("grabbed at");
            let pointer = pointer[axis];
            if ui.input(|input| input.pointer.any_pressed()) {
                let inside = pointer - start;
                let inside = if (0.0..thumb).contains(&inside) {
                    inside
                } else {
                    thumb / 2.0
                };
                ui.ctx().data_mut(|data| data.insert_temp(grabbed, inside));
            }
            let inside = ui.ctx().data(|data| data.get_temp(grabbed)).unwrap_or(0.0);
            let along = f64::from(pointer - inside - track.min[axis]);
            at[axis] = along / free.max(1.0) * most[axis];
            pdf.scroll_to(at[0], at[1]);
            at = pdf.scroll();
        }
        let start = track.min[axis] + (at[axis] / most[axis] * free) as f32;
        let mut bar = track.shrink(3.0);
        bar.min[axis] = start + 3.0;
        bar.max[axis] = start + thumb - 3.0;
        let active = response.hovered() || response.is_pointer_button_down_on();
        // It lies over white paper as well as over the background, dark or light.
        let ink = Color32::from_gray(if active { 110 } else { 140 });
        ui.painter().rect_filled(bar, 3.0, ink);
    }
}

/// What there is instead of pages: how far loading is, a question for the
/// password, or what went wrong.
fn show_note(
    ui: &mut Ui,
    p: Palette,
    pdf: &mut Pdf,
    view: Rect,
    is_current: bool,
    wants: &mut Wants,
) {
    let area = Rect::from_center_size(
        view.center() - Vec2::new(0.0, view.height() * 0.08),
        Vec2::new(380.0_f32.min(view.width() - 32.0).max(0.0), 170.0),
    );
    let title = |ui: &mut Ui, text: &str| {
        ui.label(egui::RichText::new(text).font(bold(16.0)).color(p.text));
    };
    let note = |ui: &mut Ui, text: &str| {
        ui.label(egui::RichText::new(text).font(regular(14.0)).color(p.quiet));
    };
    if matches!(pdf.stage, Stage::Loading) {
        let (received, length) = pdf.progress();
        if received == 0 {
            return;
        }
        let text = match length.filter(|length| *length > 0) {
            Some(length) => format!(
                "Loading {} of {}",
                downloads::size(received),
                downloads::size(length)
            ),
            None => format!("Loading {}", downloads::size(received)),
        };
        let middle = Align2::CENTER_CENTER;
        ui.painter()
            .text(view.center(), middle, text, regular(14.0), p.text);
        return;
    }
    // Its shadow needs some room.
    super::in_rect(ui, "pdf note", area.expand(24.0), |ui| {
        kit::panel(p)
            .outer_margin(24)
            .inner_margin(20)
            .show(ui, |ui| {
                ui.set_width(area.width() - 40.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                match &mut pdf.stage {
                    Stage::Failed(reason) => {
                        title(ui, "This PDF cannot be shown");
                        note(ui, reason);
                        if kit::button(ui, p, "Download it", Weight::Primary).clicked() {
                            wants.save = true;
                        }
                    }
                    Stage::Locked {
                        password,
                        was_wrong,
                        take_focus,
                    } => {
                        title(ui, "This PDF is protected");
                        if *was_wrong {
                            note(ui, "That password does not open it. Try another one.");
                        } else {
                            note(ui, "It can only be read with its password.");
                        }
                        let field = super::prompts::password(ui, p, password);
                        if is_current && std::mem::take(take_focus) {
                            field.request_focus();
                        }
                        let entered =
                            field.lost_focus() && ui.input(|input| input.key_pressed(Key::Enter));
                        let clicked = kit::button(ui, p, "Open", Weight::Primary).clicked();
                        if (entered || clicked) && !password.is_empty() {
                            wants.unlock = Some(password.clone());
                        }
                    }
                    Stage::Loading | Stage::Open => {}
                }
            });
    });
}

fn show_bar(ui: &mut Ui, p: Palette, pdf: &mut Pdf, rect: Rect, wants: &mut Wants) {
    let painter = ui.painter().clone();
    painter.rect_filled(rect, 0.0, p.raised);
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(1.0, p.line),
    );
    let middle = rect.center().y;
    let slot = |left: f32, width: f32| {
        Rect::from_center_size(
            egui::pos2(left + width / 2.0, middle),
            Vec2::new(width, BUTTON),
        )
    };
    if pdf.bytes.is_some() {
        let save = slot(rect.right() - BUTTON - 8.0, BUTTON);
        wants.save |= icon_button(ui, p, save, icon::DOWNLOAD, true, "Save this PDF").clicked();
    }

    // In the middle, unless that leaves no room.
    const NUMBER: f32 = 44.0;
    const PERCENT: f32 = 46.0;
    let total = format!("of {}", pdf.pages.len());
    let total_width = {
        let galley = kit::line(&painter, &total, regular(13.0), p.quiet, 200.0);
        galley.size().x
    };
    let width = NUMBER + 6.0 + total_width + 24.0 + 3.0 * BUTTON + PERCENT + 8.0;
    let start = (rect.center().x - width / 2.0).max(rect.left() + 8.0);
    let name = Rect::from_min_max(
        egui::pos2(rect.left() + 14.0, rect.top()),
        egui::pos2(start - 16.0, rect.bottom()),
    );
    if name.width() > 60.0 {
        kit::fading_text(&painter, name, &pdf.name, regular(13.0), p.quiet, p.raised);
    }
    if !matches!(pdf.stage, Stage::Open) {
        return;
    }
    let mut left = start;
    show_page_number(ui, p, pdf, slot(left, NUMBER));
    left += NUMBER + 6.0;
    kit::text(
        &painter,
        slot(left, total_width + 2.0),
        &total,
        regular(13.0),
        p.quiet,
    );
    left += total_width + 12.0;
    painter.vline(
        left,
        egui::Rangef::new(middle - 8.0, middle + 8.0),
        Stroke::new(1.0, p.line),
    );
    left += 12.0;
    let mut zoom = None;
    if icon_button(ui, p, slot(left, BUTTON), icon::MINUS, true, "Smaller").clicked() {
        zoom = Some(pdf.zoom() / 1.1);
    }
    left += BUTTON;
    let percent = format!("{:.0}%", pdf.zoom() * 100.0);
    painter.text(
        slot(left, PERCENT).center(),
        Align2::CENTER_CENTER,
        percent,
        regular(13.0),
        p.text,
    );
    left += PERCENT;
    if icon_button(ui, p, slot(left, BUTTON), icon::PLUS, true, "Larger").clicked() {
        zoom = Some(pdf.zoom() * 1.1);
    }
    left += BUTTON + 8.0;
    let fit = slot(left, BUTTON);
    if pdf.fit {
        painter.rect_filled(fit, BUTTON / 2.0, p.selected);
    }
    let tip = if pdf.fit {
        "Show the actual size"
    } else {
        "Fit to width"
    };
    if icon_button(ui, p, fit, icon::FIT_WIDTH, true, tip).clicked() {
        if pdf.fit {
            zoom = Some(1.0);
        } else {
            pdf.fit = true;
        }
    }
    // Whole percentages, like everywhere else.
    wants.zoom = zoom
        .map(|zoom| (zoom * 100.0).round() / 100.0)
        .or(wants.zoom);
}

/// The number of the page, which can be typed over to go to another.
fn show_page_number(ui: &mut Ui, p: Palette, pdf: &mut Pdf, slot: Rect) {
    let id = Id::unique(("pdf page number", ui.scope_id()));
    let draft = id.with("draft");
    let is_typing = ui.ctx().memory(|memory| memory.has_focus(id));
    let mut text = if is_typing {
        ui.ctx().data(|data| data.get_temp(draft))
    } else {
        None
    }
    .unwrap_or_else(|| pdf.current_page().to_string());
    draw_well(ui.painter(), p, slot, is_typing);
    let inner = slot.shrink2(Vec2::new(4.0, 5.0));
    let field = ui.put(
        inner,
        kit::field(&mut text, "", p, 13.0)
            .id(id)
            .desired_width(inner.width())
            .align(egui::Align2::CENTER_CENTER),
    );
    if field.gained_focus() {
        kit::select_all(ui.ctx(), id, &text);
    }
    if field.lost_focus()
        && ui.input(|input| input.key_pressed(Key::Enter))
        && let Ok(page) = text.trim().parse::<usize>()
    {
        pdf.go_to(page.clamp(1, pdf.pages.len()) as f64 - 1.0);
        ui.ctx().request_repaint();
    }
    ui.ctx().data_mut(|data| data.insert_temp(draft, text));
}

fn draw_well(painter: &Painter, p: Palette, rect: Rect, active: bool) {
    painter.rect_filled(rect, 5.0, p.field);
    if active {
        painter.rect_stroke(rect, 5.0, Stroke::new(1.5, p.accent), StrokeKind::Inside);
    }
}
