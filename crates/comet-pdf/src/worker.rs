//! The process that reads the file. It gets the bytes and questions about them
//! on its standard input and answers on its standard output. It needs nothing
//! else, so on Linux it is confined like the processes that run web pages.

use std::collections::HashMap;
use std::io::{self, BufReader};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc::{Receiver, channel};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use hayro::hayro_interpret::{InterpreterCache, InterpreterSettings};
use hayro::hayro_syntax::page::Page;
use hayro::hayro_syntax::{DecryptionError, LoadPdfError, Pdf};
use hayro::kurbo::Affine;
use hayro::vello_cpu::color::palette::css::WHITE;
use hayro::vello_cpu::{Pixmap, RasterizerSettings, RenderContext, Resources, TargetInit};
use hayro::{RenderCache, RenderSettings};

use crate::MOST_BYTES;
use crate::text::{self, PageText, Span};
use crate::wire::{self, Answer, FromWorker, Place, Refusal, Request, Tile, ToWorker};

/// What reading may take up on top of the file itself.
#[cfg(unix)]
const MEMORY: u64 = 3 << 30;
const THREADS: usize = 2;
/// Files can be nested deeply enough to use up an ordinary stack.
const STACK: usize = 64 << 20;
/// Fonts and glyphs of pages long gone are forgotten after this many pictures.
const CACHE_LIFE: u32 = 60;
/// How long one search request may take.
const SEARCH_TIME: Duration = Duration::from_millis(60);
/// Text to keep between searches, in glyphs of 20 bytes.
const MOST_TEXT: usize = 8 << 20;
const MOST_SPANS: usize = 20_000;
const MOST_COPIED: usize = 32 << 20;
const MOST_PAGES: usize = 100_000;

/// Answers questions until there are no more. Call it first thing in a process
/// of its own, and end the process when it returns.
pub fn run() -> io::Result<()> {
    #[cfg(unix)]
    if let Err(error) = limit_memory(MEMORY + MOST_BYTES as u64) {
        eprintln!("comet-zero: the memory for reading a PDF is not limited: {error}");
    }
    // The browser is told what went wrong. The details would only fill its log.
    std::panic::set_hook(Box::new(|_| {}));
    let mut input = BufReader::new(io::stdin().lock());
    let (ToWorker::Open { password }, file) = wire::read(&mut input, MOST_BYTES)? else {
        return Err(io::Error::other("the first message must open a file"));
    };
    // On a thread with a larger stack. The document is used by every thread and
    // is needed until the end, so it is never freed.
    let open = std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            Pdf::new_with_password(file, &password).map(|pdf| &*Box::leak(Box::new(pdf)))
        })?;
    let pdf = match open.join() {
        Ok(Ok(pdf)) if !pdf.pages().is_empty() && pdf.pages().len() <= MOST_PAGES => pdf,
        Ok(Err(LoadPdfError::Decryption(DecryptionError::PasswordProtected))) => {
            return answer(&FromWorker::Refused(Refusal::Locked), &[]);
        }
        Ok(Err(LoadPdfError::Decryption(_))) => {
            return answer(&FromWorker::Refused(Refusal::UnknownLock), &[]);
        }
        _ => return answer(&FromWorker::Refused(Refusal::Damaged), &[]),
    };
    let sizes = pdf.pages().iter().map(size).collect();
    let title = pdf.metadata().title.as_deref().and_then(read_title);
    answer(&FromWorker::Opened { sizes, title }, &[])?;

    let (sender, receiver) = channel();
    let work = Arc::new(Work {
        pdf,
        questions: Mutex::new(receiver),
        texts: Mutex::default(),
    });
    for _ in 0..THREADS {
        let work = work.clone();
        std::thread::Builder::new()
            .stack_size(STACK)
            .spawn(move || work.answer_all())?;
    }
    // This ends when the browser closes its end, which it also does by crashing.
    // The other threads end with the process, whatever they are doing.
    while let Ok((ToWorker::Ask { id, request }, _)) = wire::read(&mut input, 0) {
        if sender.send((id, request)).is_err() {
            break;
        }
    }
    Ok(())
}

/// Caps the address space, so that a small file cannot unpack into all the
/// memory there is. Asking for more then ends this process.
#[cfg(unix)]
fn limit_memory(extra: u64) -> io::Result<()> {
    use rustix::process::{Resource, Rlimit, setrlimit};
    let limit = |bytes| {
        let limit = Rlimit {
            current: Some(bytes),
            maximum: Some(bytes),
        };
        setrlimit(Resource::Data, limit)
    };
    let soft = |bytes| {
        let limit = Rlimit {
            current: Some(bytes),
            maximum: None,
        };
        setrlimit(Resource::Data, limit).is_ok()
    };
    // Linux counts what a program has asked for. macOS counts all of the address
    // space, hundreds of gigabytes of which are the system's, and refuses limits
    // below that. The lowest limit it takes says how much there is.
    let (mut low, mut high) = (0, 1 << 46);
    while high - low > 16 << 20 {
        let middle = (low + high) / 2;
        if soft(middle) {
            high = middle;
        } else {
            low = middle;
        }
    }
    Ok(limit(high + extra)?)
}

fn answer(message: &FromWorker, body: &[u8]) -> io::Result<()> {
    wire::write(&mut io::stdout().lock(), message, body)
}

/// The size of a page in points, whatever nonsense the file says.
fn size(page: &Page<'_>) -> (f32, f32) {
    let (width, height) = page.render_dimensions();
    let sound = |side: f32| side.is_finite() && (1.0..=20_000.0).contains(&side);
    if sound(width) && sound(height) {
        (width, height)
    } else {
        (612.0, 792.0)
    }
}

/// Titles are either UTF-16 or an encoding that is close to Latin-1.
fn read_title(bytes: &[u8]) -> Option<String> {
    let title = match bytes {
        [0xfe, 0xff, rest @ ..] => {
            let (pairs, _) = rest.as_chunks();
            let units: Vec<u16> = pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect();
            String::from_utf16_lossy(&units)
        }
        [0xef, 0xbb, 0xbf, rest @ ..] => String::from_utf8_lossy(rest).into_owned(),
        _ => bytes.iter().map(|byte| char::from(*byte)).collect(),
    };
    let title: String = title
        .chars()
        .filter(|c| !c.is_control())
        .take(300)
        .collect();
    let title = title.trim();
    (!title.is_empty()).then(|| title.to_owned())
}

struct Work {
    pdf: &'static Pdf,
    questions: Mutex<Receiver<(u64, Request)>>,
    texts: Mutex<Texts>,
}

#[derive(Default)]
struct Texts {
    pages: HashMap<u32, Arc<PageText>>,
    glyphs: usize,
}

/// A panic elsewhere leaves nothing half done in what these locks guard.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Work {
    fn answer_all(&self) {
        let mut cache = RenderCache::new();
        let mut used = 0;
        loop {
            let question = lock(&self.questions).recv();
            let Ok((id, request)) = question else { return };
            if used >= CACHE_LIFE {
                cache = RenderCache::new();
                used = 0;
            }
            used += 1;
            let result = catch_unwind(AssertUnwindSafe(|| self.answer(&request, &cache)));
            let (reply, pixels) = match result {
                Ok(Some(reply)) => reply,
                Ok(None) => (Answer::Failed, None),
                Err(_) => {
                    // Whatever broke may have left the cache half written.
                    cache = RenderCache::new();
                    (Answer::Failed, None)
                }
            };
            let body = pixels.as_ref().map_or(&[][..], |p| p.data_as_u8_slice());
            if answer(&FromWorker::Done { id, answer: reply }, body).is_err() {
                // Nobody is listening any more.
                std::process::exit(0);
            }
        }
    }

    fn page(&self, page: u32) -> Option<&'static Page<'static>> {
        self.pdf.pages().get(page as usize)
    }

    fn answer(
        &self,
        request: &Request,
        cache: &RenderCache<'static>,
    ) -> Option<(Answer, Option<Pixmap>)> {
        Some(match request {
            Request::Draw(tile) => (Answer::Drawn, Some(self.draw(tile, cache)?)),
            Request::Text { page } => (Answer::Text((*self.text(*page)?).clone()), None),
            Request::Find {
                query, from, most, ..
            } => (self.find(query, *from, *most), None),
            Request::Copy { from, to } => (Answer::Copied(self.copy(*from, *to)), None),
        })
    }

    fn draw(&self, tile: &Tile, cache: &RenderCache<'static>) -> Option<Pixmap> {
        let page = self.page(tile.page).filter(|_| tile.is_sound())?;
        let (width, height) = (tile.width as u16, tile.height as u16);
        let transform = Affine::translate((-f64::from(tile.x), -f64::from(tile.y)))
            * Affine::scale(f64::from(tile.scale))
            * Affine::new(page.initial_transform(true).as_coeffs());
        let mut context = RenderContext::new(width, height);
        hayro::render_into(
            page,
            cache,
            &InterpreterSettings::default(),
            &RenderSettings::default(),
            &mut context,
            transform,
        );
        context.flush();
        let mut pixels = Pixmap::new(width, height);
        context.render_with(
            &mut pixels,
            &mut Resources::default(),
            RasterizerSettings {
                target_init: TargetInit::Clear(WHITE),
                ..RasterizerSettings::default()
            },
        );
        Some(pixels)
    }

    fn text(&self, number: u32) -> Option<Arc<PageText>> {
        if let Some(text) = lock(&self.texts).pages.get(&number) {
            return Some(text.clone());
        }
        let page = self.page(number)?;
        let text = Arc::new(text::extract(
            page,
            &InterpreterCache::new(),
            &InterpreterSettings::default(),
        ));
        let mut texts = lock(&self.texts);
        if texts.glyphs > MOST_TEXT {
            *texts = Texts::default();
        }
        texts.glyphs += text.glyphs.len();
        texts.pages.insert(number, text.clone());
        Some(text)
    }

    /// The text of a page, or nothing if it cannot be read. One bad page must
    /// not end a search through all of them.
    fn text_or_nothing(&self, page: u32) -> Arc<PageText> {
        catch_unwind(AssertUnwindSafe(|| self.text(page)))
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    fn find(&self, query: &str, from: u32, most: u32) -> Answer {
        let started = Instant::now();
        let mut spans = Vec::new();
        let mut next = from;
        let end = from.saturating_add(most).min(self.pdf.pages().len() as u32);
        while next < end && started.elapsed() < SEARCH_TIME && spans.len() < MOST_SPANS {
            let found = self.text_or_nothing(next).find(query);
            spans.extend(found.into_iter().map(|(start, end)| Span {
                page: next,
                start: start as u32,
                end: end as u32,
            }));
            next += 1;
        }
        Answer::Found { next, spans }
    }

    fn copy(&self, from: Place, to: Place) -> String {
        let mut copied = String::new();
        let last = to.page.min(self.pdf.pages().len() as u32 - 1);
        for page in from.page..=last {
            let text = self.text_or_nothing(page);
            let start = if page == from.page {
                from.glyph as usize
            } else {
                0
            };
            let end = if page == to.page {
                to.glyph as usize
            } else {
                text.glyphs.len()
            };
            if page > from.page && !copied.ends_with('\n') {
                copied.push('\n');
            }
            copied.push_str(&text.string(start, end));
            if copied.len() > MOST_COPIED {
                break;
            }
        }
        copied.truncate(copied.trim_end().len());
        copied
    }
}
