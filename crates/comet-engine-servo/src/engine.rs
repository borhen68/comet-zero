use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use comet_engine::{
    ColorScheme, EditCommand, InputEvent, Isolation, KeyState, PixelRect, RequestPolicy, Storage,
    ViewEvent, ViewId, ViewOptions, WebEngine, WebView, WindowSurface,
};
use dpi::PhysicalSize;
use euclid::Scale;
use net_traits::pub_domains::is_same_site;
use raw_window_handle::{HasDisplayHandle, HasWindowHandle};
use servo::{
    ClipboardAction, CreateNewWebViewRequest, EventLoopWaker, JSValue, OffscreenRenderingContext,
    Opts, Preferences, RenderingContext, Servo, ServoBuilder, ServoUrl, StoragePartition,
    WebViewBuilder, WindowRenderingContext,
};
use url::Url;

use crate::delegate::{AllowEverything, OwnDocument, ViewDelegate, WantedSource};
use crate::{convert, delegate, isolation, memory};

pub struct EngineConfig {
    /// Called from any thread when [`WebEngine::pump`] has work to do.
    pub wake: Arc<dyn Fn() + Send + Sync>,
    /// Judges every request. `None` lets everything through.
    pub policy: Option<Rc<dyn RequestPolicy>>,
    /// Leaves out the features that would write to the disk.
    pub private: bool,
}

pub struct ServoEngine {
    // Fields drop in order: Servo must shut down while the surface still exists.
    partitions: RefCell<HashMap<Storage, StoragePartition>>,
    servo: Servo,
    shared: Rc<Shared>,
    isolation: Isolation,
}

/// What the engine and its views' delegates both need.
pub struct Shared {
    surface: ServoSurface,
    pub events: RefCell<Vec<(ViewId, ViewEvent)>>,
    next_id: Cell<u64>,
    pub policy: Rc<dyn RequestPolicy>,
}

struct ServoSurface(Rc<WindowRenderingContext>);

struct ServoView {
    id: ViewId,
    view: servo::WebView,
    buffer: Rc<OffscreenRenderingContext>,
    last_activation: Rc<Cell<Option<Instant>>>,
    own_document: OwnDocument,
    wanted_source: WantedSource,
    shared: Rc<Shared>,
}

impl Shared {
    pub fn next_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }
}

/// Gives a page the view it asked for. The view keeps the page's storage.
pub fn open_requested_view(
    shared: &Rc<Shared>,
    request: CreateNewWebViewRequest,
    size: PhysicalSize<u32>,
    opener: &servo::WebView,
    opener_may_open_files: bool,
) -> Result<Box<dyn WebView>, String> {
    let url = Url::parse("about:blank").map_err(|e| e.to_string())?;
    let (page, scale) = (opener.url(), opener.hidpi_scale_factor());
    build_view(shared, size, url, page, opener_may_open_files, |buffer| {
        // Without its scale from the start, later pages in the view are laid
        // out for a screen with a scale of one.
        request.builder(buffer).hidpi_scale_factor(scale)
    })
}

fn build_view(
    shared: &Rc<Shared>,
    size: PhysicalSize<u32>,
    page: Url,
    opened_from: Option<Url>,
    opener_may_open_files: bool,
    builder: impl FnOnce(Rc<OffscreenRenderingContext>) -> WebViewBuilder,
) -> Result<Box<dyn WebView>, String> {
    let id = ViewId(shared.next_id());
    shared.surface.bind()?;
    let buffer = Rc::new(shared.surface.0.offscreen_context(at_least_one_pixel(size)));
    let last_activation = Rc::new(Cell::new(None));
    let own_document = OwnDocument::default();
    let wanted_source = WantedSource::default();
    let view = builder(buffer.clone())
        .delegate(Rc::new(ViewDelegate {
            id,
            shared: shared.clone(),
            buffer: Rc::downgrade(&buffer),
            last_activation: last_activation.clone(),
            own_document: own_document.clone(),
            wanted_source: wanted_source.clone(),
            page: RefCell::new(page),
            opened_from,
            opener_may_open_files,
            controls: RefCell::default(),
        }))
        .build();
    view.show();
    Ok(Box::new(ServoView {
        id,
        view,
        buffer,
        last_activation,
        own_document,
        wanted_source,
        shared: shared.clone(),
    }))
}

#[derive(Clone)]
struct Waker(Arc<dyn Fn() + Send + Sync>);

impl EventLoopWaker for Waker {
    fn clone_box(&self) -> Box<dyn EventLoopWaker> {
        Box::new(self.clone())
    }

    fn wake(&self) {
        (self.0)();
    }
}

/// Makes TLS available to this process. Safe to call more than once.
pub fn install_crypto_provider() {
    // An error only means a provider is already installed, which is fine.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}

impl ServoEngine {
    /// Starts Servo and attaches it to `window`, which must outlive the engine.
    ///
    /// Servo keeps its options in process-wide statics, so a process can only
    /// ever hold one engine.
    pub fn new(
        window: &(impl HasDisplayHandle + HasWindowHandle),
        size: PhysicalSize<u32>,
        config: EngineConfig,
    ) -> Result<Self, String> {
        install_crypto_provider();

        let display = window.display_handle().map_err(|e| e.to_string())?;
        let handle = window.window_handle().map_err(|e| e.to_string())?;
        let context = WindowRenderingContext::new(display, handle, at_least_one_pixel(size))
            .map_err(|e| format!("could not create an OpenGL surface: {e:?}"))?;

        let isolation = isolation::detect();
        let options = Opts {
            multiprocess: true,
            // Servo's own sandbox kills pages on current systems. Page processes
            // confine themselves instead; see `isolation`.
            sandbox: false,
            // Every view brings its own storage, so Servo's shared one stays
            // empty and in memory. `temporary_storage` sounds right but does the opposite: it puts
            // the HTTP cache in a world-readable file directly under /tmp.
            config_dir: None,
            temporary_storage: false,
            ignore_certificate_errors: false,
            ..Opts::default()
        };
        let preferences = Preferences {
            embedder_name: "comet-zero".into(),
            devtools_server_enabled: false,
            // Servo has these switched off as unfinished. Sites ask for them often
            // enough that having most of a feature beats having none of it.
            dom_adoptedstylesheet_enabled: true,
            dom_async_clipboard_enabled: true,
            dom_composition_event_enabled: true,
            dom_cookiestore_enabled: true,
            dom_exec_command_enabled: true,
            dom_fontface_enabled: true,
            dom_intersection_observer_enabled: true,
            dom_notification_enabled: true,
            dom_offscreen_canvas_enabled: true,
            dom_permissions_enabled: true,
            dom_sanitizer_enabled: true,
            dom_visual_viewport_enabled: true,
            dom_web_animations_enabled: true,
            dom_webgl2_enabled: true,
            layout_css_aspect_ratio_enabled: true,
            layout_css_backdrop_filter_enabled: true,
            layout_css_columns_enabled: true,
            layout_css_container_queries_enabled: true,
            layout_css_ellipse_corners_enabled: true,
            layout_css_font_variations_enabled: true,
            layout_css_webkit_text_fill_color_enabled: true,
            layout_css_writing_mode_enabled: true,
            mathml_core_enabled: true,
            // Its database is a file, whatever the storage of the page.
            dom_indexeddb_enabled: !config.private,
            network_http_disk_cache: String::new(),
            ..Preferences::default()
        };
        comet_media::install(servo::sound_changed);
        let servo = ServoBuilder::default()
            .opts(options)
            .preferences(preferences)
            .event_loop_waker(Box::new(Waker(config.wake)))
            .build();

        Ok(Self {
            partitions: RefCell::default(),
            servo,
            shared: Rc::new(Shared {
                surface: ServoSurface(Rc::new(context)),
                events: RefCell::default(),
                next_id: Cell::new(1),
                policy: config.policy.unwrap_or_else(|| Rc::new(AllowEverything)),
            }),
            isolation,
        })
    }
}

impl ServoEngine {
    fn partition(&self, storage: &Storage) -> Result<StoragePartition, String> {
        if let Some(partition) = self.partitions.borrow().get(storage) {
            return Ok(partition.clone());
        }
        let directory = match storage {
            Storage::Memory => None,
            Storage::Directory(path) => {
                std::fs::create_dir_all(path)
                    .map_err(|e| format!("could not create {}: {e}", path.display()))?;
                Some(path.clone())
            }
        };
        let partition = self.servo.create_storage_partition(directory);
        self.partitions
            .borrow_mut()
            .insert(storage.clone(), partition.clone());
        Ok(partition)
    }
}

impl WebEngine for ServoEngine {
    fn surface(&self) -> &dyn WindowSurface {
        &self.shared.surface
    }

    fn isolation(&self) -> &Isolation {
        &self.isolation
    }

    fn pump(&self) {
        self.servo.spin_event_loop();
    }

    fn drain_events(&self) -> Vec<(ViewId, ViewEvent)> {
        std::mem::take(&mut *self.shared.events.borrow_mut())
    }

    fn create_view(&self, options: ViewOptions) -> Result<Box<dyn WebView>, String> {
        let partition = self.partition(&options.storage)?;
        let scale = Scale::new(options.scale_factor as f32);
        let page = options.url.clone();
        // Other addresses, such as `about:blank`, would take over the page's origin.
        let is_web = matches!(page.scheme(), "http" | "https");
        let from = options.opened_from.filter(|_| is_web);
        let opener = from.clone();
        let view = build_view(&self.shared, options.size, page, from, false, |buffer| {
            let builder = WebViewBuilder::new(&self.servo, buffer)
                .url(options.url)
                .hidpi_scale_factor(scale)
                .storage_partition(partition);
            match opener {
                Some(page) => builder.opened_from(page),
                None => builder,
            }
        })?;
        view.set_color_scheme(options.color_scheme);
        Ok(view)
    }

    fn save_cookies(&self) {
        for partition in self.partitions.borrow().values() {
            partition.flush();
        }
    }

    fn cookies_for(&self, storage: &Storage, url: &Url, page: Option<&Url>) -> Option<String> {
        let origin = |url: &Url| ServoUrl::from(url.clone()).origin();
        let same_site = page.is_none_or(|page| is_same_site(&origin(page), &origin(url)));
        let cookies: Vec<String> = self
            .partitions
            .borrow()
            .get(storage)?
            .cookies_for_url(url.clone())
            .iter()
            .filter(|cookie| same_site || !cookie.same_site().is_some_and(|rule| rule.is_strict()))
            .map(|cookie| format!("{}={}", cookie.name(), cookie.value()))
            .collect();
        (!cookies.is_empty()).then(|| cookies.join("; "))
    }

    fn delete_storage(&self, storage: &Storage) -> std::io::Result<()> {
        // Servo writes to the directory until the partition has stopped.
        let partition = self.partitions.borrow_mut().remove(storage);
        if let Some(partition) = partition {
            self.servo.remove_storage_partition(partition);
        }
        match storage {
            Storage::Memory => Ok(()),
            Storage::Directory(path) => delete_directory(path),
        }
    }

    fn page_memory(&self) -> Option<u64> {
        memory::of_child_processes()
    }
}

impl WindowSurface for ServoSurface {
    fn gl(&self) -> Arc<glow::Context> {
        self.0.glow_gl_api()
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        self.0.resize(at_least_one_pixel(size));
    }

    fn bind(&self) -> Result<(), String> {
        self.0
            .make_current()
            .map_err(|e| format!("could not make the OpenGL context current: {e:?}"))?;
        self.0.prepare_for_rendering();
        Ok(())
    }

    fn present(&self) {
        self.0.present();
    }
}

impl WebView for ServoView {
    fn id(&self) -> ViewId {
        self.id
    }

    fn load(&self, url: Url) {
        self.view.load(url);
    }

    fn load_document(&self, url: Url, html: String) {
        self.own_document.replace(Some((url.clone(), html)));
        self.view.load(url);
    }

    fn serve_source(&self, url: &Url, html: String) {
        // The person may have gone somewhere else in the meantime.
        let mut wanted = self.wanted_source.borrow_mut();
        let wanted = wanted.take_if(|(wanted, _)| wanted == url);
        if let Some((url, load)) = wanted {
            delegate::serve(
                load,
                url,
                html,
                "default-src 'none'; style-src 'unsafe-inline'",
            );
        }
    }

    fn reload(&self) {
        self.view.reload();
    }

    fn stop(&self) {
        self.view.stop_loading();
    }

    fn go(&self, steps: isize) {
        if steps < 0 {
            self.view.go_back(steps.unsigned_abs());
        } else if steps > 0 {
            self.view.go_forward(steps.unsigned_abs());
        }
    }

    fn set_zoom(&self, zoom: f32) {
        self.view.set_page_zoom(zoom);
    }

    fn set_muted(&self, muted: bool) {
        self.view.set_muted(muted);
    }

    fn set_visible(&self, visible: bool) {
        if visible {
            self.view.show();
        } else {
            self.view.hide();
        }
    }

    fn edit(&self, command: EditCommand) {
        self.view
            .notify_input_event(servo::InputEvent::EditingAction(match command {
                EditCommand::Cut => ClipboardAction::Cut,
                EditCommand::Copy => ClipboardAction::Copy,
                EditCommand::Paste => ClipboardAction::Paste,
            }));
    }

    fn exit_fullscreen(&self) {
        self.view.exit_fullscreen();
    }

    fn evaluate(&self, script: &str, tag: &'static str) {
        let (id, shared) = (self.id, self.shared.clone());
        self.view.evaluate_javascript(script, move |result| {
            let result = match result {
                Ok(JSValue::String(text)) => Ok(text),
                Ok(other) => Err(format!("the script produced {other:?} instead of text")),
                Err(error) => Err(format!("{error:?}")),
            };
            shared
                .events
                .borrow_mut()
                .push((id, ViewEvent::Evaluated { tag, result }));
        });
    }

    fn resize(&self, size: PhysicalSize<u32>) {
        self.view.resize(at_least_one_pixel(size));
    }

    fn set_scale_factor(&self, scale_factor: f64) {
        self.view
            .set_hidpi_scale_factor(Scale::new(scale_factor as f32));
    }

    fn set_color_scheme(&self, scheme: ColorScheme) {
        self.view.notify_theme_change(convert::theme(scheme));
    }

    fn set_focused(&self, focused: bool) {
        self.view.set_focused(focused);
    }

    fn send_input(&self, event: InputEvent) {
        let is_activation = match &event {
            InputEvent::MouseButton { .. } => true,
            InputEvent::Keyboard(event) => event.state == KeyState::Down,
            _ => false,
        };
        if is_activation {
            self.last_activation.set(Some(Instant::now()));
        }
        self.view.notify_input_event(convert::input(event));
    }

    fn paint(&self) {
        if let Err(error) = self.buffer.make_current() {
            log::error!("could not paint view {:?}: {error:?}", self.id);
            return;
        }
        self.view.paint();
    }

    fn composite(&self, target: PixelRect, window: PhysicalSize<u32>) {
        if let Some(copy) = self.buffer.render_to_parent_callback() {
            copy(&self.buffer.glow_gl_api(), convert::gl_rect(target, window));
        }
    }
}

/// Deletes a directory with everything in it. One that never existed is fine.
fn delete_directory(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_dir_all(path) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Minimised windows report a size of zero, which OpenGL surfaces reject.
fn at_least_one_pixel(size: PhysicalSize<u32>) -> PhysicalSize<u32> {
    PhysicalSize::new(size.width.max(1), size.height.max(1))
}
