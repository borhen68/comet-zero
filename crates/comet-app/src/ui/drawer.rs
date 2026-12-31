//! The panel on the right: history, bookmarks, downloads, time travel, the
//! privacy report, settings and shortcuts.

use std::collections::BTreeMap;

use comet_engine::Isolation;
use comet_shield::FilterList;
use comet_store::{HistoryEntry, PageMatch, SiteList};
use egui::{Area, Id, Order, Rect, Sense, Stroke, Ui, Vec2};
use url::Url;

use super::kit::{self, Weight, bold, choices, icon, icon_button, regular, switch};
use super::{Drawer, drawer_rect, motion};
use crate::address::{self, SearchEngine};
use crate::blocking::{Blocked, Guard};
use crate::commands::Command;
use crate::core::{Core, now};
use crate::downloads;
use crate::palette::{Item, Mode, Target};
use crate::search::{Query, without_scheme};
use crate::settings::{MotionChoice, SLEEP_CHOICES, TabsAt, ThemeChoice};
use crate::system::DefaultBrowser;
use crate::theme::Palette;

/// The most history to list. Searching reaches all of it.
const MOST_LISTED: u32 = 1000;

/// What lists show, read again only when something has changed.
#[derive(Default)]
pub struct Data {
    source: Option<(Drawer, String)>,
    history: Vec<HistoryEntry>,
    pages: Vec<PageMatch>,
    remembered: u64,
}

pub fn show(ctx: &egui::Context, core: &mut Core, window: Rect) {
    if let Some(drawer) = core.ui.drawer {
        core.ui.last_drawer = drawer;
    }
    let shown =
        ctx.animate_bool_with_time(Id::unique("drawer"), core.ui.drawer.is_some(), motion(core));
    if shown <= 0.0 {
        return;
    }
    let drawer = core.ui.last_drawer;
    let rect = drawer_rect(core, window, shown);
    let p = core.palette;
    Area::new(Id::unique("drawer area"))
        .order(Order::Middle)
        .fixed_pos(rect.min)
        .constrain(false)
        .fade_in(false)
        .show(ctx, |ui| {
            ui.allocate_rect(rect, Sense::click());
            let shadow = egui::Shadow {
                offset: [0, 0],
                blur: 32,
                spread: 0,
                color: p.shadow,
            };
            ui.painter()
                .add(shadow.as_shape(rect, egui::CornerRadius::ZERO));
            ui.painter().rect_filled(rect, 0.0, p.raised);
            ui.painter()
                .vline(rect.left(), rect.y_range(), Stroke::new(1.0, p.line));
            let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 56.0));
            let title = header.shrink2(Vec2::new(20.0, 0.0));
            kit::text(ui.painter(), title, drawer.title(), bold(19.0), p.text);
            let close = Rect::from_center_size(
                egui::pos2(rect.right() - 28.0, header.center().y),
                Vec2::splat(30.0),
            );
            if icon_button(ui, p, close, icon::CLOSE, true, "Close (Esc)").clicked() {
                core.ui.drawer = None;
            }
            let body = Rect::from_min_max(
                egui::pos2(rect.left() + 20.0, header.bottom()),
                egui::pos2(rect.right() - 14.0, rect.bottom()),
            );
            super::in_rect(ui, "drawer body", body, |ui| {
                ui.style_mut().spacing.item_spacing = Vec2::new(8.0, 6.0);
                match drawer {
                    Drawer::History => history(ui, core),
                    Drawer::Bookmarks => bookmarks(ui, core),
                    Drawer::Downloads => downloads(ui, core),
                    Drawer::TimeTravel => time_travel(ui, core),
                    Drawer::Privacy => scrolling(ui, |ui| privacy(ui, core)),
                    Drawer::Settings => scrolling(ui, |ui| settings(ui, core)),
                    Drawer::Shortcuts => scrolling(ui, |ui| shortcuts(ui, core)),
                }
            });
        });
}

fn scrolling(ui: &mut Ui, contents: impl FnOnce(&mut Ui)) {
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show(ui, |ui| {
            // Leaves room for the scroll bar.
            ui.set_max_width(ui.available_width() - 8.0);
            contents(ui);
            ui.add_space(24.0);
        });
}

fn heading(ui: &mut Ui, p: Palette, text: &str) {
    ui.add_space(16.0);
    ui.label(egui::RichText::new(text).font(bold(14.0)).color(p.text));
    ui.add_space(2.0);
}

fn note(ui: &mut Ui, p: Palette, text: &str) {
    ui.add(egui::Label::new(egui::RichText::new(text).font(regular(13.0)).color(p.quiet)).wrap());
}

fn search_field(ui: &mut Ui, core: &mut Core, hint: &str) {
    let p = core.palette;
    let field = kit::boxed_field(ui, p, &mut core.ui.drawer_text, hint);
    if std::mem::take(&mut core.ui.drawer_focus) {
        field.request_focus();
    }
    ui.add_space(6.0);
}

/// Reads what a list shows, if that has changed.
fn refresh(core: &mut Core, drawer: Drawer) {
    let source = Some((drawer, core.ui.drawer_text.trim().to_owned()));
    if core.ui.drawer_data.source == source && !core.ui.drawer_stale {
        return;
    }
    core.ui.drawer_stale = false;
    let text = core.ui.drawer_text.trim().to_owned();
    let mut data = Data {
        source,
        ..Data::default()
    };
    match drawer {
        Drawer::History if text.is_empty() => {
            data.history = core
                .store
                .recent_history(MOST_LISTED, 0)
                .unwrap_or_default();
        }
        Drawer::History => {
            data.history = core
                .history
                .search(&Query::new(&text), now(), 200)
                .into_iter()
                .map(|(entry, _)| entry.clone())
                .collect();
        }
        Drawer::TimeTravel => {
            data.pages = core.store.search_pages(&text, 60).unwrap_or_default();
            data.remembered = core.store.remembered_pages().unwrap_or_default();
        }
        Drawer::Settings if !core.is_private() => core.check_default_browser(),
        _ => {}
    }
    core.ui.drawer_data = data;
}

/// A row for a page. Returns whether it was opened, and whether it was removed.
fn page_row(ui: &mut Ui, core: &mut Core, title: &str, url: &str, when: &str) -> (bool, bool) {
    let p = core.palette;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width() - 8.0, 46.0), Sense::click());
    let hovered = ui.rect_contains_pointer(rect);
    let shown = without_scheme(url).trim_end_matches('/');
    let title = if title.is_empty() { shown } else { title };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, title));
    if hovered || response.has_focus() {
        let area = rect.expand2(Vec2::new(8.0, 0.0));
        ui.painter().rect_filled(area, 6.0, p.hover);
    }
    let host = Url::parse(url)
        .ok()
        .and_then(|url| url.host_str().map(str::to_owned))
        .unwrap_or_default();
    let texture = core.icon(ui.ctx(), &host);
    let tile = Rect::from_center_size(
        egui::pos2(rect.left() + 9.0, rect.center().y),
        Vec2::splat(18.0),
    );
    let name = host.strip_prefix("www.").unwrap_or(&host);
    kit::site_icon(ui.painter(), tile, texture, name, p, false);
    let left = rect.left() + 30.0;
    let right = rect.right() - 46.0;
    let line = |top: f32| {
        Rect::from_min_max(
            egui::pos2(left, rect.top() + top),
            egui::pos2(right, rect.top() + top + 18.0),
        )
    };
    kit::text(ui.painter(), line(5.0), title, regular(14.0), p.text);
    kit::text(ui.painter(), line(23.0), shown, regular(12.5), p.quiet);
    let mut removed = false;
    if hovered {
        let button = Rect::from_center_size(
            egui::pos2(rect.right() - 14.0, rect.center().y),
            Vec2::splat(26.0),
        );
        let id = ui.scope_id().with(("remove", url));
        let cross = ui.interact(button, id, Sense::click());
        if cross.hovered() {
            ui.painter().rect_filled(button, 5.0, p.line);
        }
        kit::glyph(ui.painter(), button.center(), icon::CLOSE, 13.0, p.quiet);
        removed = cross.on_hover_text("Remove").clicked();
    } else if !when.is_empty() {
        let galley = kit::line(ui.painter(), when, regular(12.5), p.quiet, 60.0);
        let at = egui::pos2(
            rect.right() - galley.size().x,
            rect.center().y - galley.size().y / 2.0,
        );
        ui.painter().galley(at, galley, p.quiet);
    }
    (response.clicked() && !removed, removed)
}

fn open(ui: &Ui, core: &mut Core, url: &str) {
    let target = if ui.input(|input| input.modifiers.command) {
        Target::NewTab
    } else {
        Target::Usual
    };
    let item = Item::Visited {
        url: url.to_owned(),
        title: String::new(),
    };
    core.choose(item, Mode::Address, target);
}

fn clock(time: i64, core: &Core) -> String {
    time::OffsetDateTime::from_unix_timestamp(time).map_or_else(
        |_| String::new(),
        |time| {
            let time = time.to_offset(core.local_offset);
            format!("{:02}:{:02}", time.hour(), time.minute())
        },
    )
}

fn day(time: i64, offset: time::UtcOffset) -> String {
    let Ok(then) = time::OffsetDateTime::from_unix_timestamp(time) else {
        return String::new();
    };
    let then = then.to_offset(offset).date();
    let today = time::OffsetDateTime::now_utc().to_offset(offset).date();
    match (today - then).whole_days() {
        0 => "Today".to_owned(),
        1 => "Yesterday".to_owned(),
        2..=6 => then.weekday().to_string(),
        _ if then.year() == today.year() => format!("{} {}", then.day(), then.month()),
        _ => format!("{} {} {}", then.day(), then.month(), then.year()),
    }
}

fn history(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    if core.is_private() {
        note(ui, p, "This window keeps history only until you close it.");
    }
    search_field(ui, core, "Search history");
    refresh(core, Drawer::History);
    let entries = std::mem::take(&mut core.ui.drawer_data.history);
    if entries.is_empty() {
        note(ui, p, "Pages you visit appear here.");
    }
    enum Line<'a> {
        Day(String),
        Page(&'a HistoryEntry),
    }
    let by_day = core.ui.drawer_text.trim().is_empty();
    let mut lines = Vec::with_capacity(entries.len() + 16);
    let mut last = String::new();
    for entry in &entries {
        let day = day(entry.last_visit, core.local_offset);
        if by_day && day != last {
            last.clone_from(&day);
            lines.push(Line::Day(day));
        }
        lines.push(Line::Page(entry));
    }
    let mut action = None;
    egui::ScrollArea::vertical().auto_shrink(false).show_rows(
        ui,
        46.0,
        lines.len(),
        |ui, range| {
            for line in &lines[range] {
                match line {
                    Line::Day(day) => {
                        let size = Vec2::new(ui.available_width(), 46.0);
                        let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                        let rect = Rect::from_min_max(rect.min + Vec2::new(0.0, 16.0), rect.max);
                        kit::text(ui.painter(), rect, day, bold(13.5), p.text);
                    }
                    Line::Page(entry) => {
                        let when = clock(entry.last_visit, core);
                        let (opened, removed) = page_row(ui, core, &entry.title, &entry.url, &when);
                        if opened || removed {
                            action = Some((entry.url.clone(), removed));
                        }
                    }
                }
            }
        },
    );
    core.ui.drawer_data.history = entries;
    match action {
        Some((url, true)) => core.forget_page(&url),
        Some((url, false)) => open(ui, core, &url),
        None => {}
    }
}

fn bookmarks(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    search_field(ui, core, "Search bookmarks");
    let wanted = core.ui.drawer_text.trim().to_lowercase();
    let list: Vec<(String, String)> = core
        .bookmarks
        .iter()
        .filter(|b| b.title.to_lowercase().contains(&wanted) || b.url.contains(&wanted))
        .map(|b| (b.title.clone(), b.url.clone()))
        .collect();
    if list.is_empty() {
        let keys = Command::Bookmark.shown_keys();
        note(ui, p, &format!("Press {keys} on a page to keep it here."));
    }
    let mut action = None;
    egui::ScrollArea::vertical()
        .auto_shrink(false)
        .show_rows(ui, 46.0, list.len(), |ui, range| {
            for (title, url) in &list[range] {
                let (opened, removed) = page_row(ui, core, title, url, "");
                if opened || removed {
                    action = Some((url.clone(), removed));
                }
            }
        });
    match action {
        Some((url, true)) => core.remove_bookmark(&url),
        Some((url, false)) => open(ui, core, &url),
        None => {}
    }
}

fn downloads(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    scrolling(ui, |ui| {
        if core.downloads.transfers.is_empty() && core.saved_downloads.is_empty() {
            note(ui, p, "Files you save appear here.");
        }
        let mut dismissed = None;
        for transfer in &core.downloads.transfers {
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 54.0), Sense::hover());
            let name = Rect::from_min_size(rect.min, Vec2::new(rect.width() - 40.0, 22.0));
            kit::text(ui.painter(), name, &transfer.name(), regular(14.0), p.text);
            let below = name.translate(Vec2::new(0.0, 20.0));
            let button = Rect::from_center_size(
                egui::pos2(rect.right() - 16.0, name.center().y + 8.0),
                Vec2::splat(28.0),
            );
            if let Some(Err(reason)) = &transfer.outcome {
                kit::text(ui.painter(), below, reason, regular(12.5), p.warning);
                if icon_button(ui, p, button, icon::CLOSE, true, "Dismiss").clicked() {
                    dismissed = Some(transfer.id);
                }
                continue;
            }
            let state = match transfer.fraction() {
                Some(done) => format!(
                    "{} · {:.0}%",
                    downloads::size(transfer.received()),
                    done * 100.0
                ),
                None => downloads::size(transfer.received()),
            };
            kit::text(ui.painter(), below, &state, regular(12.5), p.quiet);
            let track = Rect::from_min_size(
                egui::pos2(rect.left(), rect.top() + 44.0),
                Vec2::new(rect.width() - 40.0, 3.0),
            );
            ui.painter().rect_filled(track, 1.5, p.line);
            let done = transfer.fraction().unwrap_or(0.0);
            let filled =
                Rect::from_min_size(track.min, Vec2::new(track.width() * done, track.height()));
            ui.painter().rect_filled(filled, 1.5, p.accent);
            if icon_button(ui, p, button, icon::CLOSE, true, "Cancel").clicked() {
                transfer.cancel();
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(100));
        }
        if let Some(id) = dismissed {
            core.downloads.transfers.retain(|t| t.id != id);
        }

        let mut forget = None;
        let mut failure = None;
        for saved in &core.saved_downloads {
            let path = std::path::Path::new(&saved.path);
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::click());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, &name));
            let hovered = ui.rect_contains_pointer(rect);
            if hovered || response.has_focus() {
                let area = rect.expand2(Vec2::new(8.0, 0.0));
                ui.painter().rect_filled(area, 6.0, p.hover);
            }
            let text = Rect::from_min_size(
                rect.min + Vec2::new(0.0, 5.0),
                Vec2::new(rect.width() - 72.0, 18.0),
            );
            kit::text(ui.painter(), text, &name, regular(14.0), p.text);
            let from = Url::parse(&saved.url).map_or_else(|_| String::new(), |u| address::site(&u));
            let about = format!(
                "{} from {from} · {}",
                downloads::size(saved.bytes),
                day(saved.finished, core.local_offset)
            );
            let below = text.translate(Vec2::new(0.0, 18.0));
            kit::text(ui.painter(), below, &about, regular(12.5), p.quiet);
            if hovered {
                let slot = |n: f32| {
                    Rect::from_center_size(
                        egui::pos2(rect.right() - 14.0 - n * 30.0, rect.center().y),
                        Vec2::splat(28.0),
                    )
                };
                ui.push_id(saved.id, |ui| {
                    if icon_button(ui, p, slot(1.0), icon::FOLDER, true, "Show in folder").clicked()
                        && let Some(folder) = path.parent()
                    {
                        failure = open::that_detached(folder).err();
                    }
                    let tip = "Remove from this list. The file stays";
                    if icon_button(ui, p, slot(0.0), icon::CLOSE, true, tip).clicked() {
                        forget = Some(saved.id);
                    }
                });
            }
            if response.clicked() && forget.is_none() {
                failure = open::that_detached(path).err();
            }
        }
        if let Some(error) = failure {
            core.toast(format!("Could not open the file: {error}"));
        }
        if let Some(id) = forget {
            core.forget_download(id);
        }
    });
}

fn time_travel(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    if core.is_private() {
        note(ui, p, "Time travel is off in private windows.");
        return;
    }
    search_field(ui, core, "Words you remember from a page");
    refresh(core, Drawer::TimeTravel);
    let pages = std::mem::take(&mut core.ui.drawer_data.pages);
    let mut action = None;
    scrolling(ui, |ui| {
        if core.ui.drawer_text.trim().is_empty() {
            let count = core.ui.drawer_data.remembered;
            let plural = if count == 1 { "page" } else { "pages" };
            note(
                ui,
                p,
                &format!(
                    "Comet Zero keeps the text of what you read, on this computer only, so you \
                     can find a page by anything it said. {count} {plural} so far."
                ),
            );
            time_travel_settings(ui, core);
            return;
        }
        if pages.is_empty() {
            note(ui, p, "No page you have read says that.");
        }
        for page in &pages {
            let width = ui.available_width();
            let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 104.0), Sense::click());
            let title = if page.title.is_empty() {
                &page.url
            } else {
                &page.title
            };
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Link, true, title));
            let hovered = ui.rect_contains_pointer(rect);
            if hovered || response.has_focus() {
                let area = rect.expand2(Vec2::new(8.0, 0.0));
                ui.painter().rect_filled(area, 6.0, p.hover);
            }
            let line = |top: f32, height: f32| {
                Rect::from_min_size(
                    rect.min + Vec2::new(0.0, top),
                    Vec2::new(width - 30.0, height),
                )
            };
            kit::text(ui.painter(), line(6.0, 20.0), title, bold(14.0), p.text);
            let when = format!(
                "{} · {} {}",
                without_scheme(&page.url)
                    .split('/')
                    .next()
                    .unwrap_or_default(),
                day(page.seen, core.local_offset),
                clock(page.seen, core),
            );
            kit::text(
                ui.painter(),
                line(25.0, 18.0),
                &when,
                regular(12.5),
                p.quiet,
            );
            super::palette::excerpt(ui, p, page, line(46.0, 54.0), 3);
            if hovered {
                let button = Rect::from_center_size(
                    egui::pos2(rect.right() - 12.0, rect.top() + 18.0),
                    Vec2::splat(26.0),
                );
                let id = ui.scope_id().with(("forget", &page.url));
                let cross = ui.interact(button, id, Sense::click());
                if cross.hovered() {
                    ui.painter().rect_filled(button, 5.0, p.line);
                }
                kit::glyph(ui.painter(), button.center(), icon::CLOSE, 13.0, p.quiet);
                if cross.on_hover_text("Forget this page").clicked() {
                    action = Some((page.url.clone(), true));
                }
            }
            if response.clicked() && action.is_none() {
                action = Some((page.url.clone(), false));
            }
        }
    });
    core.ui.drawer_data.pages = pages;
    match action {
        Some((url, true)) => core.forget_page(&url),
        Some((url, false)) => open(ui, core, &url),
        None => {}
    }
}

fn time_travel_settings(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    ui.add_space(12.0);
    if switch(
        ui,
        p,
        "Remember what I read",
        "Turning this off keeps what is already there until you clear it.",
        core.settings.time_travel,
    ) {
        core.change_settings(|settings| settings.time_travel = !settings.time_travel);
    }
    if let Some(host) = core.current_host() {
        let remembered = !core.unremembered.contains(&host);
        ui.add_space(8.0);
        let label = format!("Remember {host}");
        if switch(ui, p, &label, "", remembered) {
            core.set_remembered(&host, !remembered);
        }
    }
    let mut excluded: Vec<String> = core.unremembered.iter().cloned().collect();
    excluded.sort();
    if !excluded.is_empty() {
        heading(ui, p, "Never remembered");
        if let Some(host) = removable(ui, p, &excluded, "Remember again") {
            core.set_remembered(&host, true);
        }
    }
    ui.add_space(14.0);
    if kit::button(ui, p, "Forget everything read", Weight::Danger).clicked() {
        core.forget_all_text();
    }
}

/// A list of sites that can be taken off it.
fn removable(ui: &mut Ui, p: Palette, sites: &[String], tip: &str) -> Option<String> {
    let mut removed = None;
    for site in sites {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::hover());
        let label = Rect::from_min_max(rect.min, rect.max - Vec2::new(34.0, 0.0));
        kit::text(ui.painter(), label, site, regular(13.5), p.text);
        let button = Rect::from_center_size(
            egui::pos2(rect.right() - 14.0, rect.center().y),
            Vec2::splat(26.0),
        );
        ui.push_id(site, |ui| {
            if icon_button(ui, p, button, icon::CLOSE, true, tip).clicked() {
                removed = Some(site.clone());
            }
        });
    }
    removed
}

fn privacy(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let Some(host) = core.current_host() else {
        note(ui, p, "Open a website to see what it tried to load.");
        return;
    };
    let tab = core.spaces.tab();
    let secure = tab.page_url().scheme() == "https";
    let view = tab.view.as_ref().map(|view| view.id());
    ui.label(egui::RichText::new(&host).font(bold(16.0)).color(p.text));
    ui.horizontal(|ui| {
        let (glyph, ink, text) = if secure {
            (
                icon::LOCK,
                p.quiet,
                "Encrypted, and the certificate is valid",
            )
        } else {
            (
                icon::WARNING,
                p.warning,
                "Not encrypted: others can read and change this page",
            )
        };
        let (slot, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
        kit::glyph(ui.painter(), slot.center(), glyph, 15.0, ink);
        ui.label(egui::RichText::new(text).font(regular(13.0)).color(ink));
    });

    ui.add_space(12.0);
    let on = core.guard.is_on_for(&host);
    if switch(
        ui,
        p,
        "Block ads and trackers here",
        "Turn this off if the site does not work. The page reloads.",
        on,
    ) {
        core.run(Command::ToggleBlocking);
    }

    let tally = view.map(|view| core.guard.tally(view)).unwrap_or_default();
    if on {
        heading(
            ui,
            p,
            &format!(
                "{} blocked, {} allowed",
                tally.blocked_count, tally.allowed_count
            ),
        );
        let mut hosts: BTreeMap<&str, Vec<&Blocked>> = BTreeMap::new();
        for blocked in &tally.blocked {
            hosts.entry(&blocked.host).or_default().push(blocked);
        }
        let mut hosts: Vec<_> = hosts.into_iter().collect();
        hosts.sort_by_key(|(_, blocked)| std::cmp::Reverse(blocked.len()));
        if hosts.is_empty() {
            note(ui, p, "Nothing on this page matched the filter lists.");
        }
        for (blocked_host, requests) in hosts {
            blocked_site(ui, p, &core.guard, blocked_host, &requests);
        }
    }

    let origin = core.origin_of(core.spaces.tab().id);
    let storage = core.spaces.current().storage.clone();
    let permissions = core
        .store
        .permissions(&storage, &origin)
        .unwrap_or_default();
    if !permissions.is_empty() {
        heading(ui, p, "Permissions");
        for (feature, allowed) in permissions {
            let label = format!("{}{}", feature[..1].to_uppercase(), &feature[1..]);
            if switch(ui, p, &label, "", allowed) {
                let id = core.spaces.tab().id;
                core.remember_permission(id, &feature, Some(!allowed));
            }
        }
        if kit::button(ui, p, "Ask again", Weight::Quiet).clicked() {
            let id = core.spaces.tab().id;
            for (feature, _) in core
                .store
                .permissions(&storage, &origin)
                .unwrap_or_default()
            {
                core.remember_permission(id, &feature, None);
            }
        }
    }

    heading(ui, p, "Cookies");
    let space = &core.spaces.current().name;
    let text = if core.is_private() {
        "This window has cookies of its own, in memory only. They go when you close it.".to_owned()
    } else {
        format!("Sites in the {space} workspace cannot see cookies from your other workspaces.")
    };
    note(ui, p, &text);
    if kit::button(ui, p, "Clear site data…", Weight::Quiet).clicked() {
        core.run(Command::ClearCookies);
    }
}

fn blocked_site(ui: &mut Ui, p: Palette, guard: &Guard, host: &str, requests: &[&Blocked]) {
    let id = Id::unique(("blocked", host));
    let open = ui.data(|data| data.get_temp::<bool>(id)).unwrap_or(false);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 42.0), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, host));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect.expand2(Vec2::new(8.0, 0.0)), 6.0, p.hover);
    }
    let arrow = if open { icon::OPEN } else { icon::CLOSED };
    let at = egui::pos2(rect.left() + 6.0, rect.top() + 14.0);
    kit::glyph(ui.painter(), at, arrow, 12.0, p.quiet);
    let line = |top: f32, right: f32| {
        Rect::from_min_max(
            egui::pos2(rect.left() + 20.0, rect.top() + top),
            egui::pos2(rect.right() - right, rect.top() + top + 18.0),
        )
    };
    kit::text(ui.painter(), line(4.0, 40.0), host, regular(14.0), p.text);
    let list = requests.iter().find_map(|r| guard.list_of(&r.rule));
    let reason = list.map_or("Matched a filter rule", FilterList::reason);
    kit::text(
        ui.painter(),
        line(22.0, 0.0),
        reason,
        regular(12.5),
        p.quiet,
    );
    let count = kit::line(
        ui.painter(),
        &requests.len().to_string(),
        bold(13.0),
        p.quiet,
        40.0,
    );
    let at = egui::pos2(rect.right() - count.size().x, rect.top() + 6.0);
    ui.painter().galley(at, count, p.quiet);
    if response.clicked() {
        ui.data_mut(|data| data.insert_temp(id, !open));
    }
    if !open {
        return;
    }
    for request in requests.iter().take(30) {
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                let list = guard
                    .list_of(&request.rule)
                    .map_or("a filter list", FilterList::name);
                for (text, ink) in [
                    (format!("{} {}", request.kind.label(), request.path), p.text),
                    (format!("{list}: {}", request.rule), p.quiet),
                ] {
                    let galley = kit::line(
                        ui.painter(),
                        &text,
                        egui::FontId::monospace(11.5),
                        ink,
                        ui.available_width(),
                    );
                    let (slot, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
                    ui.painter().galley(slot.min, galley, ink);
                }
            });
        });
    }
}

fn default_browser_settings(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let is_default = match core.default_browser {
        Some(DefaultBrowser::Yes) => true,
        Some(DefaultBrowser::No) => false,
        Some(DefaultBrowser::NotInstalled) | None => return,
    };
    heading(ui, p, "Default browser");
    if is_default {
        note(ui, p, "Links in other programs open in Comet Zero.");
        return;
    }
    note(ui, p, "Links in other programs open in another browser.");
    ui.add_space(4.0);
    if kit::button(ui, p, "Make Comet Zero the default", Weight::Quiet).clicked() {
        core.become_default_browser();
    }
}

fn list_settings(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    heading(ui, p, "Ad and tracker lists");
    if switch(
        ui,
        p,
        "Keep them up to date",
        "Fetches new ones from easylist.to every four days, without cookies.",
        core.settings.update_lists,
    ) {
        core.change_settings(|settings| settings.update_lists = !settings.update_lists);
    }
    ui.add_space(4.0);
    let state = match (&core.lists.problem, core.lists.checked) {
        _ if core.lists.fetching => "Fetching…".to_owned(),
        (Some(problem), _) => format!("That did not work. {problem}"),
        (None, Some(time)) => format!("Last checked: {}", day(time, core.local_offset)),
        (None, None) => "Not checked yet".to_owned(),
    };
    note(ui, p, &state);
    ui.add_space(4.0);
    if kit::button(ui, p, "Update now", Weight::Quiet).clicked() {
        core.update_lists();
    }
}

fn settings(ui: &mut Ui, core: &mut Core) {
    refresh(core, Drawer::Settings);
    let p = core.palette;
    if !core.is_private() {
        ui.label(egui::RichText::new("Theme").font(bold(14.0)).color(p.text));
        let options = [
            (ThemeChoice::System, "Same as system"),
            (ThemeChoice::Light, "Light"),
            (ThemeChoice::Dark, "Dark"),
        ];
        if let Some(theme) = choices(ui, p, &options, core.settings.theme) {
            core.change_settings(|settings| settings.theme = theme);
        }
    }
    heading(ui, p, "Tabs");
    let options = [(TabsAt::Top, "On top"), (TabsAt::Side, "At the side")];
    if let Some(tabs_at) = choices(ui, p, &options, core.settings.tabs_at) {
        core.change_settings(|settings| settings.tabs_at = tabs_at);
    }
    ui.add_space(6.0);
    if switch(
        ui,
        p,
        "Bookmarks bar",
        "Off shows it on new tabs only.",
        core.settings.bookmarks_bar,
    ) {
        core.run(Command::BookmarksBar);
    }
    ui.add_space(6.0);
    let reduced = core.settings.motion == MotionChoice::Reduced;
    if switch(
        ui,
        p,
        "Reduce motion",
        "Off follows your system's setting.",
        reduced,
    ) {
        core.change_settings(|settings| {
            settings.motion = if reduced {
                MotionChoice::System
            } else {
                MotionChoice::Reduced
            };
        });
    }
    ui.add_space(6.0);
    if switch(
        ui,
        p,
        "Focus mode",
        "Only the page. Move the pointer to the top edge to bring the rest back.",
        core.settings.focus_mode,
    ) {
        core.run(Command::Focus);
    }

    heading(ui, p, "Search with");
    let engines = SearchEngine::ALL.map(|engine| (engine, engine.name()));
    if let Some(engine) = choices(ui, p, &engines, core.settings.search) {
        core.change_settings(|settings| settings.search = engine);
    }

    heading(ui, p, "Put idle tabs to sleep after");
    let labels = SLEEP_CHOICES.map(|minutes| match minutes {
        0 => "Never".to_owned(),
        60 => "1 hour".to_owned(),
        minutes => format!("{minutes} min"),
    });
    let options: Vec<(u32, &str)> = SLEEP_CHOICES
        .into_iter()
        .zip(labels.iter().map(String::as_str))
        .collect();
    if let Some(minutes) = choices(ui, p, &options, core.settings.sleep_after) {
        core.change_settings(|settings| settings.sleep_after = minutes);
    }

    if !core.is_private() {
        heading(ui, p, "Time travel");
        time_travel_settings(ui, core);
    }

    if !core.is_private() {
        default_browser_settings(ui, core);
        list_settings(ui, core);
    }

    let mut unblocked: Vec<String> = core.guard.off_for.borrow().iter().cloned().collect();
    unblocked.sort();
    if !unblocked.is_empty() {
        heading(ui, p, "Sites where nothing is blocked");
        if let Some(host) = removable(ui, p, &unblocked, "Block here again") {
            core.guard.off_for.borrow_mut().remove(&host);
            core.save_exception(SiteList::Unblocked, &host, false);
        }
    }

    heading(ui, p, "Your data");
    note(
        ui,
        p,
        "Everything stays on this computer. Comet Zero has no account and sends nothing home.",
    );
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        if kit::button(ui, p, "Forget the last hour…", Weight::Quiet).clicked() {
            core.run(Command::ClearHour);
        }
        if kit::button(ui, p, "Forget all history…", Weight::Danger).clicked() {
            core.run(Command::ClearHistory);
        }
        if kit::button(ui, p, "Clear site data…", Weight::Danger).clicked() {
            core.run(Command::ClearCookies);
        }
    });

    heading(ui, p, "Page isolation");
    match core.engine.isolation().clone() {
        Isolation::Sandboxed => note(
            ui,
            p,
            "Pages run in processes of their own that cannot read your files.",
        ),
        Isolation::ProcessOnly { reason } => {
            let text =
                format!("Pages run in processes of their own, but without a sandbox: {reason}");
            ui.add(
                egui::Label::new(
                    egui::RichText::new(text)
                        .font(regular(13.0))
                        .color(p.warning),
                )
                .wrap(),
            );
        }
    }
    ui.add_space(12.0);
    note(
        ui,
        p,
        concat!("Comet Zero ", env!("CARGO_PKG_VERSION"), ", built on Servo"),
    );
}

fn shortcuts(ui: &mut Ui, core: &mut Core) {
    let p = core.palette;
    let fixed = [
        ("Go to a tab by its place", "Ctrl+1 to 9"),
        ("Go to a workspace by its place", "Alt+1 to 9"),
        ("Close whatever is open on top", "Esc"),
    ];
    let commands = Command::ALL
        .iter()
        .filter(|command| !command.keys().is_empty())
        .map(|command| (command.label(), command.shown_keys()));
    let fixed = fixed.map(|(label, keys)| (label, keys.to_owned()));
    for (label, keys) in commands.chain(fixed) {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 27.0), Sense::hover());
        let galley = kit::line(ui.painter(), &keys, bold(12.5), p.quiet, 140.0);
        let left = rect.right() - galley.size().x;
        let at = egui::pos2(left, rect.center().y - galley.size().y / 2.0);
        ui.painter().galley(at, galley, p.quiet);
        let text = Rect::from_min_max(rect.min, egui::pos2(left - 12.0, rect.bottom()));
        kit::text(ui.painter(), text, label, regular(13.5), p.text);
    }
}
