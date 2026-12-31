//! The boundary between Comet Zero and the web engine underneath it.
//!
//! The app only ever talks to these traits, so replacing Servo means writing
//! one new crate rather than touching the interface code.
//!
//! Two rules keep the boundary simple:
//!
//! * **Events are pulled, not pushed.** The engine queues [`ViewEvent`]s and the
//!   app drains them after [`WebEngine::pump`]. No engine callback can re-enter
//!   app code half way through an operation. The one exception is
//!   [`RequestPolicy`], because a request cannot wait to be judged.
//! * **The engine owns the window surface.** The app borrows its OpenGL context
//!   to draw the interface over the page.

use std::path::PathBuf;
use std::sync::Arc;

pub use cursor_icon::CursorIcon;
pub use dpi::{PhysicalPosition, PhysicalSize};
pub use keyboard_types::{Code, Key, KeyState, KeyboardEvent, Location, Modifiers, NamedKey};
use url::Url;

/// Identifies a view for as long as the engine that created it lives.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct ViewId(pub u64);

/// A rectangle in physical window pixels, with the origin at the top left.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PixelRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ColorScheme {
    Light,
    Dark,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LoadStatus {
    /// The navigation has begun; nothing has been parsed yet.
    Started,
    /// The document has a body, so content can start to appear.
    HeadParsed,
    /// The document and its subresources have loaded.
    Complete,
    /// The load was abandoned before it completed.
    Stopped,
}

/// Comes before the address of a page whose source is to be shown.
pub const SOURCE_SCHEME: &str = "view-source";

pub enum ViewEvent {
    UrlChanged(Url),
    TitleChanged(Option<String>),
    LoadStatusChanged(LoadStatus),
    /// Every address in the view's back/forward list, and which one is shown.
    HistoryChanged {
        entries: Vec<Url>,
        current: usize,
    },
    /// The site's icon, or `None` if it has none.
    IconChanged(Option<Pixels>),
    /// The address under the pointer, or whatever else the page wants shown.
    StatusChanged(Option<String>),
    /// `None` means the page asked for the cursor to be hidden.
    CursorChanged(Option<CursorIcon>),
    FullscreenChanged(bool),
    /// The page can be heard, or no longer. A muted page cannot.
    SoundChanged(bool),
    /// The view was sent to an address that starts with [`SOURCE_SCHEME`], which only
    /// the app can do. Answer with [`WebView::serve_source`].
    SourceWanted(Url),
    /// There is new content for [`WebView::paint`] to draw.
    FrameReady,
    /// The page's process or thread died. The engine shows its own crash page.
    Crashed(String),
    /// The page opened another view, which shares its cookies.
    Opened(Box<dyn WebView>),
    /// The page tried to open a view although nobody had clicked or typed.
    PopupBlocked,
    /// The page needs an answer. Dropping the prompt gives the safe one.
    Prompt(PromptId, Prompt),
    /// The page no longer needs the answer.
    PromptWithdrawn(PromptId),
    /// A navigation led to a file to save. The current page stays where it is.
    Download(Arriving),
    /// A navigation led to a PDF. The page at that address is empty, so the app
    /// has to show the file over it.
    Pdf(Arriving),
    /// The page linked to something only another program can open.
    ExternalLink(Url),
    Notification {
        title: String,
        body: String,
    },
    /// The outcome of [`WebView::evaluate`]: the string the script produced, or
    /// what went wrong.
    Evaluated {
        tag: &'static str,
        result: Result<String, String>,
    },
}

/// An image as unmultiplied RGBA bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Pixels {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone, Debug)]
pub struct Download {
    pub url: Url,
    /// The `Content-Disposition` header, which may suggest a file name.
    pub disposition: Option<String>,
    /// The name that the page suggests. The server's comes first.
    pub name: Option<String>,
    /// The page that led to it, unless a person typed the address.
    pub page: Option<Url>,
}

/// A file on its way.
pub struct Arriving {
    pub download: Download,
    /// How long it is, if the server said so.
    pub length: Option<u64>,
    /// Waits for the file to arrive, so read it on another thread. Dropping it
    /// stops the transfer.
    pub body: Box<dyn std::io::Read + Send>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PromptId(pub u64);

/// Sends an answer back to the page.
pub type Reply<T> = Box<dyn FnOnce(T)>;

/// A question from a page. Positions are physical pixels within the view.
///
/// The text in these comes from the page, so show it in a way that cannot be
/// mistaken for the browser speaking.
pub enum Prompt {
    Permission {
        feature: Feature,
        reply: Reply<bool>,
    },
    Alert {
        message: String,
        reply: Reply<()>,
    },
    Confirm {
        message: String,
        reply: Reply<bool>,
    },
    Text {
        message: String,
        value: String,
        reply: Reply<Option<String>>,
    },
    SignIn {
        host: String,
        reply: Reply<Option<(String, String)>>,
    },
    Select {
        anchor: PixelRect,
        choices: Vec<Choice>,
        selected: Vec<usize>,
        multiple: bool,
        reply: Reply<Vec<usize>>,
    },
    Color {
        anchor: PixelRect,
        value: [u8; 3],
        reply: Reply<[u8; 3]>,
    },
    Files {
        multiple: bool,
        directory: bool,
        /// Extensions without the dot. Empty means anything.
        extensions: Vec<String>,
        reply: Reply<Option<Vec<PathBuf>>>,
    },
    Menu {
        anchor: PixelRect,
        link: Option<Url>,
        image: Option<Url>,
        /// Whether some text on the page is selected.
        selected: bool,
        /// Whether the click was in a field that can be typed in.
        editable: bool,
        /// What can be done to the text here.
        edits: Vec<Edit>,
        reply: Reply<Option<Edit>>,
    },
}

/// One line of a `<select>` list.
#[derive(Clone, Debug, PartialEq)]
pub enum Choice {
    Heading(String),
    Option {
        id: usize,
        label: String,
        enabled: bool,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Edit {
    Cut,
    Copy,
    Paste,
    SelectAll,
}

/// Something a page may only do with permission.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum Feature {
    Location,
    Notifications,
    Camera,
    Microphone,
    Other(&'static str),
}

impl Feature {
    /// Completes the sentence "this site wants to …".
    pub fn request(self) -> &'static str {
        match self {
            Self::Location => "know where you are",
            Self::Notifications => "send you notifications",
            Self::Camera => "use your camera",
            Self::Microphone => "use your microphone",
            Self::Other(request) => request,
        }
    }

    /// A stable name to store decisions under.
    pub fn name(self) -> &'static str {
        match self {
            Self::Location => "location",
            Self::Notifications => "notifications",
            Self::Camera => "camera",
            Self::Microphone => "microphone",
            Self::Other(request) => request,
        }
    }
}

/// What a request is for.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RequestKind {
    Document,
    Frame,
    Script,
    Style,
    Image,
    Font,
    Media,
    Fetch,
    Other,
}

#[derive(Clone, Debug)]
pub struct Request {
    pub view: ViewId,
    pub url: Url,
    /// The page that caused the request.
    pub page: Url,
    pub kind: RequestKind,
}

/// Decides which requests may leave the machine.
///
/// The engine calls this in the middle of [`WebEngine::pump`], so it must be
/// quick and must not call the engine back.
pub trait RequestPolicy {
    fn allows(&self, request: &Request) -> bool;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EditCommand {
    Cut,
    Copy,
    Paste,
}

/// Where a view's cookies, cache and site storage live. Views with equal values
/// share them; all others cannot see them.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum Storage {
    /// Never touches the disk. Gone when the engine stops.
    Memory,
    Directory(PathBuf),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MouseButton {
    Left,
    Middle,
    Right,
    Back,
    Forward,
    Other(u16),
}

/// How a wheel movement was measured. Positive `x`/`y` reveal content to the
/// left of and above the current position.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WheelDelta {
    Lines { x: f64, y: f64 },
    Pixels { x: f64, y: f64 },
}

/// Input for a view. Positions are physical pixels relative to the view.
#[derive(Clone, Debug)]
pub enum InputEvent {
    MouseMoved(PhysicalPosition<f64>),
    MouseLeft,
    MouseButton {
        button: MouseButton,
        pressed: bool,
        position: PhysicalPosition<f64>,
    },
    Wheel {
        delta: WheelDelta,
        position: PhysicalPosition<f64>,
        modifiers: Modifiers,
    },
    Keyboard(KeyboardEvent),
    /// Text that an input method finished composing.
    Text(String),
}

/// How well web content is contained on this machine, from best to worst.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Isolation {
    /// Pages run in separate processes confined by an operating system sandbox.
    Sandboxed,
    /// Pages run in separate processes that keep the user's full rights.
    ProcessOnly { reason: String },
}

#[derive(Clone, Debug)]
pub struct ViewOptions {
    pub url: Url,
    pub size: PhysicalSize<u32>,
    pub scale_factor: f64,
    pub color_scheme: ColorScheme,
    pub storage: Storage,
    /// The page that had the link to `url`, unless a person typed the address.
    pub opened_from: Option<Url>,
}

/// The window's drawing surface, owned by the engine and shared with the UI.
pub trait WindowSurface {
    /// The OpenGL context that both the page and the interface are drawn with.
    fn gl(&self) -> Arc<glow::Context>;
    fn resize(&self, size: PhysicalSize<u32>);
    /// Makes the context current and targets the window's own framebuffer.
    fn bind(&self) -> Result<(), String>;
    /// Shows everything drawn since the last call.
    fn present(&self);
}

pub trait WebEngine {
    fn surface(&self) -> &dyn WindowSurface;
    fn isolation(&self) -> &Isolation;
    /// Lets the engine do pending work. Call this whenever its waker fires.
    fn pump(&self);
    /// Removes and returns everything that happened since the last call.
    fn drain_events(&self) -> Vec<(ViewId, ViewEvent)>;
    fn create_view(&self, options: ViewOptions) -> Result<Box<dyn WebView>, String>;
    /// Starts writing cookies to disk, so that a crash does not lose them.
    fn save_cookies(&self);
    /// The `Cookie` header a request for `url` would carry if `page` linked to it.
    fn cookies_for(&self, storage: &Storage, url: &Url, page: Option<&Url>) -> Option<String>;
    /// Deletes everything sites have kept in `storage`: cookies, sign-ins, local
    /// databases and caches. Drop every view that uses it first. A view created
    /// afterwards starts with nothing.
    fn delete_storage(&self, storage: &Storage) -> std::io::Result<()>;
    /// Bytes of memory used by page processes, where the system can tell.
    fn page_memory(&self) -> Option<u64>;
}

/// One page. Dropping it closes the page.
pub trait WebView {
    fn id(&self) -> ViewId;
    fn load(&self, url: Url);
    /// Shows a document made by the app as if it had been found at `url`. The
    /// document cannot run scripts.
    fn load_document(&self, url: Url, html: String);
    /// Answers [`ViewEvent::SourceWanted`] with a document that can run and load nothing.
    fn serve_source(&self, url: &Url, html: String);
    fn reload(&self);
    /// Gives up what is still loading and keeps what is on screen. A view that
    /// has not shown its first page yet ignores this.
    fn stop(&self);
    /// Moves through the back/forward list; negative numbers go back.
    fn go(&self, steps: isize);
    fn set_zoom(&self, zoom: f32);
    fn resize(&self, size: PhysicalSize<u32>);
    fn set_scale_factor(&self, scale_factor: f64);
    fn set_color_scheme(&self, scheme: ColorScheme);
    /// Silences the view, whatever it plays and wherever it goes next.
    fn set_muted(&self, muted: bool);
    /// Hidden views stop drawing and slow down.
    fn set_visible(&self, visible: bool);
    fn set_focused(&self, focused: bool);
    fn send_input(&self, event: InputEvent);
    fn edit(&self, command: EditCommand);
    fn exit_fullscreen(&self);
    /// Runs a script that produces a string. The answer arrives as
    /// [`ViewEvent::Evaluated`] with the same tag. The page can interfere with
    /// scripts, so treat the answer as untrusted.
    fn evaluate(&self, script: &str, tag: &'static str);
    /// Renders the latest content into the view's private buffer.
    fn paint(&self);
    /// Copies the private buffer into the window. The surface must be bound.
    fn composite(&self, target: PixelRect, window: PhysicalSize<u32>);
}
