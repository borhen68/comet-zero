//! A PDF in a tab: where its pages are, which of them are drawn, what is
//! selected and what was found. `ui/pdf.rs` puts it on the screen, and another
//! process does the reading; see `comet_pdf`.

use std::collections::HashMap;
use std::io::Read;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use comet_engine::{Arriving, Download};
use comet_pdf::{Document, Event, PageText, Place, Refusal, Request, Span, Tile};
use egui::{ColorImage, Pos2, Rect, TextureHandle, TextureOptions, Vec2};
use url::Url;

use crate::downloads;
use crate::scripts::Found;

const PROCESS: &str = "--pdf-process";
/// The space around pages, in points of the screen.
pub const GAP: f64 = 12.0;
/// A page is 72 points to the inch, and a screen is taken to have 96.
const ACTUAL_SIZE: f32 = 96.0 / 72.0;
/// Pages that would be larger than this, in pixels, are drawn coarsely, and only
/// the part that can be seen is drawn sharply on top.
const MOST_WHOLE: f32 = 16.0 * 1024.0 * 1024.0;
const COARSE: f32 = 3.0 * 1024.0 * 1024.0;
/// How long the size has to stay the same before pages are drawn again for it.
const SETTLED: Duration = Duration::from_millis(120);

/// Reads a PDF for the browser if this process was launched to do that. Call it
/// before starting threads. Returns `true` once it is done.
pub fn run_helper_process() -> bool {
    if std::env::args().nth(1).as_deref() != Some(PROCESS) {
        return false;
    }
    comet_engine_servo::confine_this_process();
    if let Err(error) = comet_pdf::run() {
        eprintln!("comet-zero: the process that reads a PDF stopped: {error}");
    }
    true
}

pub struct Pdf {
    pub file: Download,
    pub name: String,
    pub stage: Stage,
    /// Whether the empty page that comes with it is there.
    pub has_page: bool,
    /// What the tab should be called, once.
    pub new_title: Option<String>,
    /// Whether pages are as wide as there is room for.
    pub fit: bool,
    /// Whether it has yet to be laid out for the first time.
    is_new: bool,
    pub pages: Pages,
    /// How many points of the screen a point of a page takes.
    pub scale: f32,
    /// What is at the top left corner.
    scroll: [f64; 2],
    /// How far there is to go until a key press is carried out.
    gliding: Vec2,
    view: Vec2,
    /// Pixels in a point of the screen.
    density: f32,
    longest_side: f32,
    scaled_at: Instant,
    /// Where to go once the pages are known: a page and how far down it.
    go_to: Option<f64>,

    received: Arc<AtomicU64>,
    /// How much of that was known when it was last drawn.
    told: u64,
    length: Option<u64>,
    body: Option<Receiver<Result<Vec<u8>, String>>>,
    pub bytes: Option<Arc<Vec<u8>>>,
    document: Document,
    drawn: HashMap<u32, Drawn>,
    /// Pictures that have not been turned into textures yet.
    arrived: Vec<(Tile, Vec<u8>)>,

    /// Where selecting began and where it is now.
    pub selection: Option<(Place, Place)>,
    copy: Option<(Place, Place)>,
    pub copied: Option<String>,
    search: Option<Search>,
    /// Something found that has to be scrolled to.
    reveal: Option<Span>,
}

pub enum Stage {
    Loading,
    /// It needs a password, or another one than was given.
    Locked {
        password: String,
        was_wrong: bool,
        /// Whether the field for it has yet to get the keyboard.
        take_focus: bool,
    },
    Failed(String),
    Open,
}

#[derive(Default)]
pub struct Drawn {
    pub whole: Option<Picture>,
    /// A sharper part of the page.
    pub detail: Option<Picture>,
    pub text: Option<PageText>,
    pub failed: bool,
    has_no_text: bool,
}

pub struct Picture {
    pub texture: TextureHandle,
    pub tile: Tile,
}

struct Search {
    id: u32,
    query: String,
    /// The first page that has not been searched.
    next: u32,
    /// Whether a page brought the search down. From then on they are searched
    /// one at a time, so that only that page is left out.
    careful: bool,
    spans: Vec<Span>,
    current: Option<usize>,
    /// Matches before this page are only used if there are none after it.
    from: u32,
}

/// The pages below each other.
#[derive(Default)]
pub struct Pages {
    pub sizes: Vec<Vec2>,
    /// The height of everything above each page in points, and of all pages.
    above: Vec<f64>,
    widest: f32,
}

impl Pages {
    fn new(mut sizes: Vec<(f32, f32)>) -> Self {
        // They come from the process that read the file, which is not to be trusted.
        for side in sizes.iter_mut().flat_map(|(width, height)| [width, height]) {
            *side = if side.is_finite() {
                side.clamp(1.0, 100_000.0)
            } else {
                1.0
            };
        }
        let mut above = vec![0.0];
        let mut sum = 0.0;
        above.extend(sizes.iter().map(|(_, height)| {
            sum += f64::from(*height);
            sum
        }));
        Self {
            widest: sizes.iter().fold(0.0, |most, (width, _)| most.max(*width)),
            above,
            sizes: sizes.into_iter().map(Vec2::from).collect(),
        }
    }

    pub fn len(&self) -> usize {
        self.sizes.len()
    }

    pub fn top(&self, page: usize, scale: f32) -> f64 {
        let above = self.above.get(page).copied().unwrap_or_default();
        above * f64::from(scale) + GAP * (page + 1) as f64
    }

    fn height(&self, scale: f32) -> f64 {
        self.top(self.len(), scale)
    }

    /// The page at a height, or the one above if it is between two.
    fn at(&self, y: f64, scale: f32) -> usize {
        let (mut low, mut high) = (0, self.len());
        while low + 1 < high {
            let middle = usize::midpoint(low, high);
            if self.top(middle, scale) <= y {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }
}

impl Pdf {
    pub fn new(file: Arriving, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let Arriving {
            download,
            length,
            body,
        } = file;
        let mut name = downloads::file_name(
            download.disposition.as_deref(),
            download.name.as_deref(),
            &download.url,
        );
        if !name.to_ascii_lowercase().ends_with(".pdf") {
            name.push_str(".pdf");
        }
        let received = Arc::new(AtomicU64::new(0));
        let (sender, receiver) = channel();
        let (count, tell) = (received.clone(), wake.clone());
        let load = move || {
            let result = load(body, length, &count, &*tell);
            // Nobody is listening if the tab has gone somewhere else.
            let _ = sender.send(result);
            tell();
        };
        let started = std::thread::Builder::new()
            .name("pdf-file".into())
            .spawn(load);
        let mut pdf = Self {
            stage: match started {
                Ok(_) => Stage::Loading,
                Err(error) => Stage::Failed(format!("It could not be loaded: {error}.")),
            },
            has_page: false,
            new_title: Some(name.clone()),
            name,
            fit: false,
            is_new: true,
            pages: Pages::default(),
            scale: ACTUAL_SIZE,
            scroll: [0.0; 2],
            gliding: Vec2::ZERO,
            view: Vec2::ZERO,
            density: 1.0,
            longest_side: 2048.0,
            scaled_at: Instant::now(),
            go_to: None,
            received,
            told: 0,
            length,
            body: Some(receiver),
            bytes: None,
            document: Document::new(start_process, wake),
            drawn: HashMap::new(),
            arrived: Vec::new(),
            selection: None,
            copy: None,
            copied: None,
            search: None,
            reveal: None,
            file: download,
        };
        let url = pdf.file.url.clone();
        pdf.follow_fragment(&url);
        pdf
    }

    /// Whether this is what an address leads to.
    pub fn is_at(&self, url: &Url) -> bool {
        is_same_page(&self.file.url, url)
    }

    /// `#page=3` is how links lead into the middle of a PDF.
    pub fn follow_fragment(&mut self, url: &Url) {
        let page = url
            .fragment()
            .into_iter()
            .flat_map(|fragment| fragment.split('&'))
            .find_map(|part| part.strip_prefix("page=")?.parse::<u32>().ok());
        if let Some(page) = page {
            self.go_to = Some(f64::from(page.saturating_sub(1)));
        }
    }

    /// Bytes that are here and bytes there will be, while it is loading.
    pub fn progress(&self) -> (u64, Option<u64>) {
        (self.received.load(Ordering::Relaxed), self.length)
    }

    // ---- What other threads and processes say ----

    /// Takes in what has happened. Says whether anything has changed.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        if let Some(result) = self.body.as_ref().and_then(|body| body.try_recv().ok()) {
            self.body = None;
            changed = true;
            match result {
                Ok(bytes) => {
                    let bytes = Arc::new(bytes);
                    self.bytes = Some(bytes.clone());
                    self.document.open(bytes, String::new());
                }
                Err(reason) => self.stage = Stage::Failed(reason),
            }
        }
        while let Some(event) = self.document.news() {
            changed = true;
            self.take(event);
        }
        if changed {
            self.ask();
        }
        let received = self.received.load(Ordering::Relaxed);
        changed | (std::mem::replace(&mut self.told, received) != received)
    }

    pub fn deadline(&self) -> Option<Instant> {
        self.document.deadline()
    }

    fn take(&mut self, event: Event) {
        match event {
            Event::Opened { sizes, .. } if sizes.is_empty() => {
                self.stage = Stage::Failed("There are no pages in it.".into());
            }
            Event::Opened { sizes, title } => {
                self.pages = Pages::new(sizes);
                self.stage = Stage::Open;
                self.new_title = title.or(self.new_title.take());
                self.is_new = true;
            }
            Event::Refused(refusal) => {
                self.stage = match refusal {
                    Refusal::Locked => Stage::Locked {
                        password: String::new(),
                        was_wrong: matches!(self.stage, Stage::Locked { .. }),
                        take_focus: true,
                    },
                    Refusal::UnknownLock => Stage::Failed(
                        "It is encrypted in a way that Comet Zero does not know.".into(),
                    ),
                    Refusal::Damaged => {
                        Stage::Failed("The file is damaged, or it is not a PDF.".into())
                    }
                };
            }
            Event::Drawn(tile, pixels) => self.arrived.push((tile, pixels)),
            Event::Text(page, text) => self.drawn.entry(page).or_default().text = Some(text),
            Event::Found {
                search,
                next,
                spans,
            } => self.found(search, next, spans),
            Event::Copied(text) => {
                self.copy = None;
                self.copied = Some(text);
            }
            Event::Failed(request) => match request {
                Request::Draw(tile) => self.drawn.entry(tile.page).or_default().failed = true,
                Request::Text { page } => self.drawn.entry(page).or_default().has_no_text = true,
                Request::Find {
                    search, from, most, ..
                } => {
                    let skipped = u32::from(most == 1);
                    self.found(search, from + skipped, Vec::new());
                    if let Some(search) = &mut self.search {
                        search.careful = true;
                    }
                }
                Request::Copy { .. } => self.copy = None,
            },
        }
    }

    pub fn unlock(&mut self, password: String) {
        if let Some(bytes) = self.bytes.clone() {
            self.document.open(bytes, password);
        }
    }

    // ---- What to ask for ----

    fn ask(&mut self) {
        while self.document.room() > 0
            && let Some(request) = self.wish()
        {
            self.document.ask(request);
        }
    }

    /// The most useful thing that nobody is working on yet.
    fn wish(&self) -> Option<Request> {
        if !matches!(self.stage, Stage::Open) || self.is_new {
            return None;
        }
        let asked = |request: &Request| self.document.asked().any(|other| other == request);
        let is_drawing = |page: u32| {
            let mut asked = self.document.asked();
            asked.any(|other| matches!(other, Request::Draw(tile) if tile.page == page))
                || self.arrived.iter().any(|(tile, _)| tile.page == page)
        };
        let visible = self.visible(0.0);
        let settled = self.scaled_at.elapsed() >= SETTLED;
        let missing = |page: &u32| {
            self.drawn
                .get(page)
                .is_none_or(|drawn| drawn.whole.is_none() && !drawn.failed)
                && !is_drawing(*page)
        };
        let draw = |page: u32| Some(Request::Draw(self.whole(page)));
        if let Some(page) = visible.clone().find(missing) {
            return draw(page);
        }
        for page in visible.clone().filter(|page| settled && !is_drawing(*page)) {
            let Some(drawn) = self.drawn.get(&page).filter(|drawn| !drawn.failed) else {
                continue;
            };
            let tile = self.whole(page);
            if drawn.whole.as_ref().is_some_and(|whole| whole.tile != tile) {
                return Some(Request::Draw(tile));
            }
            if let Some(tile) = self.missing_detail(page, drawn) {
                return Some(Request::Draw(tile));
            }
        }
        let without_text = visible.clone().find(|page| {
            self.drawn
                .get(page)
                .is_none_or(|drawn| drawn.text.is_none() && !drawn.has_no_text)
                && !asked(&Request::Text { page: *page })
        });
        if let Some(page) = without_text {
            return Some(Request::Text { page });
        }
        if let Some((from, to)) = self.copy
            && !asked(&Request::Copy { from, to })
        {
            return Some(Request::Copy { from, to });
        }
        if let Some(search) = &self.search
            && (search.next as usize) < self.pages.len()
        {
            let is_running = |other: &Request| matches!(other, Request::Find { search: id, .. } if *id == search.id);
            if !self.document.asked().any(is_running) {
                return Some(Request::Find {
                    search: search.id,
                    query: search.query.clone(),
                    from: search.next,
                    most: if search.careful { 1 } else { u32::MAX },
                });
            }
        }
        self.visible(1.0).find(missing).and_then(draw)
    }

    /// The pages on the screen, or up to `more` screens away from it.
    fn visible(&self, more: f64) -> std::ops::RangeInclusive<u32> {
        let height = f64::from(self.view.y);
        let top = self.scroll[1] - more * height;
        let first = self.pages.at(top, self.scale);
        let last = self.pages.at(top + height * (1.0 + 2.0 * more), self.scale);
        first as u32..=last as u32
    }

    /// The picture that a page needs at the size it has now.
    fn whole(&self, page: u32) -> Tile {
        let size = self.pages.sizes[page as usize] * self.scale * self.density;
        let longest = self.longest_side.min(size.max_elem());
        let mut shrink = longest / size.max_elem();
        if size.x * size.y * shrink * shrink > MOST_WHOLE {
            shrink = (COARSE / (size.x * size.y)).sqrt();
        }
        let side = |length: f32| ((length * shrink).round().max(1.0)) as u32;
        Tile {
            page,
            scale: self.scale * self.density * shrink,
            x: 0,
            y: 0,
            width: side(size.x),
            height: side(size.y),
        }
    }

    /// The part of a coarsely drawn page that can be seen, unless there is a
    /// sharp picture of it already.
    fn missing_detail(&self, page: u32, drawn: &Drawn) -> Option<Tile> {
        let sharp = self.scale * self.density;
        if (self.whole(page).scale - sharp).abs() < sharp * 0.001 {
            return None;
        }
        let place = self.place_of(page as usize);
        let screen = Rect::from_min_size(Pos2::ZERO, self.view);
        let seen = place.intersect(screen);
        if !seen.is_positive() {
            return None;
        }
        let covers = |tile: &Tile| {
            let covered = Rect::from_min_size(
                egui::pos2(tile.x as f32, tile.y as f32),
                Vec2::new(tile.width as f32, tile.height as f32),
            );
            let needed = seen.translate(-place.min.to_vec2()) * self.density;
            (tile.scale - sharp).abs() < sharp * 0.001 && covered.expand(1.5).contains_rect(needed)
        };
        if drawn
            .detail
            .as_ref()
            .is_some_and(|detail| covers(&detail.tile))
        {
            return None;
        }
        // Somewhat more than can be seen, so that scrolling a little needs nothing new.
        let wanted = screen.expand2(self.view * 0.4).intersect(place);
        let wanted = wanted.translate(-place.min.to_vec2()) * self.density;
        let side = |length: f32| length.ceil().clamp(1.0, self.longest_side) as u32;
        let (x, y) = (wanted.left().max(0.0) as u32, wanted.top().max(0.0) as u32);
        let tile = Tile {
            page,
            scale: sharp,
            x,
            y,
            width: side(wanted.width()),
            height: side(wanted.height()),
        };
        // On enormous screens this may be too much, and coarse is all there is.
        tile.is_sound().then_some(tile)
    }

    // ---- Where things are ----

    /// Tells it where it is shown, once per frame, before anything is drawn.
    pub fn lay_out(&mut self, view: Vec2, density: f32, longest_side: usize, zoom: f32) {
        self.view = view;
        self.density = density;
        self.longest_side = (longest_side.min(comet_pdf::LONGEST_SIDE as usize)) as f32;
        if !matches!(self.stage, Stage::Open) {
            return;
        }
        if std::mem::take(&mut self.is_new) && zoom == 1.0 {
            // Wide pages, such as slides, would otherwise be cut off.
            self.fit = self.pages.widest * ACTUAL_SIZE > view.x - 2.0 * GAP as f32;
        }
        let scale = if self.fit {
            let room = (view.x - 2.0 * GAP as f32).max(40.0);
            (room / self.pages.widest).clamp(0.05 * ACTUAL_SIZE, 5.0 * ACTUAL_SIZE)
        } else {
            zoom * ACTUAL_SIZE
        };
        self.set_scale(scale, Vec2::new(view.x / 2.0, 0.0));
        self.clamp_scroll();
        if let Some(position) = self.go_to.take() {
            self.go_to_position(position);
        }
        self.reveal_match();
        self.clamp_scroll();
        // Only what is near stays in memory.
        let near = self.visible(1.5);
        self.drawn.retain(|page, _| near.contains(page));
        self.ask();
    }

    pub fn set_zoom(&mut self, zoom: f32, anchor: Vec2) {
        self.fit = false;
        self.set_scale(zoom * ACTUAL_SIZE, anchor);
    }

    /// Changes the size and keeps what is at `anchor` where it is.
    fn set_scale(&mut self, scale: f32, anchor: Vec2) {
        if (scale - self.scale).abs() < 1e-5 {
            return;
        }
        let (old, new) = (f64::from(self.scale), f64::from(scale));
        let y = self.scroll[1] + f64::from(anchor.y);
        let page = self.pages.at(y, self.scale);
        let below = y - self.pages.top(page, self.scale);
        // The space between pages stays the same at any size.
        let on_page = below.clamp(0.0, f64::from(self.pages.sizes[page].y) * old);
        let below = on_page / old * new + below - on_page;
        let from_middle = (self.scroll[0] + f64::from(anchor.x) - self.width() / 2.0) / old;
        self.scale = scale;
        self.scaled_at = Instant::now();
        self.scroll = [
            self.width() / 2.0 + from_middle * new - f64::from(anchor.x),
            self.pages.top(page, scale) + below - f64::from(anchor.y),
        ];
        self.clamp_scroll();
    }

    /// Whether pages have yet to be drawn again for a new size.
    pub fn is_settling(&self) -> bool {
        self.scaled_at.elapsed() < SETTLED
    }

    /// The size in the way that people and tabs count it: 1 is actual size.
    pub fn zoom(&self) -> f32 {
        self.scale / ACTUAL_SIZE
    }

    fn width(&self) -> f64 {
        let pages = f64::from(self.pages.widest * self.scale) + 2.0 * GAP;
        pages.max(f64::from(self.view.x))
    }

    fn clamp_scroll(&mut self) {
        let most = self.scroll_range();
        for (at, most) in self.scroll.iter_mut().zip(most) {
            *at = at.clamp(0.0, most);
        }
    }

    /// How far it can be scrolled each way.
    pub fn scroll_range(&self) -> [f64; 2] {
        [
            (self.width() - f64::from(self.view.x)).max(0.0),
            (self.pages.height(self.scale) - f64::from(self.view.y)).max(0.0),
        ]
    }

    pub fn scroll(&self) -> [f64; 2] {
        self.scroll
    }

    pub fn scroll_to(&mut self, x: f64, y: f64) {
        self.scroll = [x, y];
        self.clamp_scroll();
    }

    /// Scrolls there bit by bit, as keys do.
    pub fn glide(&mut self, by: Vec2) {
        self.gliding += by;
    }

    /// Goes on gliding. Says whether there is more to come.
    pub fn move_on(&mut self, seconds: f32) -> bool {
        let part = 1.0 - (-18.0 * seconds).exp();
        let by = if self.gliding.length() < 1.0 {
            self.gliding
        } else {
            self.gliding * part
        };
        self.gliding -= by;
        self.scroll_by(by);
        self.gliding != Vec2::ZERO
    }

    pub fn scroll_by(&mut self, by: Vec2) {
        self.scroll_to(
            self.scroll[0] + f64::from(by.x),
            self.scroll[1] + f64::from(by.y),
        );
    }

    /// The page at the top of the screen and how far down it that is, which means
    /// the same at any size.
    pub fn position(&self) -> f64 {
        if self.pages.len() == 0 {
            return self.go_to.unwrap_or_default();
        }
        let page = self.pages.at(self.scroll[1], self.scale);
        let height = f64::from(self.pages.sizes[page].y * self.scale);
        let below = (self.scroll[1] - self.pages.top(page, self.scale)) / height;
        page as f64 + below.clamp(0.0, 0.999)
    }

    pub fn go_to(&mut self, position: f64) {
        self.go_to = Some(position);
    }

    fn go_to_position(&mut self, position: f64) {
        let page = (position.max(0.0) as usize).min(self.pages.len().saturating_sub(1));
        let part = position.max(0.0).fract();
        let mut y = self.pages.top(page, self.scale) - GAP;
        if part > 0.0 {
            y += GAP + part * f64::from(self.pages.sizes[page].y * self.scale);
        }
        self.scroll_to(self.scroll[0], y);
    }

    /// The page that takes up the middle of the screen, counted from one.
    pub fn current_page(&self) -> usize {
        // The last page may be too short to ever get there.
        if self.scroll[1] >= self.scroll_range()[1] - 1.0 && self.scroll[1] > 0.0 {
            return self.pages.len();
        }
        let middle = self.scroll[1] + f64::from(self.view.y) * 0.4;
        self.pages.at(middle, self.scale) + 1
    }

    /// Where a page is on the screen, from the corner of the view. It starts at a
    /// whole pixel, because its picture would be blurred otherwise.
    pub fn place_of(&self, page: usize) -> Rect {
        let size = self.pages.sizes[page] * self.scale;
        let left = (self.width() - f64::from(size.x)) / 2.0 - self.scroll[0];
        let top = self.pages.top(page, self.scale) - self.scroll[1];
        let whole = |at: f64| {
            let density = f64::from(self.density);
            ((at * density).round() / density) as f32
        };
        Rect::from_min_size(egui::pos2(whole(left), whole(top)), size)
    }

    pub fn shown_pages(&self) -> std::ops::RangeInclusive<u32> {
        self.visible(0.0)
    }

    /// Turns pictures that have arrived into textures.
    pub fn upload(&mut self, ctx: &egui::Context) {
        for (tile, pixels) in std::mem::take(&mut self.arrived) {
            let size = [tile.width as usize, tile.height as usize];
            let image = ColorImage::from_rgba_premultiplied(size, &pixels);
            let texture = ctx.load_texture("pdf", image, TextureOptions::LINEAR);
            let page = self.pages.sizes[tile.page as usize] * tile.scale;
            let is_whole = (tile.x, tile.y) == (0, 0)
                && (page.x - tile.width as f32).abs() < 1.0
                && (page.y - tile.height as f32).abs() < 1.0;
            let drawn = self.drawn.entry(tile.page).or_default();
            let picture = Some(Picture { texture, tile });
            if is_whole {
                drawn.whole = picture;
                let sharp = self.scale * self.density;
                drawn.detail.take_if(|detail| detail.tile.scale != sharp);
            } else {
                drawn.detail = picture;
            }
        }
        self.ask();
    }

    pub fn has_drawn(&self) -> bool {
        self.drawn.values().any(|drawn| drawn.whole.is_some())
    }

    pub fn drawn(&self, page: u32) -> Option<&Drawn> {
        self.drawn.get(&page)
    }

    // ---- Selecting ----

    /// A place on the screen in points of the page it is on or closest to.
    fn on_page(&self, at: Pos2) -> Option<(u32, Pos2)> {
        let y = self.scroll[1] + f64::from(at.y);
        let page = self.pages.at(y, self.scale);
        self.pages.sizes.get(page)?;
        let inside = at - self.place_of(page).min;
        Some((page as u32, (inside / self.scale).to_pos2()))
    }

    /// The place in the text that is closest to a point on the screen.
    pub fn text_at(&self, at: Pos2) -> Option<Place> {
        let (page, inside) = self.on_page(at)?;
        let text = self.drawn.get(&page)?.text.as_ref()?;
        Some(Place {
            page,
            glyph: text.nearest(inside.x, inside.y) as u32,
        })
    }

    pub fn is_over_text(&self, at: Pos2) -> bool {
        self.on_page(at).is_some_and(|(page, inside)| {
            let text = self.drawn.get(&page).and_then(|drawn| drawn.text.as_ref());
            text.is_some_and(|text| text.covers(inside.x, inside.y))
        })
    }

    /// Selects the word or the line at a place.
    pub fn select_around(&mut self, at: Place, whole_line: bool) {
        let text = self
            .drawn
            .get(&at.page)
            .and_then(|drawn| drawn.text.as_ref());
        let Some(text) = text else { return };
        let glyph = at.glyph as usize;
        let (start, end) = if whole_line {
            text.line(glyph)
        } else {
            text.word(glyph)
        };
        let place = |glyph: usize| Place {
            page: at.page,
            glyph: glyph as u32,
        };
        self.selection = Some((place(start), place(end)));
    }

    pub fn select_all(&mut self) {
        let end = Place {
            page: self.pages.len().saturating_sub(1) as u32,
            glyph: u32::MAX,
        };
        self.selection = Some((Place::default(), end));
    }

    fn selected(&self) -> Option<(Place, Place)> {
        let (one, other) = self.selection?;
        (one != other).then(|| (one.min(other), one.max(other)))
    }

    /// The text arrives in `copied`. It may take a moment.
    pub fn copy(&mut self) {
        self.copy = self.selected();
        self.ask();
    }

    /// The selected part of a page as boxes in points of that page.
    pub fn selected_boxes(&self, page: u32) -> Vec<[f32; 4]> {
        let text = self.drawn.get(&page).and_then(|drawn| drawn.text.as_ref());
        let (Some((from, to)), Some(text)) = (self.selected(), text) else {
            return Vec::new();
        };
        if !(from.page..=to.page).contains(&page) {
            return Vec::new();
        }
        let start = if page == from.page { from.glyph } else { 0 };
        let end = if page == to.page { to.glyph } else { u32::MAX };
        text.boxes(start as usize, end as usize)
    }

    // ---- Finding ----

    /// Searches, or moves on by `step` matches if it is the same search.
    pub fn find(&mut self, query: &str, step: i32) {
        if query.trim().is_empty() {
            self.search = None;
            self.reveal = None;
            return;
        }
        let from = self.position() as u32;
        match &mut self.search {
            Some(search) if search.query == query => {
                let count = search.spans.len();
                if let Some(current) = &mut search.current
                    && count > 0
                {
                    let next = *current as i64 + i64::from(step);
                    *current = next.rem_euclid(count as i64) as usize;
                    self.reveal = Some(search.spans[*current]);
                }
            }
            last => {
                *last = Some(Search {
                    id: last.as_ref().map_or(0, |last| last.id.wrapping_add(1)),
                    query: query.to_owned(),
                    next: 0,
                    careful: false,
                    spans: Vec::new(),
                    current: None,
                    from,
                });
            }
        }
        self.ask();
    }

    fn found(&mut self, id: u32, next: u32, spans: Vec<Span>) {
        let pages = self.pages.len() as u32;
        let Some(search) = self.search.as_mut().filter(|search| search.id == id) else {
            return;
        };
        search.next = next;
        search.spans.extend(spans);
        if search.current.is_none() {
            let from_here = search
                .spans
                .iter()
                .position(|span| span.page >= search.from);
            let any = (next >= pages && !search.spans.is_empty()).then_some(0);
            search.current = from_here.or(any);
            self.reveal = search.current.map(|current| search.spans[current]);
        }
    }

    /// For the bar that shows how many there are. `None` until that is known.
    pub fn matches(&self) -> Option<Found> {
        let search = self.search.as_ref()?;
        let done = search.next as usize >= self.pages.len();
        (done || search.current.is_some()).then(|| Found {
            count: search.spans.len(),
            current: search.current.map_or(0, |current| current + 1),
        })
    }

    /// Boxes around everything found on a page, and whether each is the current one.
    pub fn match_boxes(&self, page: u32) -> Vec<([f32; 4], bool)> {
        let text = self.drawn.get(&page).and_then(|drawn| drawn.text.as_ref());
        let (Some(search), Some(text)) = (&self.search, text) else {
            return Vec::new();
        };
        let start = search.spans.partition_point(|span| span.page < page);
        let here = search.spans.iter().enumerate().skip(start);
        here.take_while(|(_, span)| span.page == page)
            .flat_map(|(index, span)| {
                let boxes = text.boxes(span.start as usize, span.end as usize);
                boxes
                    .into_iter()
                    .map(move |area| (area, search.current == Some(index)))
            })
            .collect()
    }

    /// Scrolls to what was found, as soon as it is known where on the page it is.
    fn reveal_match(&mut self) {
        let Some(span) = self.reveal else { return };
        let page = span.page as usize;
        if page >= self.pages.len() {
            self.reveal = None;
            return;
        }
        let drawn = self.drawn.get(&span.page);
        let text = drawn.and_then(|drawn| drawn.text.as_ref());
        let Some(text) = text else {
            if drawn.is_some_and(|drawn| drawn.has_no_text) {
                self.reveal = None;
            }
            if !self.shown_pages().contains(&span.page) {
                self.go_to_position(page as f64);
            }
            return;
        };
        let boxes = text.boxes(span.start as usize, span.end as usize);
        self.reveal = None;
        let Some([left, top, right, bottom]) =
            boxes.first().map(|area| area.map(|n| n * self.scale))
        else {
            return;
        };
        let place = self.place_of(page);
        let area = Rect::from_min_max(egui::pos2(left, top), egui::pos2(right, bottom))
            .translate(place.min.to_vec2());
        let comfortable = Rect::from_min_size(Pos2::ZERO, self.view).shrink2(Vec2::new(24.0, 72.0));
        if !comfortable.contains_rect(area) {
            let mut by = area.center() - Pos2::ZERO - self.view / 2.0;
            if (0.0..self.view.x).contains(&area.left()) && area.right() < self.view.x {
                by.x = 0.0;
            }
            self.scroll_by(by);
        }
    }
}

fn start_process() -> Command {
    // If this fails, starting the command does too, and that is dealt with.
    let program = std::env::current_exe().unwrap_or_default();
    let mut command = Command::new(program);
    command.arg(PROCESS);
    command
}

/// Reads everything there is, unless that is too much to show.
fn load(
    body: impl Read,
    length: Option<u64>,
    received: &AtomicU64,
    tell: &dyn Fn(),
) -> Result<Vec<u8>, String> {
    let mut body = body.take(comet_pdf::MOST_BYTES as u64 + 1);
    let mut bytes = Vec::new();
    let mut piece = vec![0; 64 * 1024];
    let mut told = Instant::now();
    let lost = || "The connection was lost before all of it was here.".to_owned();
    loop {
        let count = body.read(&mut piece).map_err(|_| lost())?;
        if count == 0 {
            // The engine takes a connection that closes early for the end.
            let is_short = length.is_some_and(|length| (bytes.len() as u64) < length);
            return if is_short { Err(lost()) } else { Ok(bytes) };
        }
        bytes.extend_from_slice(&piece[..count]);
        if bytes.len() > comet_pdf::MOST_BYTES {
            return Err("It is too large to be shown here.".to_owned());
        }
        received.store(bytes.len() as u64, Ordering::Relaxed);
        if told.elapsed() > Duration::from_millis(100) {
            told = Instant::now();
            tell();
        }
    }
}

/// Whether two addresses differ in no more than what comes after `#`.
pub fn is_same_page(one: &Url, other: &Url) -> bool {
    let page = |url: &Url| url.as_str().len() - url.fragment().map_or(0, |part| part.len() + 1);
    one.as_str()[..page(one)] == other.as_str()[..page(other)]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pages(sizes: &[(f32, f32)]) -> Pages {
        Pages::new(sizes.to_vec())
    }

    #[test]
    fn only_the_part_after_the_hash_may_differ() {
        let same = |one: &str, other: &str| {
            is_same_page(&Url::parse(one).unwrap(), &Url::parse(other).unwrap())
        };
        assert!(same(
            "https://x.example/a.pdf",
            "https://x.example/a.pdf#page=3"
        ));
        assert!(same("https://x.example/a.pdf#", "https://x.example/a.pdf"));
        assert!(!same(
            "https://x.example/a.pdf?b",
            "https://x.example/a.pdf"
        ));
    }

    #[test]
    fn half_a_file_is_not_a_file() {
        let load = |length| load(&b"%PDF"[..], length, &AtomicU64::new(0), &|| {});
        assert_eq!(load(None).unwrap(), b"%PDF");
        assert_eq!(load(Some(4)).unwrap(), b"%PDF");
        assert!(load(Some(5)).unwrap_err().contains("lost"));
    }

    #[test]
    fn finds_the_page_at_a_height() {
        let pages = pages(&[(100.0, 200.0), (300.0, 100.0), (100.0, 50.0)]);
        assert_eq!(pages.widest, 300.0);
        assert_eq!(pages.top(0, 2.0), GAP);
        assert_eq!(pages.top(1, 2.0), 400.0 + 2.0 * GAP);
        assert_eq!(pages.height(2.0), 700.0 + 4.0 * GAP);
        for (y, page) in [(-50.0, 0), (0.0, 0), (420.0, 0), (424.0, 1), (9999.0, 2)] {
            assert_eq!(pages.at(y, 2.0), page, "at {y}");
        }
    }

    #[test]
    fn impossible_sizes_are_made_possible() {
        let pages = pages(&[(f32::NAN, 0.0), (f32::INFINITY, -4.0), (1e30, 200.0)]);
        assert!(
            pages
                .sizes
                .iter()
                .all(|size| size.is_finite() && size.min_elem() > 0.0)
        );
        assert!(pages.height(5.0).is_finite());
    }
}
