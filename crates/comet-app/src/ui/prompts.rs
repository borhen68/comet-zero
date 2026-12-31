//! Questions from pages, and the browser's own before it deletes something.
//!
//! Anything a page wrote appears under the page's address, inside the page's
//! part of the window, so that it cannot pass for the browser speaking.

use std::time::Duration;

use comet_engine::{Choice, Download, Edit, PixelRect, Prompt};
use egui::{Area, Id, Key, Order, Pos2, Rect, Sense, Ui, Vec2};
use url::Url;

use super::kit::{self, Weight, bold, regular};
use super::menu::{plain_row as menu_row, plain_rule};
use super::veil;
use crate::commands::Command;
use crate::core::{Confirm, Core, Draft, Pending, Question};
use crate::tabs::TabId;
use crate::theme::Palette;

/// Buttons that grant something ignore clicks that were on their way when the
/// question appeared under the pointer.
const SETTLE: Duration = Duration::from_millis(450);

/// Lists and menus appear when the button goes down, so its release, outside
/// of them, must not count as a click that closes them.
const RELEASE: Duration = Duration::from_millis(250);

enum Outcome {
    Yes,
    No,
    Items(Vec<usize>),
    Edit(Edit),
    Open(Url),
    OpenBeside(Url),
    OpenPrivately(Url),
    Save(Url),
    Copy(Url),
    Search(String),
    Run(Command),
}

/// Whether a page that can be seen is waiting for an answer.
pub fn is_waiting(core: &Core) -> bool {
    let current = core.spaces.current();
    core.prompts.iter().any(|p| current.is_shown(p.tab))
}

pub fn show(ctx: &egui::Context, core: &mut Core, window: Rect) {
    show_confirm(ctx, core, window);
    let panes = core.pane_rects();
    let current = core.spaces.current();
    let Some(index) = core.prompts.iter().position(|p| current.is_shown(p.tab)) else {
        return;
    };
    let mut pending = core.prompts.remove(index);
    let Some((_, pane)) = panes.into_iter().find(|(id, _)| *id == pending.tab) else {
        return;
    };
    let origin = core.origin_of(pending.tab);
    let outcome = show_question(ctx, core, &mut pending, pane, &origin);
    pending.draft.focused = true;
    let escape = core.ui.palette.is_none() && ctx.input(|input| input.key_pressed(Key::Escape));
    let outcome = outcome.or(escape.then_some(Outcome::No));
    match outcome {
        Some(outcome) => {
            answer(core, pending, outcome);
            ctx.request_repaint();
        }
        None => core.prompts.insert(index.min(core.prompts.len()), pending),
    }
}

fn show_question(
    ctx: &egui::Context,
    core: &Core,
    pending: &mut Pending,
    pane: Rect,
    origin: &str,
) -> Option<Outcome> {
    let p = core.palette;
    let scale = ctx.pixels_per_point();
    let place = |anchor: &PixelRect| {
        Rect::from_min_size(
            pane.min + Vec2::new(anchor.x as f32, anchor.y as f32) / scale,
            Vec2::new(anchor.width as f32, anchor.height as f32) / scale,
        )
    };
    let draft = &mut pending.draft;
    let settled = pending.born.elapsed() > SETTLE;
    let closable = pending.born.elapsed() > RELEASE;
    if !settled {
        ctx.request_repaint_after(SETTLE);
    }
    match &pending.question {
        Question::Page(Prompt::Select {
            anchor,
            choices,
            multiple,
            ..
        }) => {
            let outcome = show_select(ctx, p, place(anchor), pane, choices, *multiple, draft);
            outcome.filter(|outcome| closable || !matches!(outcome, Outcome::No))
        }
        Question::Page(menu @ Prompt::Menu { anchor, .. }) => {
            let at = place(anchor).min;
            let rows = menu_rows(core, pending.tab, menu, &draft.text);
            let outcome = show_menu(ctx, p, at, rows);
            outcome.filter(|outcome| closable || !matches!(outcome, Outcome::No))
        }
        Question::Page(Prompt::Color { anchor, .. }) => show_color(ctx, p, place(anchor), draft),
        Question::Page(prompt) => {
            let (heading, message, yes, no) = match prompt {
                Prompt::Permission { feature, .. } => (
                    format!("{origin} wants to {}", feature.request()),
                    None,
                    "Allow",
                    Some("Don't allow"),
                ),
                Prompt::Alert { message, .. } => {
                    (format!("{origin} says"), Some(message), "OK", None)
                }
                Prompt::Confirm { message, .. } => (
                    format!("{origin} asks"),
                    Some(message),
                    "OK",
                    Some("Cancel"),
                ),
                Prompt::Text { message, .. } => (
                    format!("{origin} asks"),
                    Some(message),
                    "OK",
                    Some("Cancel"),
                ),
                Prompt::SignIn { host, .. } => (
                    format!("Sign in to {host}"),
                    None,
                    "Sign in",
                    Some("Cancel"),
                ),
                _ => return Some(Outcome::No),
            };
            let guarded = matches!(prompt, Prompt::Permission { .. });
            let outcome = card(
                ctx,
                pane,
                |ui| {
                    title(ui, p, &heading);
                    if let Some(message) = message {
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .show(ui, |ui| {
                                let text = egui::RichText::new(message)
                                    .font(regular(14.0))
                                    .color(p.text);
                                ui.add(egui::Label::new(text).wrap());
                            });
                    }
                    let first = !draft.focused;
                    match prompt {
                        Prompt::Text { .. } => {
                            let field = kit::boxed_field(ui, p, &mut draft.text, "");
                            if first {
                                field.request_focus();
                                kit::select_all(ui.ctx(), field.id, &draft.text);
                            }
                        }
                        Prompt::SignIn { .. } => {
                            let name = kit::boxed_field(ui, p, &mut draft.text, "Name");
                            if first {
                                name.request_focus();
                            }
                            password(ui, p, &mut draft.secret);
                        }
                        _ => {}
                    }
                    buttons(ui, p, yes, no, !guarded)
                },
                p,
            );
            outcome.filter(|outcome| !guarded || settled || !matches!(outcome, Outcome::Yes))
        }
        Question::OpenElsewhere(url) => {
            let outcome = card(
                ctx,
                pane,
                |ui| {
                    title(ui, p, "Open this link in another program?");
                    let text = shorten(url.as_str(), 160);
                    let text = egui::RichText::new(text).font(regular(13.5)).color(p.quiet);
                    ui.add(egui::Label::new(text).wrap());
                    buttons(ui, p, "Open", Some("Cancel"), false)
                },
                p,
            );
            outcome.filter(|outcome| settled || !matches!(outcome, Outcome::Yes))
        }
    }
}

fn shorten(text: &str, most: usize) -> String {
    match text.char_indices().nth(most) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

fn title(ui: &mut Ui, p: Palette, text: &str) {
    let text = egui::RichText::new(text).font(bold(15.0)).color(p.text);
    ui.add(egui::Label::new(text).wrap());
}

pub fn password(ui: &mut Ui, p: Palette, secret: &mut String) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 34.0), Sense::hover());
    ui.painter().rect_filled(rect, 6.0, p.sunken);
    let inner = rect.shrink2(Vec2::new(11.0, 8.0));
    ui.put(
        inner,
        kit::field(secret, "Password", p, 14.0)
            .password(true)
            .desired_width(inner.width()),
    )
}

/// A panel at the bottom of the page that asked.
fn card(
    ctx: &egui::Context,
    pane: Rect,
    contents: impl FnOnce(&mut Ui) -> Option<Outcome>,
    p: Palette,
) -> Option<Outcome> {
    Area::new(Id::unique("page question"))
        .order(Order::Foreground)
        .pivot(egui::Align2::CENTER_BOTTOM)
        .fixed_pos(pane.center_bottom() - Vec2::new(0.0, 14.0))
        .show(ctx, |ui| {
            kit::panel(p)
                .inner_margin(18)
                .show(ui, |ui| {
                    ui.set_width(400.0_f32.min(pane.width() - 60.0).max(180.0));
                    ui.spacing_mut().item_spacing.y = 10.0;
                    contents(ui)
                })
                .inner
        })
        .inner
}

/// `enter` says whether the Enter key may answer yes.
fn buttons(ui: &mut Ui, p: Palette, yes: &str, no: Option<&str>, enter: bool) -> Option<Outcome> {
    let mut outcome = None;
    ui.allocate_ui_with_layout(
        Vec2::new(ui.available_width(), 34.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if kit::button(ui, p, yes, Weight::Primary).clicked() {
                outcome = Some(Outcome::Yes);
            }
            if let Some(no) = no
                && kit::button(ui, p, no, Weight::Quiet).clicked()
            {
                outcome = Some(Outcome::No);
            }
        },
    );
    if enter && outcome.is_none() && ui.input(|input| input.key_pressed(Key::Enter)) {
        outcome = Some(Outcome::Yes);
    }
    outcome
}

fn show_select(
    ctx: &egui::Context,
    p: Palette,
    anchor: Rect,
    pane: Rect,
    choices: &[Choice],
    multiple: bool,
    draft: &mut Draft,
) -> Option<Outcome> {
    let options: Vec<usize> = choices
        .iter()
        .filter_map(|choice| match choice {
            Choice::Option {
                id, enabled: true, ..
            } => Some(*id),
            _ => None,
        })
        .collect();
    let (by, enter) = ctx.input_mut(|input| {
        let none = egui::Modifiers::NONE;
        let down = isize::from(input.consume_key(none, Key::ArrowDown));
        let up = isize::from(input.consume_key(none, Key::ArrowUp));
        (down - up, input.consume_key(none, Key::Enter))
    });
    if by != 0 && !options.is_empty() && !multiple {
        let at = draft
            .selected
            .first()
            .and_then(|id| options.iter().position(|option| option == id));
        let next = at.map_or(0, |at| {
            (at as isize + by).clamp(0, options.len() as isize - 1) as usize
        });
        draft.selected = vec![options[next]];
    }
    let height = (choices.len() as f32 * 28.0 + 12.0).min(340.0);
    let below = pane.bottom() - anchor.bottom() > height || anchor.top() - pane.top() < height;
    let (pivot, at) = if below {
        (
            egui::Align2::LEFT_TOP,
            anchor.left_bottom() + Vec2::new(0.0, 4.0),
        )
    } else {
        (
            egui::Align2::LEFT_BOTTOM,
            anchor.left_top() - Vec2::new(0.0, 4.0),
        )
    };
    let mut picked = None;
    let area = Area::new(Id::unique("select"))
        .order(Order::Foreground)
        .pivot(pivot)
        .fixed_pos(at)
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(6).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                egui::ScrollArea::vertical()
                    .max_height(328.0)
                    .show(ui, |ui| {
                        ui.set_width(anchor.width().clamp(160.0, 420.0));
                        for choice in choices {
                            let size = Vec2::new(ui.available_width(), 28.0);
                            let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                            let inner = rect.shrink2(Vec2::new(10.0, 0.0));
                            match choice {
                                Choice::Heading(text) => {
                                    kit::text(ui.painter(), inner, text, bold(13.0), p.quiet);
                                }
                                Choice::Option { id, label, enabled } => {
                                    let chosen = draft.selected.contains(id);
                                    response.widget_info(|| {
                                        egui::WidgetInfo::selected(
                                            egui::Role::ListBoxOption,
                                            *enabled,
                                            chosen,
                                            label,
                                        )
                                    });
                                    if chosen {
                                        ui.painter().rect_filled(rect, 5.0, p.selected);
                                        if by != 0 || !draft.focused {
                                            response.scroll_to_me(None);
                                        }
                                    } else if *enabled && response.hovered() {
                                        ui.painter().rect_filled(rect, 5.0, p.hover);
                                    }
                                    let ink = if *enabled {
                                        p.text
                                    } else {
                                        p.quiet.gamma_multiply(0.6)
                                    };
                                    kit::text(ui.painter(), inner, label, regular(13.5), ink);
                                    if *enabled && response.clicked() {
                                        picked = Some(*id);
                                    }
                                }
                            }
                        }
                    });
                if multiple {
                    ui.add_space(6.0);
                    if kit::button(ui, p, "Done", Weight::Primary).clicked() {
                        picked = Some(usize::MAX);
                    }
                }
            });
        });
    if let Some(id) = picked.filter(|id| *id != usize::MAX) {
        if !multiple {
            return Some(Outcome::Items(vec![id]));
        }
        match draft.selected.iter().position(|chosen| *chosen == id) {
            Some(at) => drop(draft.selected.remove(at)),
            None => draft.selected.push(id),
        }
    }
    let done = picked == Some(usize::MAX) || enter;
    // The click that opened the list is still on its way the first time.
    let elsewhere = draft.focused && area.response.clicked_elsewhere();
    if done || (elsewhere && multiple) {
        Some(Outcome::Items(draft.selected.clone()))
    } else {
        elsewhere.then_some(Outcome::No)
    }
}

/// A row in the menu of a page: what it says, and what it does. `None` is a line.
type MenuRow = Option<(String, bool, Outcome)>;

/// `selection` is the text that is selected, once the page has said so.
fn menu_rows(core: &Core, tab: TabId, menu: &Prompt, selection: &str) -> Vec<MenuRow> {
    let Prompt::Menu {
        link,
        image,
        selected,
        editable,
        edits,
        ..
    } = menu
    else {
        return Vec::new();
    };
    let on_the_web = |url: &&Url| matches!(url.scheme(), "http" | "https");
    let row = |label: &str, outcome| Some((label.to_owned(), true, outcome));
    let mut rows = Vec::new();
    if let Some(link) = link {
        if on_the_web(&link) {
            rows.push(row("Open link in new tab", Outcome::Open(link.clone())));
            let beside = Outcome::OpenBeside(link.clone());
            rows.push(row("Open link beside this page", beside));
            if !core.is_private() {
                let privately = Outcome::OpenPrivately(link.clone());
                rows.push(row("Open link in private window", privately));
            }
            rows.push(None);
            rows.push(row("Save link", Outcome::Save(link.clone())));
        }
        rows.push(row("Copy link", Outcome::Copy(link.clone())));
        rows.push(None);
    }
    if let Some(image) = image {
        if on_the_web(&image) {
            rows.push(row("Open image in new tab", Outcome::Open(image.clone())));
            rows.push(row("Save image", Outcome::Save(image.clone())));
        }
        rows.push(row("Copy image address", Outcome::Copy(image.clone())));
        rows.push(None);
    }
    let elsewhere = link.is_none() && image.is_none() && !editable;
    if elsewhere && let Some((_, tab)) = core.spaces.find(tab) {
        let has_source = Core::source_of(tab).is_some();
        for (label, enabled, command) in [
            ("Back", tab.trail.can_go_back(), Command::Back),
            ("Forward", tab.trail.can_go_forward(), Command::Forward),
            ("Reload", true, Command::Reload),
            ("", false, Command::Reload),
            ("Save page as…", Core::can_save(tab), Command::SavePage),
            ("View page source", has_source, Command::ViewSource),
            ("", false, Command::Reload),
        ] {
            let run = (label.to_owned(), enabled, Outcome::Run(command));
            rows.push((!label.is_empty()).then_some(run));
        }
    }
    for (edit, label, wanted) in [
        (Edit::Cut, "Cut", *editable),
        (Edit::Copy, "Copy", *editable || *selected),
        (Edit::Paste, "Paste", *editable),
        (Edit::SelectAll, "Select all", true),
    ] {
        if wanted {
            let enabled = edits.contains(&edit);
            rows.push(Some((label.to_owned(), enabled, Outcome::Edit(edit))));
        }
    }
    // Last, because it comes a moment later than the rest.
    if !selection.is_empty() {
        let label = format!("Search for “{}”", shorten(selection, 24));
        rows.push(None);
        rows.push(row(&label, Outcome::Search(selection.to_owned())));
    }
    rows
}

fn show_menu(ctx: &egui::Context, p: Palette, at: Pos2, rows: Vec<MenuRow>) -> Option<Outcome> {
    let mut chosen = None;
    let area = Area::new(Id::unique("page menu"))
        .order(Order::Foreground)
        .fixed_pos(at)
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(5).show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                for row in rows {
                    match row {
                        None => plain_rule(ui, p),
                        Some((label, enabled, outcome)) => {
                            let keys = match outcome {
                                Outcome::Run(command) => command.shown_keys(),
                                _ => String::new(),
                            };
                            if menu_row(ui, p, &label, &keys, enabled).clicked() {
                                chosen = Some(outcome);
                            }
                        }
                    }
                }
            });
        });
    chosen.or(area.response.clicked_elsewhere().then_some(Outcome::No))
}

fn show_color(ctx: &egui::Context, p: Palette, anchor: Rect, draft: &mut Draft) -> Option<Outcome> {
    let area = Area::new(Id::unique("color"))
        .order(Order::Foreground)
        .fixed_pos(anchor.left_bottom() + Vec2::new(0.0, 4.0))
        .show(ctx, |ui| {
            kit::panel(p)
                .inner_margin(14)
                .show(ui, |ui| {
                    ui.set_width(240.0);
                    let [r, g, b] = draft.color;
                    let mut color = egui::Color32::from_rgb(r, g, b);
                    egui::color_picker::color_picker_color32(
                        ui,
                        &mut color,
                        egui::color_picker::Alpha::Opaque,
                    );
                    draft.color = [color.r(), color.g(), color.b()];
                    ui.add_space(8.0);
                    buttons(ui, p, "Choose", Some("Cancel"), true)
                })
                .inner
        });
    area.inner
}

fn answer(core: &mut Core, pending: Pending, outcome: Outcome) {
    let Pending {
        tab,
        question,
        draft,
        ..
    } = pending;
    let yes = matches!(outcome, Outcome::Yes);
    let prompt = match question {
        Question::OpenElsewhere(url) => {
            if yes && let Err(error) = open::that_detached(url.as_str()) {
                core.toast(format!("No program opened the link: {error}"));
            }
            return;
        }
        Question::Page(prompt) => prompt,
    };
    match prompt {
        Prompt::Permission { feature, reply } => {
            core.remember_permission(tab, feature.name(), Some(yes));
            reply(yes);
        }
        Prompt::Alert { reply, .. } => reply(()),
        Prompt::Confirm { reply, .. } => reply(yes),
        Prompt::Text { reply, .. } => reply(yes.then_some(draft.text)),
        Prompt::SignIn { reply, .. } => reply(yes.then_some((draft.text, draft.secret))),
        Prompt::Select {
            selected, reply, ..
        } => reply(match outcome {
            Outcome::Items(items) => items,
            _ => selected,
        }),
        Prompt::Color { value, reply, .. } => reply(if yes { draft.color } else { value }),
        Prompt::Files { reply, .. } => reply(None),
        Prompt::Menu { reply, .. } => match outcome {
            Outcome::Edit(edit) => reply(Some(edit)),
            outcome => {
                reply(None);
                match outcome {
                    Outcome::Open(url) => {
                        core.open_child(url, tab);
                    }
                    Outcome::OpenBeside(url) => {
                        let id = core.open_child(url, tab);
                        core.split_with(id);
                    }
                    Outcome::Save(url) => {
                        let space = core.spaces.current;
                        let page = core.spaces.find(tab).map(|(_, tab)| tab.page_url().clone());
                        let download = Download {
                            name: None,
                            url,
                            disposition: None,
                            page,
                        };
                        core.start_download(&download, space);
                    }
                    Outcome::OpenPrivately(url) => core.open_private_window(Some(&url)),
                    Outcome::Copy(url) => core.ui.copy = Some(url.into()),
                    Outcome::Search(text) => {
                        let id = core.open_child(core.settings.search.search(&text), tab);
                        core.show_tab(id);
                    }
                    Outcome::Run(command) => {
                        core.show_tab(tab);
                        core.run(command);
                    }
                    _ => {}
                }
            }
        },
    }
}

/// Asks before deleting something that cannot be brought back.
fn show_confirm(ctx: &egui::Context, core: &mut Core, window: Rect) {
    let Some(confirm) = core.ui.confirm else {
        return;
    };
    let p = core.palette;
    let space = core.spaces.current();
    let (heading, message, yes) = match confirm {
        Confirm::DeleteWorkspace => (
            format!("Delete {}?", space.name),
            format!(
                "This closes its {} and signs you out of every site in it.",
                match space.tabs.len() {
                    1 => "tab".to_owned(),
                    count => format!("{count} tabs"),
                }
            ),
            "Delete workspace",
        ),
        Confirm::ClearHour => (
            "Forget the last hour?".to_owned(),
            "Pages visited in that time leave your history and time travel.".to_owned(),
            "Forget it",
        ),
        Confirm::ClearHistory => (
            "Forget all history?".to_owned(),
            "Every page you have visited and all text kept for time travel. Bookmarks stay."
                .to_owned(),
            "Forget everything",
        ),
        Confirm::ClearCookies => (
            format!("Clear cookies and site data in {}?", space.name),
            "This signs you out of every site in this workspace. Its pages load again, so \
             anything you have typed into them is lost."
                .to_owned(),
            "Clear site data",
        ),
    };
    let mut decided = veil(ctx, "confirm veil", window, 60).then_some(false);
    Area::new(Id::unique("confirm"))
        .order(Order::Foreground)
        .pivot(egui::Align2::CENTER_CENTER)
        .fixed_pos(window.center())
        .show(ctx, |ui| {
            kit::panel(p).inner_margin(20).show(ui, |ui| {
                ui.set_width(380.0);
                ui.spacing_mut().item_spacing.y = 10.0;
                title(ui, p, &heading);
                let text = egui::RichText::new(message)
                    .font(regular(14.0))
                    .color(p.quiet);
                ui.add(egui::Label::new(text).wrap());
                ui.allocate_ui_with_layout(
                    Vec2::new(ui.available_width(), 34.0),
                    egui::Layout::right_to_left(egui::Align::Center),
                    |ui| {
                        if kit::button(ui, p, yes, Weight::Danger).clicked() {
                            decided = Some(true);
                        }
                        if kit::button(ui, p, "Cancel", Weight::Quiet).clicked() {
                            decided = Some(false);
                        }
                    },
                );
                if ui.input(|input| input.key_pressed(Key::Enter)) {
                    decided = Some(true);
                }
            });
        });
    if let Some(yes) = decided {
        core.ui.confirm = None;
        if yes {
            core.confirmed(confirm);
        }
    }
}
