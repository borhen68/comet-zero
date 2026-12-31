//! Receives Servo's callbacks and queues them for the app.

use std::cell::{Cell, RefCell};
use std::io::{self, Cursor, Read};
use std::rc::{Rc, Weak};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use comet_engine::{
    Arriving, Choice, Download, Edit, LoadStatus, Prompt, PromptId, Request, RequestKind,
    RequestPolicy, SOURCE_SCHEME, ViewEvent, ViewId,
};
use servo::{
    AuthenticationRequest, ContextMenuAction, ContextMenuElementInformationFlags as MenuFlags,
    ContextMenuItem, CreateNewWebViewRequest, EmbedderControl, EmbedderControlId, FilePicker,
    NavigationRequest, Notification, PermissionRequest, RgbColor, SelectElementOptionOrOptgroup,
    SimpleDialog, WebResourceLoad, WebResourceResponse, WebResourceResponseMsg, WebView,
    WebViewDelegate,
};
use url::Url;

use crate::convert;
use crate::engine::{self, Shared};

/// How long after a click or key press a page may still open a view.
const ACTIVATION: Duration = Duration::from_secs(2);

/// The document from [`comet_engine::WebView::load_document`] and its address.
pub type OwnDocument = Rc<RefCell<Option<(Url, String)>>>;

/// What waits for [`comet_engine::WebView::serve_source`], and its address.
pub type WantedSource = Rc<RefCell<Option<(Url, WebResourceLoad)>>>;

pub struct ViewDelegate {
    pub id: ViewId,
    pub shared: Rc<Shared>,
    pub buffer: Weak<servo::OffscreenRenderingContext>,
    pub last_activation: Rc<Cell<Option<Instant>>>,
    pub own_document: OwnDocument,
    pub wanted_source: WantedSource,
    /// The page being shown or on its way. Servo announces a new address only
    /// after the page has already asked for its first scripts and styles.
    pub page: RefCell<Url>,
    /// The page that opened this view.
    pub opened_from: Option<Url>,
    /// Whether this view was opened by a page that may open files itself.
    pub opener_may_open_files: bool,
    pub controls: RefCell<Vec<(EmbedderControlId, PromptId)>>,
}

impl ViewDelegate {
    fn download(&self, view: &WebView, response: WebResourceResponse) -> Download {
        Download {
            // The page still being shown. A view opened for the file shows none.
            page: view
                .url()
                .filter(|url| url.scheme() != "about")
                .or_else(|| self.opened_from.clone()),
            disposition: response
                .headers
                .get("content-disposition")
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned()),
            name: None,
            url: response.url,
        }
    }

    fn arriving(
        &self,
        view: &WebView,
        response: WebResourceResponse,
        body: Receiver<WebResourceResponseMsg>,
    ) -> Arriving {
        // The length of a compressed response says little about the file.
        let header = |name| response.headers.get(name)?.to_str().ok();
        let length = match header("content-encoding") {
            None => header("content-length").and_then(|length| length.parse().ok()),
            Some(_) => None,
        };
        Arriving {
            length,
            body: Box::new(Body {
                pieces: body,
                piece: Cursor::default(),
                is_complete: false,
            }),
            download: self.download(view, response),
        }
    }

    fn push(&self, event: ViewEvent) {
        self.shared.events.borrow_mut().push((self.id, event));
    }

    fn prompt(&self, control: Option<EmbedderControlId>, prompt: Prompt) {
        let id = PromptId(self.shared.next_id());
        if let Some(control) = control {
            self.controls.borrow_mut().push((control, id));
        }
        self.push(ViewEvent::Prompt(id, prompt));
    }

    fn may_open_files(&self, view: &WebView) -> bool {
        may_open_files(view.url().as_ref(), self.opener_may_open_files)
    }

    fn was_just_used(&self) -> bool {
        self.last_activation
            .get()
            .is_some_and(|when| when.elapsed() < ACTIVATION)
    }
}

impl WebViewDelegate for ViewDelegate {
    fn notify_url_changed(&self, _: WebView, url: Url) {
        self.push(ViewEvent::UrlChanged(url));
    }

    fn notify_page_title_changed(&self, _: WebView, title: Option<String>) {
        self.push(ViewEvent::TitleChanged(title));
    }

    fn notify_load_status_changed(&self, _: WebView, status: servo::LoadStatus) {
        self.push(ViewEvent::LoadStatusChanged(convert::load_status(status)));
    }

    fn notify_history_changed(&self, _: WebView, entries: Vec<Url>, current: usize) {
        self.push(ViewEvent::HistoryChanged { entries, current });
    }

    fn notify_favicon_changed(&self, view: WebView) {
        let icon = view.favicon().map(|image| convert::pixels(&image));
        self.push(ViewEvent::IconChanged(icon));
    }

    fn notify_status_text_changed(&self, _: WebView, status: Option<String>) {
        self.push(ViewEvent::StatusChanged(status));
    }

    fn notify_cursor_changed(&self, _: WebView, cursor: servo::Cursor) {
        self.push(ViewEvent::CursorChanged(convert::cursor(cursor)));
    }

    fn notify_fullscreen_state_changed(&self, _: WebView, fullscreen: bool) {
        self.push(ViewEvent::FullscreenChanged(fullscreen));
    }

    fn notify_sound_changed(&self, _: WebView, sounding: bool) {
        self.push(ViewEvent::SoundChanged(sounding));
    }

    fn notify_new_frame_ready(&self, _: WebView) {
        self.push(ViewEvent::FrameReady);
    }

    fn notify_crashed(&self, _: WebView, reason: String, _: Option<String>) {
        self.push(ViewEvent::Crashed(reason));
    }

    fn save_download(
        &self,
        view: WebView,
        response: WebResourceResponse,
        name: Option<String>,
        body: Receiver<WebResourceResponseMsg>,
    ) {
        let mut file = self.arriving(&view, response, body);
        file.download.name = name;
        self.push(ViewEvent::Download(file));
    }

    fn show_pdf(
        &self,
        view: WebView,
        response: WebResourceResponse,
        body: Receiver<WebResourceResponseMsg>,
    ) {
        let file = ViewEvent::Pdf(self.arriving(&view, response, body));
        // It is sent before the empty page that stands in for it. They take
        // different ways, though, and Servo may have handed over the page first.
        let mut events = self.shared.events.borrow_mut();
        let is_page = |(view, event): &(ViewId, ViewEvent)| {
            *view == self.id
                && matches!(event, ViewEvent::LoadStatusChanged(LoadStatus::HeadParsed))
        };
        let at = events.iter().position(is_page).unwrap_or(events.len());
        events.insert(at, (self.id, file));
    }

    fn request_navigation(&self, view: WebView, request: NavigationRequest) {
        match request.url.scheme() {
            "http" | "https" | "about" | "data" | "blob" | "javascript" => request.allow(),
            // Addresses that a person typed do not come through here.
            "file" if self.may_open_files(&view) => request.allow(),
            "file" => request.deny(),
            // Not for pages to use. When the app goes there, it is not asked.
            SOURCE_SCHEME => request.deny(),
            _ if self.is_own_document(&request.url) => request.allow(),
            _ => {
                let url = request.url.clone();
                request.deny();
                if self.was_just_used() {
                    self.push(ViewEvent::ExternalLink(url));
                }
            }
        }
    }

    fn request_create_new(&self, view: WebView, request: CreateNewWebViewRequest) {
        if !self.was_just_used() {
            self.push(ViewEvent::PopupBlocked);
            return;
        }
        // One click opens one view.
        self.last_activation.set(None);
        let Some(size) = self.buffer.upgrade().map(|buffer| {
            use servo::RenderingContext;
            buffer.size()
        }) else {
            return;
        };
        let may_open_files = self.may_open_files(&view);
        match engine::open_requested_view(&self.shared, request, size, &view, may_open_files) {
            Ok(view) => self.push(ViewEvent::Opened(view)),
            Err(error) => log::error!("could not open a view for a page: {error}"),
        }
    }

    fn request_permission(&self, _: WebView, request: PermissionRequest) {
        self.prompt(
            None,
            Prompt::Permission {
                feature: convert::feature(request.feature()),
                reply: Box::new(move |allowed| {
                    if allowed {
                        request.allow();
                    } else {
                        request.deny();
                    }
                }),
            },
        );
    }

    fn request_authentication(&self, _: WebView, request: AuthenticationRequest) {
        let host = request.url().host_str().unwrap_or_default().to_owned();
        self.prompt(
            None,
            Prompt::SignIn {
                host,
                reply: Box::new(move |answer| {
                    if let Some((name, password)) = answer {
                        request.authenticate(name, password);
                    }
                }),
            },
        );
    }

    fn show_embedder_control(&self, _: WebView, control: EmbedderControl) {
        let id = control.id();
        let prompt = match control {
            EmbedderControl::SelectElement(select) => select_prompt(select),
            EmbedderControl::ColorPicker(mut picker) => Prompt::Color {
                anchor: convert::anchor(picker.position()),
                value: picker
                    .current_color()
                    .map_or([0; 3], |c| [c.red, c.green, c.blue]),
                reply: Box::new(move |[red, green, blue]| {
                    picker.select(Some(RgbColor { red, green, blue }));
                    picker.submit();
                }),
            },
            EmbedderControl::FilePicker(picker) => files_prompt(picker),
            EmbedderControl::SimpleDialog(dialog) => dialog_prompt(dialog),
            EmbedderControl::ContextMenu(menu) => menu_prompt(menu),
            EmbedderControl::Tooltip(tooltip) => {
                self.push(ViewEvent::StatusChanged(Some(tooltip.text)));
                return;
            }
            EmbedderControl::InputMethod(_) => return,
        };
        self.prompt(Some(id), prompt);
    }

    fn hide_embedder_control(&self, _: WebView, control: EmbedderControlId) {
        let mut controls = self.controls.borrow_mut();
        if let Some(index) = controls.iter().position(|(id, _)| *id == control) {
            let (_, prompt) = controls.remove(index);
            self.push(ViewEvent::PromptWithdrawn(prompt));
        }
    }

    fn load_web_resource(&self, _: WebView, load: WebResourceLoad) {
        let request = load.request();
        let url = request.url.clone().into_url();
        let kind = convert::request_kind(request.destination);
        if kind == RequestKind::Document {
            if self.is_own_document(&url) {
                self.serve_own_document(load);
                return;
            }
            if url.scheme() == SOURCE_SCHEME && request.is_for_main_frame {
                self.wanted_source.replace(Some((url.clone(), load)));
                self.push(ViewEvent::SourceWanted(url.clone()));
            }
            self.page.replace(url);
            return;
        }
        if !matches!(url.scheme(), "http" | "https" | "ws" | "wss") {
            return;
        }
        let request = Request {
            view: self.id,
            page: self.page.borrow().clone(),
            url,
            kind,
        };
        if !self.shared.policy.allows(&request) {
            load.intercept(WebResourceResponse::new(request.url))
                .cancel();
        }
    }

    fn show_notification(&self, _: WebView, notification: Notification) {
        self.push(ViewEvent::Notification {
            title: notification.title,
            body: notification.body,
        });
    }
}

/// A file that is still arriving.
struct Body {
    pieces: Receiver<WebResourceResponseMsg>,
    piece: Cursor<Vec<u8>>,
    is_complete: bool,
}

impl Read for Body {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        loop {
            let count = self.piece.read(buffer)?;
            if count > 0 || self.is_complete || buffer.is_empty() {
                return Ok(count);
            }
            match self.pieces.recv() {
                Ok(WebResourceResponseMsg::SendBodyData(bytes)) => self.piece = Cursor::new(bytes),
                Ok(WebResourceResponseMsg::FinishLoad) => self.is_complete = true,
                _ => return Err(io::ErrorKind::UnexpectedEof.into()),
            }
        }
    }
}

impl ViewDelegate {
    fn is_own_document(&self, url: &Url) -> bool {
        self.own_document
            .borrow()
            .as_ref()
            .is_some_and(|(own, _)| own == url)
    }

    fn serve_own_document(&self, load: WebResourceLoad) {
        let Some((url, html)) = self.own_document.borrow().clone() else {
            return;
        };
        self.page.replace(url.clone());
        serve(
            load,
            url,
            html,
            "default-src 'none'; img-src http: https: data:; style-src 'unsafe-inline'",
        );
    }
}

/// Answers a request with a document. `policy` says what the document may load.
pub fn serve(load: WebResourceLoad, url: Url, html: String, policy: &str) {
    let mut response = WebResourceResponse::new(url);
    for (name, value) in [
        ("content-type", "text/html; charset=utf-8"),
        ("content-security-policy", policy),
        ("referrer-policy", "no-referrer"),
    ] {
        if let Ok(value) = value.parse() {
            response.headers.insert(name, value);
        }
    }
    let mut load = load.intercept(response);
    load.send_body_data(html.into_bytes());
    load.finish();
}

fn select_prompt(mut select: servo::SelectElement) -> Prompt {
    let mut choices = Vec::new();
    let option = |option: &servo::SelectElementOption, enabled: bool| Choice::Option {
        id: option.id,
        label: option.label.clone(),
        enabled: enabled && !option.is_disabled,
    };
    for entry in select.options() {
        match entry {
            SelectElementOptionOrOptgroup::Option(entry) => choices.push(option(entry, true)),
            SelectElementOptionOrOptgroup::Optgroup { label, options, .. } => {
                choices.push(Choice::Heading(label.clone()));
                choices.extend(options.iter().map(|entry| option(entry, true)));
            }
        }
    }
    Prompt::Select {
        anchor: convert::anchor(select.position()),
        choices,
        selected: select.selected_options(),
        multiple: select.allow_select_multiple(),
        reply: Box::new(move |selected| {
            select.select(selected);
            select.submit();
        }),
    }
}

fn files_prompt(mut picker: FilePicker) -> Prompt {
    Prompt::Files {
        multiple: picker.allow_select_multiple(),
        directory: picker.select_directory(),
        extensions: picker
            .filter_patterns()
            .iter()
            .map(|pattern| pattern.0.trim_start_matches('.').to_owned())
            .collect(),
        reply: Box::new(move |paths| match paths {
            Some(paths) => {
                picker.select(&paths);
                picker.submit();
            }
            None => picker.dismiss(),
        }),
    }
}

fn dialog_prompt(dialog: SimpleDialog) -> Prompt {
    match dialog {
        SimpleDialog::Alert(alert) => Prompt::Alert {
            message: alert.message().to_owned(),
            reply: Box::new(move |()| alert.confirm()),
        },
        SimpleDialog::Confirm(confirm) => Prompt::Confirm {
            message: confirm.message().to_owned(),
            reply: Box::new(move |agreed| {
                if agreed {
                    confirm.confirm();
                } else {
                    confirm.dismiss();
                }
            }),
        },
        SimpleDialog::Prompt(mut prompt) => Prompt::Text {
            message: prompt.message().to_owned(),
            value: prompt.current_value().to_owned(),
            reply: Box::new(move |answer| match answer {
                Some(answer) => {
                    prompt.set_current_value(&answer);
                    prompt.confirm();
                }
                None => prompt.dismiss(),
            }),
        },
    }
}

/// Servo offers more than this. The app does the rest itself, because it knows
/// more about tabs and their history.
fn menu_prompt(menu: servo::ContextMenu) -> Prompt {
    let edits = menu.items().iter().filter_map(|item| match item {
        ContextMenuItem::Item {
            action,
            enabled: true,
            ..
        } => edit(*action),
        _ => None,
    });
    let element = menu.element_info();
    Prompt::Menu {
        anchor: convert::anchor(menu.position()),
        link: element.link_url.clone(),
        image: element.image_url.clone(),
        selected: element.flags.contains(MenuFlags::Selection),
        editable: element.flags.contains(MenuFlags::EditableText),
        edits: edits.collect(),
        reply: Box::new(move |chosen| match chosen {
            Some(Edit::Cut) => menu.select(ContextMenuAction::Cut),
            Some(Edit::Copy) => menu.select(ContextMenuAction::Copy),
            Some(Edit::Paste) => menu.select(ContextMenuAction::Paste),
            Some(Edit::SelectAll) => menu.select(ContextMenuAction::SelectAll),
            None => menu.dismiss(),
        }),
    }
}

fn edit(action: ContextMenuAction) -> Option<Edit> {
    match action {
        ContextMenuAction::Cut => Some(Edit::Cut),
        ContextMenuAction::Copy => Some(Edit::Copy),
        ContextMenuAction::Paste => Some(Edit::Paste),
        ContextMenuAction::SelectAll => Some(Edit::SelectAll),
        _ => None,
    }
}

/// Whether a page may lead to a file on this computer. Only local pages may: a
/// website has no business there. An empty page belongs to whoever opened it, so
/// a website cannot get around this with a blank pop-up.
fn may_open_files(page: Option<&Url>, opener_may: bool) -> bool {
    match page.map(Url::scheme) {
        Some("file") => true,
        None | Some("about") => opener_may,
        Some(_) => false,
    }
}

/// Lets everything through. For when no blocker has been set up.
pub struct AllowEverything;

impl RequestPolicy for AllowEverything {
    fn allows(&self, _: &Request) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn may(page: &str, opener_may: bool) -> bool {
        may_open_files(Some(&Url::parse(page).unwrap()), opener_may)
    }

    #[test]
    fn a_file_that_breaks_off_is_an_error() {
        let read = |messages: Vec<WebResourceResponseMsg>| {
            let (sender, pieces) = std::sync::mpsc::channel();
            messages.into_iter().for_each(|m| sender.send(m).unwrap());
            drop(sender);
            let mut file = Vec::new();
            let mut body = Body {
                pieces,
                piece: Cursor::default(),
                is_complete: false,
            };
            body.read_to_end(&mut file).map(|_| file)
        };
        use WebResourceResponseMsg::{CancelLoad, FinishLoad, SendBodyData};
        let piece = |text: &str| SendBodyData(text.into());
        let whole = read(vec![piece("ab"), piece(""), piece("c"), FinishLoad]);
        assert_eq!(whole.unwrap(), b"abc");
        assert!(read(vec![piece("ab"), CancelLoad]).is_err());
        assert!(read(vec![piece("ab")]).is_err());
    }

    #[test]
    fn local_pages_may_open_files() {
        assert!(may("file:///home/me/index.html", false));
        assert!(may("about:blank", true));
        assert!(may_open_files(None, true));
    }

    #[test]
    fn websites_may_not_open_files() {
        assert!(!may("https://a.example/", false));
        assert!(!may("http://a.example/", false));
        // Even in a tab that a local page opened.
        assert!(!may("https://a.example/", true));
    }

    #[test]
    fn websites_cannot_open_files_through_an_empty_page() {
        assert!(!may("about:blank", false));
        assert!(!may("about:srcdoc", false));
        assert!(!may_open_files(None, false));
        assert!(!may("data:text/html,hello", false));
        assert!(!may("blob:https://a.example/1", false));
    }
}
