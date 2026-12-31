//! The window: passes input to the page or the interface, and draws both.

use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use comet_engine::{InputEvent, Isolation, LoadStatus, ViewId, WebEngine};
use comet_engine_servo::{EngineConfig, ServoEngine};
use comet_store::Store;
use egui::FontData;
use egui_glow::EguiGlow;
use url::Url;
use winit::application::ApplicationHandler;
use winit::dpi::{LogicalSize, PhysicalPosition};
use winit::event::{ElementState, Ime, KeyEvent, MouseButton, MouseScrollDelta, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoopProxy};
use winit::keyboard::{Key, ModifiersState, NamedKey};
use winit::window::{Theme, Window, WindowId};

use crate::blocking::Guard;
use crate::commands::Command;
use crate::core::{Core, Setup};
use crate::palette::{Mode, PaletteState};
use crate::profile::{self, Profile};
use crate::tabs::TabId;
use crate::ui;

pub enum UserEvent {
    EngineHasWork,
    RepaintInterface(Duration),
    /// Another launch or program wants an address opened here, or an empty tab.
    Open(Option<Url>),
    FallbackFonts(Vec<(String, FontData)>),
}

/// What `main` found out before there was a window.
pub struct Start {
    pub addresses: Vec<Url>,
    pub store: Store,
    /// `None` for a private window.
    pub profile: Option<Profile>,
    pub guard: Rc<Guard>,
    pub local_offset: time::UtcOffset,
    pub timings: bool,
    pub started: Instant,
}

pub struct App {
    start: Option<Start>,
    timings: Timings,
    proxy: EventLoopProxy<UserEvent>,
    browser: Option<Browser>,
    failure: Option<String>,
}

// Fields drop in order: the interface before the core, which owns the window.
struct Browser {
    egui: EguiGlow,
    core: Core,
    pointer: PhysicalPosition<f64>,
    modifiers: ModifiersState,
    /// The page under the pointer.
    hovered: Option<TabId>,
    /// Who gets the pointer until every button is up.
    captured: Option<Captured>,
    /// A movement egui has not heard about, because it was over a page.
    unheard_move: Option<WindowEvent>,
    page_composes_text: bool,
    repaint_at: Option<Instant>,
    switch: Option<(TabId, Instant)>,
    /// Where the button went down on a part of the window that moves it.
    handle: Option<(PhysicalPosition<f64>, WindowEvent)>,
}

#[derive(Clone, Copy, PartialEq)]
enum Captured {
    Interface,
    Page(TabId),
}

struct Timings {
    enabled: bool,
    started: Instant,
    seen: Vec<&'static str>,
}

impl Timings {
    /// Reports the first time each milestone is reached.
    fn mark(&mut self, milestone: &'static str) {
        if self.enabled && !self.seen.contains(&milestone) {
            self.seen.push(milestone);
            self.report(self.started, milestone);
        }
    }

    fn report(&self, since: Instant, what: &str) {
        if self.enabled {
            eprintln!("{:8.1} ms  {what}", since.elapsed().as_secs_f64() * 1000.0);
        }
    }
}

impl App {
    pub fn new(start: Start, proxy: EventLoopProxy<UserEvent>) -> Self {
        Self {
            timings: Timings {
                enabled: start.timings,
                started: start.started,
                seen: Vec::new(),
            },
            start: Some(start),
            proxy,
            browser: None,
            failure: None,
        }
    }

    pub fn into_result(self) -> Result<(), String> {
        self.failure.map_or(Ok(()), Err)
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        let Some(start) = self.start.take() else {
            return;
        };
        match Browser::open(event_loop, start, &self.proxy, &mut self.timings) {
            Ok(browser) => self.browser = Some(browser),
            Err(message) => {
                self.failure = Some(message);
                event_loop.exit();
            }
        }
    }

    fn user_event(&mut self, _: &ActiveEventLoop, event: UserEvent) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        match event {
            UserEvent::EngineHasWork => {
                browser.core.run_engine();
                if browser.core.spaces.tab().load == LoadStatus::Complete
                    && browser.core.spaces.tab().view.is_some()
                {
                    self.timings.mark("page loaded");
                }
            }
            UserEvent::RepaintInterface(delay) => {
                if let Some(at) = Instant::now().checked_add(delay) {
                    let sooner = browser.repaint_at.is_none_or(|current| at < current);
                    if sooner {
                        browser.repaint_at = Some(at);
                    }
                }
            }
            UserEvent::Open(url) => {
                match url {
                    Some(url) => {
                        browser.core.open_in_new_tab(url, true);
                    }
                    None => browser.core.run(Command::NewTab),
                }
                browser.core.window.set_minimized(false);
                browser.core.window.focus_window();
            }
            UserEvent::FallbackFonts(fonts) => {
                browser.egui.egui_ctx.set_fonts(ui::fonts(fonts));
                browser.core.redraw();
            }
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, _: WindowId, event: WindowEvent) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        if matches!(event, WindowEvent::CloseRequested) {
            event_loop.exit();
            return;
        }
        if let Err(message) = browser.handle(event, &mut self.timings) {
            self.failure = Some(message);
            event_loop.exit();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        let Some(browser) = &mut self.browser else {
            return;
        };
        if browser.core.should_quit {
            event_loop.exit();
            return;
        }
        let mut next = browser.core.tick();
        if let Some(at) = browser.repaint_at {
            if at <= Instant::now() {
                browser.repaint_at = None;
                browser.core.redraw();
            } else {
                next = next.min(at);
            }
        }
        event_loop.set_control_flow(ControlFlow::WaitUntil(next));
    }

    fn exiting(&mut self, _: &ActiveEventLoop) {
        if let Some(mut browser) = self.browser.take() {
            browser.core.finish();
            browser.egui.destroy();
        }
    }
}

impl Browser {
    fn open(
        event_loop: &ActiveEventLoop,
        start: Start,
        proxy: &EventLoopProxy<UserEvent>,
        timings: &mut Timings,
    ) -> Result<Self, String> {
        let Start {
            addresses,
            store,
            profile,
            guard,
            local_offset,
            ..
        } = start;
        let (size, maximized) = window_size(&store);
        let attributes = Window::default_attributes()
            .with_title("Comet Zero")
            .with_inner_size(size)
            .with_maximized(maximized)
            .with_min_inner_size(LogicalSize::new(480.0, 320.0))
            .with_window_icon(icon());
        #[cfg(target_os = "linux")]
        let attributes = {
            // Lets the desktop connect the window with its menu entry. The two
            // traits set the same name for the two window systems.
            use winit::platform::{wayland, x11};
            let attributes =
                x11::WindowAttributesExtX11::with_name(attributes, "comet-zero", "comet-zero");
            wayland::WindowAttributesExtWayland::with_name(attributes, "comet-zero", "comet-zero")
        };
        #[cfg(target_os = "macos")]
        let attributes = {
            // The tabs take the place of the title bar.
            use winit::platform::macos::WindowAttributesExtMacOS;
            attributes
                .with_titlebar_transparent(true)
                .with_title_hidden(true)
                .with_fullsize_content_view(true)
        };
        let window = Rc::new(
            event_loop
                .create_window(attributes)
                .map_err(|e| format!("could not open a window: {e}"))?,
        );
        crate::window_buttons::keep_drags(&window);
        timings.mark("window created");

        let wake: Arc<dyn Fn() + Send + Sync> = {
            let proxy = proxy.clone();
            // Sending fails only once the event loop has gone, when nobody is listening.
            Arc::new(move || drop(proxy.send_event(UserEvent::EngineHasWork)))
        };
        let config = EngineConfig {
            wake: wake.clone(),
            policy: Some(guard.clone()),
            private: profile.is_none(),
        };
        let engine: Box<dyn WebEngine> =
            Box::new(ServoEngine::new(&*window, window.inner_size(), config)?);
        timings.mark("engine started");

        let egui = EguiGlow::new(event_loop, engine.surface().gl(), None, None, false);
        egui.egui_ctx.set_fonts(ui::fonts(Vec::new()));
        let repaint = proxy.clone();
        egui.egui_ctx.set_request_repaint_callback(move |info| {
            drop(repaint.send_event(UserEvent::RepaintInterface(info.delay)));
        });
        load_fallback_fonts(proxy.clone());

        if let Some(profile) = &profile {
            let proxy = proxy.clone();
            let deliver = move |url| drop(proxy.send_event(UserEvent::Open(url)));
            if let Err(error) = profile::listen(&profile.directory, deliver) {
                eprintln!("comet-zero: later launches cannot reach this one: {error}");
            }
        }
        let unsandboxed = match engine.isolation() {
            Isolation::Sandboxed => None,
            Isolation::ProcessOnly { reason } => Some(reason.clone()),
        };
        let mut core = Core::new(Setup {
            engine,
            system_dark: window.theme() == Some(Theme::Dark),
            window,
            guard,
            store,
            profile,
            addresses,
            wake,
            local_offset,
        });
        core.report_timings = timings.enabled;
        if let Some(reason) = unsandboxed {
            eprintln!("comet-zero: warning: pages are not sandboxed because {reason}");
            core.toast("Pages are not sandboxed on this computer. See Settings.");
        }
        core.sync();

        Ok(Self {
            egui,
            core,
            pointer: PhysicalPosition::new(0.0, 0.0),
            modifiers: ModifiersState::empty(),
            hovered: None,
            captured: None,
            unheard_move: None,
            page_composes_text: false,
            repaint_at: None,
            switch: None,
            handle: None,
        })
    }

    fn handle(&mut self, event: WindowEvent, timings: &mut Timings) -> Result<(), String> {
        match event {
            WindowEvent::RedrawRequested => return self.draw(timings),
            WindowEvent::CursorMoved { position, .. } => {
                self.pointer = position;
                self.pointer_moved(event);
            }
            WindowEvent::CursorLeft { .. } => {
                self.tell_interface(&event);
                self.hover(None);
                self.follow_pointer(None);
            }
            WindowEvent::MouseInput { state, button, .. } => {
                self.mouse_button(&event, state == ElementState::Pressed, button);
            }
            WindowEvent::MouseWheel { delta, .. } => self.wheel(&event, delta),
            // Synthetic presses replay keys that were already held when the
            // window gained focus; nobody typed them here.
            WindowEvent::KeyboardInput {
                is_synthetic: true, ..
            } => {}
            WindowEvent::KeyboardInput { event: ref key, .. } => {
                let key = key.clone();
                self.keyboard(&event, &key);
            }
            WindowEvent::Ime(ref ime) => {
                if self.interface_has_keyboard() {
                    self.tell_interface(&event);
                } else if let (Ime::Commit(text), Some(view)) = (ime, &self.core.spaces.tab().view)
                {
                    view.send_input(InputEvent::Text(text.clone()));
                }
            }
            WindowEvent::ModifiersChanged(modifiers) => {
                self.modifiers = modifiers.state();
                self.tell_interface(&event);
            }
            WindowEvent::Resized(size) => {
                self.tell_interface(&event);
                self.core.engine.surface().resize(size);
                self.core.sync();
            }
            WindowEvent::ScaleFactorChanged { scale_factor, .. } => {
                self.tell_interface(&event);
                for tab in self.core.spaces.all_tabs() {
                    if let Some(view) = &tab.view {
                        view.set_scale_factor(scale_factor);
                    }
                }
                self.core.sync();
            }
            WindowEvent::ThemeChanged(theme) => {
                self.core.set_system_theme(theme == Theme::Dark);
            }
            WindowEvent::Focused(focused) => {
                self.tell_interface(&event);
                if let Some(view) = &self.core.spaces.tab().view {
                    view.set_focused(focused);
                }
                // Something may have changed in the meantime, such as which
                // browser is the default.
                self.core.ui.drawer_stale |= focused;
            }
            WindowEvent::DroppedFile(path) => {
                if let Ok(url) = Url::from_file_path(path) {
                    self.core.open_in_new_tab(url, true);
                }
            }
            _ => self.tell_interface(&event),
        }
        Ok(())
    }

    fn tell_interface(&mut self, event: &WindowEvent) {
        if self.egui.on_window_event(&self.core.window, event).repaint {
            self.core.redraw();
        }
    }

    fn interface_has_keyboard(&self) -> bool {
        ui::wants_keyboard(&self.core) || self.egui.egui_ctx.egui_wants_keyboard_input()
    }

    // ---- Pointer ----

    fn pointer_in_points(&self) -> egui::Pos2 {
        let scale = self.core.window.scale_factor();
        egui::pos2(
            (self.pointer.x / scale) as f32,
            (self.pointer.y / scale) as f32,
        )
    }

    /// The page that the pointer is on, if nothing covers it there.
    fn page_under_pointer(&self) -> Option<TabId> {
        match self.captured {
            Some(Captured::Interface) => None,
            Some(Captured::Page(id)) => Some(id),
            None => ui::page_at(&self.egui.egui_ctx, &self.core, self.pointer_in_points())
                .map(|(id, _)| id),
        }
    }

    fn follow_pointer(&mut self, to: Option<egui::Pos2>) {
        let docked = self.core.is_chrome_docked();
        let top = self.core.top_height();
        if self.core.ui.pointer_moved(to, top, docked) {
            self.core.redraw();
        }
    }

    /// Starts moving the window once the pointer has gone far enough for it not
    /// to be a click. The system sees to the rest, including the release of the
    /// button, which therefore has to be made up for the interface.
    fn move_window(&mut self) -> bool {
        const FAR: f64 = 3.0;
        let Some((from, _)) = &self.handle else {
            return false;
        };
        let far = FAR * self.core.window.scale_factor();
        if (self.pointer.x - from.x).hypot(self.pointer.y - from.y) < far {
            return false;
        }
        let Some((_, released)) = self.handle.take() else {
            return false;
        };
        self.captured = None;
        self.tell_interface(&released);
        if let Err(error) = self.core.window.drag_window() {
            log::warn!("could not move the window: {error}");
        }
        true
    }

    fn pointer_moved(&mut self, event: WindowEvent) {
        if self.move_window() {
            return;
        }
        self.follow_pointer(Some(self.pointer_in_points()));
        let page = self.page_under_pointer();
        // Pages get many movements, and the interface needs none of them.
        if page.is_some() && page == self.hovered {
            self.unheard_move = Some(event);
        } else {
            self.unheard_move = None;
            self.tell_interface(&event);
            self.core.redraw();
        }
        self.hover(page);
        if let Some(id) = page {
            let position = self.pointer_in(id);
            self.send(id, InputEvent::MouseMoved(position));
        }
    }

    fn hover(&mut self, page: Option<TabId>) {
        if self.hovered == page {
            return;
        }
        if let Some(old) = std::mem::replace(&mut self.hovered, page) {
            self.send(old, InputEvent::MouseLeft);
            self.core.status = None;
            self.core.redraw();
        }
    }

    fn pointer_in(&self, id: TabId) -> PhysicalPosition<f64> {
        let origin = self
            .core
            .layout
            .iter()
            .find(|(tab, _)| *tab == id)
            .map_or((0, 0), |(_, rect)| (rect.x, rect.y));
        PhysicalPosition::new(
            self.pointer.x - f64::from(origin.0),
            self.pointer.y - f64::from(origin.1),
        )
    }

    fn send(&self, id: TabId, event: InputEvent) {
        if let Some((_, tab)) = self.core.spaces.find(id)
            && let Some(view) = &tab.view
        {
            view.send_input(event);
        }
    }

    fn mouse_button(&mut self, event: &WindowEvent, pressed: bool, button: MouseButton) {
        match (button, pressed) {
            (MouseButton::Back, true) => return self.core.run(Command::Back),
            (MouseButton::Forward, true) => return self.core.run(Command::Forward),
            (MouseButton::Back | MouseButton::Forward, false) => return,
            _ => {}
        }
        if let Some(moved) = self.unheard_move.take() {
            self.tell_interface(&moved);
        }
        self.tell_interface(event);
        let page = self.page_under_pointer();
        self.handle = None;
        if pressed {
            self.captured = Some(page.map_or(Captured::Interface, Captured::Page));
            let on_handle = page.is_none() && self.core.ui.on_window_handle;
            if button == MouseButton::Left && on_handle && !ui::wants_keyboard(&self.core) {
                let mut released = event.clone();
                if let WindowEvent::MouseInput { state, .. } = &mut released {
                    *state = ElementState::Released;
                }
                self.handle = Some((self.pointer, released));
            }
        } else {
            self.captured = None;
        }
        let Some(id) = page else { return };
        if pressed {
            self.focus_page(id);
            // The engine has no idea of tabs, so this is up to us.
            let new_tab = button == MouseButton::Middle
                || (button == MouseButton::Left && Self::main_modifier(self.modifiers));
            if new_tab && let Some(link) = self.link_under_pointer() {
                self.core.open_child(link, id);
                self.captured = Some(Captured::Interface);
                return;
            }
        }
        let position = self.pointer_in(id);
        self.send(
            id,
            InputEvent::MouseButton {
                button: crate::input::mouse_button(button),
                pressed,
                position,
            },
        );
    }

    fn main_modifier(modifiers: ModifiersState) -> bool {
        if cfg!(target_os = "macos") {
            modifiers.super_key()
        } else {
            modifiers.control_key()
        }
    }

    fn link_under_pointer(&self) -> Option<Url> {
        let url = Url::parse(self.core.status.as_deref()?).ok()?;
        match url.scheme() {
            "http" | "https" => Some(url),
            // The engine keeps websites away from local files, but it does not
            // see links that we open ourselves.
            "file" if self.core.spaces.tab().page_url().scheme() == "file" => Some(url),
            _ => None,
        }
    }

    fn focus_page(&mut self, id: TabId) {
        self.egui.egui_ctx.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
        if self.core.spaces.tab().id != id {
            self.core.show_tab(id);
        }
    }

    fn wheel(&mut self, event: &WindowEvent, delta: MouseScrollDelta) {
        let Some(id) = self.page_under_pointer() else {
            return self.tell_interface(event);
        };
        if Self::main_modifier(self.modifiers) {
            let up = match delta {
                MouseScrollDelta::LineDelta(_, y) => f64::from(y),
                MouseScrollDelta::PixelDelta(delta) => delta.y,
            };
            if up != 0.0 {
                self.focus_page(id);
                self.core.run(if up > 0.0 {
                    Command::ZoomIn
                } else {
                    Command::ZoomOut
                });
            }
            return;
        }
        let position = self.pointer_in(id);
        self.send(
            id,
            InputEvent::Wheel {
                delta: crate::input::wheel(delta),
                position,
                modifiers: crate::input::modifiers(self.modifiers),
            },
        );
    }

    // ---- Keyboard ----

    fn keyboard(&mut self, event: &WindowEvent, key: &KeyEvent) {
        let pressed = key.state == ElementState::Pressed;
        if pressed && self.shortcut(key) {
            return;
        }
        if pressed && self.start_typing(key) {
            return;
        }
        if self.interface_has_keyboard() {
            return self.tell_interface(event);
        }
        let tab = self.core.spaces.tab();
        if (pressed && tab.is_start()) || tab.shows_pdf() {
            // Lets people move through the start page with Tab, and a PDF is
            // drawn by the interface.
            return self.tell_interface(event);
        }
        if let Some(view) = &self.core.spaces.tab().view {
            let event = crate::input::keyboard(key, self.modifiers);
            view.send_input(InputEvent::Keyboard(event));
        }
    }

    /// Handles the keys that belong to the browser wherever they are pressed.
    fn shortcut(&mut self, key: &KeyEvent) -> bool {
        let plain = plain_key(key);
        if plain == Key::Named(NamedKey::Escape) {
            return self.escape();
        }
        if self.core.ui.confirm.is_some() {
            return false;
        }
        if let Some(digit) = digit(&plain) {
            let main = Self::main_modifier(self.modifiers);
            let alt = self.modifiers.alt_key();
            let shift = self.modifiers.shift_key();
            if main && !alt && !shift {
                self.core.show_row(digit);
                return true;
            }
            if alt && !main && !shift {
                self.core.show_workspace(digit);
                return true;
            }
        }
        let Some(command) = Command::for_key(&plain, self.modifiers) else {
            return false;
        };
        // In a text field, these move the cursor.
        let moves = matches!(command, Command::Back | Command::Forward);
        if moves && self.interface_has_keyboard() {
            return false;
        }
        let opens_palette = matches!(command, Command::Palette | Command::Split);
        if let Some(open) = self.core.ui.palette.take()
            && opens_palette
            && open.mode == palette_mode(command)
        {
            // The same shortcut again closes it.
            self.core.redraw();
            return true;
        }
        self.core.run(command);
        true
    }

    fn escape(&mut self) -> bool {
        let core = &mut self.core;
        if core.ui.close_topmost_dialog() {
        } else if ui::wants_keyboard(core) {
            // A page is waiting for an answer, and Escape is one.
            return false;
        } else if core.ui.find.is_some() {
            core.close_find();
        } else if core.ui.drawer.take().is_some() {
        } else if core.spaces.tab().fullscreen
            && let Some(view) = &core.spaces.tab().view
        {
            view.exit_fullscreen();
        } else if core.spaces.tab().is_loading() {
            // Pages use this key too, so they still get it.
            core.stop();
            return false;
        } else {
            return false;
        }
        core.redraw();
        true
    }

    /// On an empty tab, typing searches at once. The same goes for keys that
    /// arrive before the palette has been drawn for the first time.
    fn start_typing(&mut self, key: &KeyEvent) -> bool {
        if Self::main_modifier(self.modifiers) || self.modifiers.alt_key() {
            return false;
        }
        let Some(text) = key
            .text
            .as_deref()
            .filter(|text| !text.is_empty() && !text.chars().any(char::is_control))
        else {
            return false;
        };
        if let Some(palette) = &mut self.core.ui.palette {
            if palette.focused {
                return false;
            }
            palette.type_text(text);
        } else if self.core.spaces.tab().is_start()
            && !self.interface_has_keyboard()
            && !text.trim().is_empty()
        {
            let mut palette = PaletteState::new(Mode::Address, String::new());
            palette.type_text(text);
            self.core.ui.palette = Some(palette);
        } else {
            return false;
        }
        self.core.redraw();
        true
    }

    // ---- Drawing ----

    fn draw(&mut self, timings: &mut Timings) -> Result<(), String> {
        let shown = self.core.spaces.tab().id;
        if let Some((_, since)) = self.core.switched.take() {
            self.switch = Some((shown, since));
        }
        let core = &mut self.core;
        let window = core.window.clone();
        self.egui.run(&window, |root| ui::show(root, core));
        let row = if core.tabs_on_top() {
            crate::theme::STRIP_HEIGHT
        } else {
            crate::theme::TOOLBAR_HEIGHT
        };
        crate::window_buttons::place(&window, row, ui::is_top_visible(core));

        let mut drawn: Vec<ViewId> = Vec::new();
        for (id, _) in &core.layout {
            if let Some((_, tab)) = core.spaces.find(*id)
                && let Some(view) = &tab.view
                && core.new_frames.remove(&view.id())
            {
                view.paint();
                drawn.push(view.id());
            }
        }
        let size = core.window.inner_size();
        core.engine.surface().bind()?;
        let behind = egui::Rgba::from(core.palette.surface).to_srgba_unmultiplied();
        let clear = behind.map(|channel| f32::from(channel) / 255.0);
        self.egui.painter.clear([size.width, size.height], clear);
        for (id, rect) in &core.layout {
            if let Some((_, tab)) = core.spaces.find(*id)
                && let Some(view) = &tab.view
            {
                view.composite(*rect, size);
            }
        }
        self.egui.paint(&core.window);
        core.window.pre_present_notify();
        core.engine.surface().present();

        // egui turns input methods off when it has no text field in focus, but
        // a page might.
        let page_has_keyboard = !ui::wants_keyboard(core)
            && !self.egui.egui_ctx.egui_wants_keyboard_input()
            && core.spaces.tab().view.is_some();
        if page_has_keyboard != self.page_composes_text {
            self.page_composes_text = page_has_keyboard;
            if page_has_keyboard {
                core.window.set_ime_allowed(true);
            }
        }

        timings.mark("window drawn");
        if !drawn.is_empty() {
            timings.mark("first page frame");
        }
        if core
            .spaces
            .tab()
            .pdf
            .as_ref()
            .is_some_and(|pdf| pdf.has_drawn())
        {
            timings.mark("first page of a PDF");
        }
        if let Some((_, since)) = self.switch.take() {
            timings.report(since, "to switch tabs");
        }
        Ok(())
    }
}

fn icon() -> Option<winit::window::Icon> {
    let rgba = include_bytes!("../assets/icon-64.rgba").to_vec();
    winit::window::Icon::from_rgba(rgba, 64, 64).ok()
}

fn palette_mode(command: Command) -> Mode {
    match command {
        Command::Split => Mode::Split,
        _ => Mode::Anything,
    }
}

/// What the key would type without modifiers, so that shortcuts do not depend
/// on what Shift or Control turn a key into.
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn plain_key(key: &KeyEvent) -> Key {
    use winit::platform::modifier_supplement::KeyEventExtModifierSupplement;
    key.key_without_modifiers()
}

fn digit(key: &Key) -> Option<usize> {
    let Key::Character(text) = key else {
        return None;
    };
    let digit = text.parse::<usize>().ok()?;
    (1..=9).contains(&digit).then(|| digit - 1)
}

/// The size of the window when it was last closed.
fn window_size(store: &Store) -> (LogicalSize<f64>, bool) {
    let saved = store.setting("window").ok().flatten().unwrap_or_default();
    let mut parts = saved.split(' ').map(|part| part.parse::<f64>().ok());
    let mut next = || {
        parts
            .next()
            .flatten()
            .filter(|n| (0.0..20_000.0).contains(n))
    };
    match (next(), next(), next()) {
        (Some(width), Some(height), maximized) => (
            LogicalSize::new(width.max(480.0), height.max(320.0)),
            maximized == Some(1.0),
        ),
        _ => (LogicalSize::new(1280.0, 800.0), false),
    }
}

/// Fonts for scripts that ours do not cover. They are large, so the window does
/// not wait for them.
fn load_fallback_fonts(proxy: EventLoopProxy<UserEvent>) {
    const PLACES: &[&str] = &[
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/google-noto-cjk/NotoSansCJK-Regular.ttc",
        "/usr/share/fonts/truetype/droid/DroidSansFallbackFull.ttf",
        "/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc",
        "/usr/share/fonts/truetype/noto/NotoSansArabic-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansHebrew-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansThai-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansDevanagari-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        "/System/Library/Fonts/PingFang.ttc",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "C:\\Windows\\Fonts\\msyh.ttc",
        "C:\\Windows\\Fonts\\YuGothM.ttc",
        "C:\\Windows\\Fonts\\malgun.ttf",
    ];
    let work = move || {
        let fonts: Vec<(String, FontData)> = PLACES
            .iter()
            .filter_map(|path| Some(((*path).to_owned(), std::fs::read(path).ok()?)))
            .map(|(name, bytes)| (name, FontData::from_owned(bytes)))
            .collect();
        if !fonts.is_empty() {
            drop(proxy.send_event(UserEvent::FallbackFonts(fonts)));
        }
    };
    if let Err(error) = std::thread::Builder::new().name("fonts".into()).spawn(work) {
        eprintln!("comet-zero: could not load more fonts: {error}");
    }
}
