//! The browser's end: starts the process that reads a file, asks it questions
//! and starts it again if a page brings it down.

use std::collections::VecDeque;
use std::io::{self, BufReader, BufWriter};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

use crate::text::{PageText, Span};
use crate::wire::{self, Answer, FromWorker, MOST_PIXELS, Refusal, Request, Tile, ToWorker};

/// How many questions the process gets at a time. It has a thread for each. The
/// rest wait on this side, where they can still be dropped or overtaken.
const AT_ONCE: usize = 2;
/// How long a question may take before the process is stopped. Nobody waits
/// longer for a page.
const PATIENCE: Duration = Duration::from_secs(20);
/// Files are opened in one go, and some are huge.
const OPENING_PATIENCE: Duration = Duration::from_secs(60);

pub enum Event {
    Opened {
        /// The width and height of every page in points.
        sizes: Vec<(f32, f32)>,
        title: Option<String>,
    },
    Refused(Refusal),
    /// Four bytes per pixel. No pixel is transparent.
    Drawn(Tile, Vec<u8>),
    Text(u32, PageText),
    Found {
        search: u32,
        /// The first page that has not been searched yet.
        next: u32,
        spans: Vec<Span>,
    },
    Copied(String),
    Failed(Request),
}

/// An open PDF. Dropping it ends its process.
pub struct Document {
    start: Box<dyn Fn() -> Command>,
    wake: Arc<dyn Fn() + Send + Sync>,
    file: Option<(Arc<Vec<u8>>, String)>,
    worker: Option<Worker>,
    /// Whether the file has been read successfully before.
    opened: bool,
    waiting: Vec<Waiting>,
    /// Questions that were not answered because the process ended. They are
    /// asked one at a time, to find out which of them is to blame.
    again: VecDeque<Request>,
    next_id: u64,
    news: VecDeque<Event>,
}

struct Waiting {
    id: u64,
    request: Request,
    since: Instant,
}

/// The running process. Threads do the reading and writing, because either can
/// take as long as the process likes.
struct Worker {
    child: Child,
    to: Sender<Message>,
    from: Receiver<Option<(FromWorker, Vec<u8>)>>,
    since: Instant,
    ready: bool,
}

enum Message {
    Open(Arc<Vec<u8>>, String),
    Ask(u64, Request),
}

impl Document {
    /// Starts the process, so that it is ready by the time the file is. `start`
    /// makes a command that ends up in [`crate::run`], and `wake` is called
    /// from another thread when [`Self::news`] has something to tell.
    pub fn new(start: impl Fn() -> Command + 'static, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let mut document = Self {
            start: Box::new(start),
            wake,
            file: None,
            worker: None,
            opened: false,
            waiting: Vec::new(),
            again: VecDeque::new(),
            next_id: 0,
            news: VecDeque::new(),
        };
        document.start_worker();
        document
    }

    pub fn open(&mut self, file: Arc<Vec<u8>>, password: String) {
        self.file = Some((file, password));
        // A process that has turned a file down ends right after.
        if self.worker.as_ref().is_none_or(|worker| worker.ready) {
            self.start_worker();
        } else {
            self.send_file();
        }
    }

    fn start_worker(&mut self) {
        self.worker = None;
        match Worker::start((self.start)(), self.wake.clone()) {
            Ok(worker) => self.worker = Some(worker),
            Err(error) => {
                log::error!("could not start the process that reads PDFs: {error}");
                self.news.push_back(Event::Refused(Refusal::Damaged));
            }
        }
        self.send_file();
    }

    fn send_file(&mut self) {
        if let (Some(worker), Some((file, password))) = (&mut self.worker, &self.file) {
            worker.since = Instant::now();
            // If the process is gone, its silence says so.
            let _ = worker
                .to
                .send(Message::Open(file.clone(), password.clone()));
        }
    }

    /// How many more questions can be asked now.
    pub fn room(&self) -> usize {
        let ready = self.worker.as_ref().is_some_and(|worker| worker.ready);
        if ready && self.again.is_empty() {
            AT_ONCE.saturating_sub(self.waiting.len())
        } else {
            0
        }
    }

    /// What has been asked and not been answered.
    pub fn asked(&self) -> impl Iterator<Item = &Request> {
        let waiting = self.waiting.iter().map(|waiting| &waiting.request);
        waiting.chain(&self.again)
    }

    pub fn ask(&mut self, request: Request) {
        let id = self.next_id;
        self.next_id += 1;
        if let Some(worker) = &self.worker {
            let _ = worker.to.send(Message::Ask(id, request.clone()));
        }
        self.waiting.push(Waiting {
            id,
            request,
            since: Instant::now(),
        });
    }

    /// When to look at [`Self::news`] even if nothing calls `wake`.
    pub fn deadline(&self) -> Option<Instant> {
        let worker = self.worker.as_ref()?;
        if !worker.ready {
            return self.file.as_ref().map(|_| worker.since + OPENING_PATIENCE);
        }
        let first = self.waiting.iter().map(|waiting| waiting.since).min()?;
        Some(first + PATIENCE)
    }

    /// Takes the next thing that happened.
    pub fn news(&mut self) -> Option<Event> {
        while self.news.is_empty() {
            let message = self.worker.as_ref()?.from.try_recv();
            match message {
                Ok(Some((message, pixels))) => self.heard(message, pixels),
                Ok(None) => self.lost(),
                Err(_) if self.deadline().is_some_and(|at| at <= Instant::now()) => self.lost(),
                Err(_) => return None,
            }
        }
        self.news.pop_front()
    }

    fn heard(&mut self, message: FromWorker, pixels: Vec<u8>) {
        match message {
            FromWorker::Opened { sizes, title } => {
                if let Some(worker) = &mut self.worker {
                    worker.ready = true;
                }
                if !self.opened {
                    self.opened = true;
                    self.news.push_back(Event::Opened { sizes, title });
                }
                self.ask_again();
            }
            FromWorker::Refused(refusal) => {
                self.worker = None;
                self.news.push_back(Event::Refused(refusal));
            }
            FromWorker::Done { id, answer } => {
                let Some(at) = self.waiting.iter().position(|waiting| waiting.id == id) else {
                    return;
                };
                let request = self.waiting.remove(at).request;
                self.news.push_back(match (answer, request) {
                    (Answer::Drawn, Request::Draw(tile)) if pixels.len() == tile.bytes() => {
                        Event::Drawn(tile, pixels)
                    }
                    (Answer::Text(text), Request::Text { page }) => Event::Text(page, text),
                    (Answer::Found { next, spans }, Request::Find { search, from, .. })
                        if next > from =>
                    {
                        Event::Found {
                            search,
                            next,
                            spans,
                        }
                    }
                    (Answer::Copied(text), Request::Copy { .. }) => Event::Copied(text),
                    (_, request) => Event::Failed(request),
                });
                self.ask_again();
            }
        }
    }

    fn ask_again(&mut self) {
        if self.waiting.is_empty()
            && let Some(request) = self.again.pop_front()
        {
            self.ask(request);
        }
    }

    /// The process has ended, or has been thinking for too long.
    fn lost(&mut self) {
        self.worker = None;
        if !self.opened {
            self.news.push_back(Event::Refused(Refusal::Damaged));
            return;
        }
        let waiting = std::mem::take(&mut self.waiting);
        let is_alone = waiting.len() == 1;
        for Waiting { request, since, .. } in waiting {
            // Each has a thread to itself, so no other question made it late.
            if is_alone || since.elapsed() >= PATIENCE {
                self.news.push_back(Event::Failed(request));
            } else {
                self.again.push_back(request);
            }
        }
        self.start_worker();
    }
}

impl Worker {
    fn start(mut command: Command, wake: Arc<dyn Fn() + Send + Sync>) -> io::Result<Self> {
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let (input, output) = (child.stdin.take(), child.stdout.take());
        let (Some(input), Some(output)) = (input, output) else {
            return Err(io::Error::other("a new process came without pipes"));
        };
        let (to, messages) = channel();
        let (sender, from) = channel();
        // From here on, dropping it stops the process.
        let worker = Self {
            child,
            to,
            from,
            since: Instant::now(),
            ready: false,
        };
        std::thread::Builder::new()
            .name("pdf-questions".into())
            .spawn(move || {
                let mut input = BufWriter::new(input);
                for message in messages {
                    let result = match message {
                        Message::Open(file, password) => {
                            wire::write(&mut input, &ToWorker::Open { password }, &file)
                        }
                        Message::Ask(id, request) => {
                            wire::write(&mut input, &ToWorker::Ask { id, request }, &[])
                        }
                    };
                    if result.is_err() {
                        break;
                    }
                }
            })?;
        std::thread::Builder::new()
            .name("pdf-answers".into())
            .spawn(move || {
                let mut output = BufReader::with_capacity(256 << 10, output);
                loop {
                    let message = wire::read(&mut output, MOST_PIXELS as usize * 4).ok();
                    let is_last = message.is_none();
                    let nobody_cares = sender.send(message).is_err();
                    wake();
                    if is_last || nobody_cares {
                        break;
                    }
                }
            })?;
        Ok(worker)
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // It has nothing to save. An error means that it has ended already.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
