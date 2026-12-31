//! Plays one `<video>` or `<audio>`.
//!
//! Three threads share a [`State`]: one takes the file apart, one decodes the
//! sound, and one decodes the pictures, shows each at its time, and decides
//! when things start and stop. The page only leaves wishes in the state.

use std::collections::VecDeque;
use std::ops::Range;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use malloc_size_of::{MallocSizeOf, MallocSizeOfOps};
use servo_base::generic_channel::{self, GenericCallback};
use servo_media::MediaInstanceError;
use servo_media_player::metadata::Metadata;
use servo_media_player::video::{Buffer, VideoFrame, VideoFrameData, VideoFrameRenderer};
use servo_media_player::{PlaybackState, Player, PlayerError, PlayerEvent, SeekLock};
use servo_media_streams::MediaStreamId;
use servo_media_traits::{ClientContextId, MediaInstance};

use crate::clock::Clock;
use crate::ffi::{AudioDecoder, Fault, Frame, Input, Packet, Step, VideoDecoder};
use crate::output::{Output, Voice};
use crate::pieces::{Cursor, Header, Level, Next, Sort, Source};
use crate::store::{Reader, Store};

/// How much to take out of the file before it is needed.
const PACKETS_AHEAD: f64 = 2.0;
const PACKETS_SIZE: usize = 24 << 20;
/// How much sound to decode before it is needed.
const SOUND_AHEAD: f64 = 0.3;
/// How often the page hears where playback is.
const TICK: Duration = Duration::from_millis(40);
/// A frame this late is skipped, unless nothing has moved for a while.
const TOO_LATE: f64 = 0.1;
const MUST_MOVE: Duration = Duration::from_millis(250);
/// When the page has to append before playback can go on: how much is enough.
const ENOUGH: f64 = 0.25;

type Renderer = Arc<Mutex<dyn VideoFrameRenderer>>;

pub struct Shared {
    store: Arc<Store>,
    /// Where the media comes from if the page hands it over in pieces.
    source: Option<Arc<Source>>,
    clock: Arc<Clock>,
    voice: Arc<Voice>,
    events: Arc<Events>,
    renderer: Option<Renderer>,
    state: Mutex<State>,
    wake: Condvar,
}

pub struct Events(Mutex<GenericCallback<PlayerEvent>>);

impl Events {
    fn send(&self, event: PlayerEvent) {
        let callback = self.0.lock().unwrap_or_else(|broken| broken.into_inner());
        // The page may be gone, and then nobody needs to know.
        let _ = callback.send(event);
    }
}

struct State {
    /// Goes up with every change, so that a thread notices one that happened
    /// just before it went to sleep.
    version: u64,
    closed: bool,

    // What the page wishes.
    playing: bool,
    suspended: bool,
    rate: f64,
    volume: f64,
    muted: bool,
    tab_muted: bool,
    track_off: bool,
    jump: Option<f64>,

    // What the file turned out to be.
    ready: bool,
    duration: Option<Duration>,
    /// Only kept for media in pieces.
    level: Level,

    // Everything below starts again with each jump, which begins a new turn.
    turn: u64,
    from: f64,
    video: Queue,
    sound: Queue,
    sound_ready: bool,
    sound_done: bool,
    sound_end: f64,
}

/// A packet, and what describes it if that can change on the way.
struct Queued {
    packet: Packet,
    header: Option<Arc<Header>>,
}

/// Packets on their way to a decoder.
#[derive(Default)]
struct Queue {
    stream: Option<i32>,
    packets: VecDeque<Queued>,
    size: usize,
    seconds: f64,
    ended: bool,
}

impl Queue {
    fn push(&mut self, packet: Packet, header: Option<Arc<Header>>) {
        self.size += packet.size;
        self.seconds += packet.duration;
        self.packets.push_back(Queued { packet, header });
    }

    fn pop(&mut self) -> Option<Queued> {
        let queued = self.packets.pop_front()?;
        self.size -= queued.packet.size;
        self.seconds -= queued.packet.duration;
        Some(queued)
    }

    fn restart(&mut self) {
        *self = Self {
            stream: self.stream,
            ..Self::default()
        };
    }

    fn has_enough(&self) -> bool {
        // Some files do not say how long a packet lasts.
        self.stream.is_none() || self.seconds >= PACKETS_AHEAD || self.packets.len() > 1000
    }
}

impl State {
    fn wants_to_run(&self) -> bool {
        self.playing && !self.suspended && self.rate > 0.0
    }

    fn duration(&self) -> Option<f64> {
        self.duration.map(|duration| duration.as_secs_f64())
    }

    /// Everything starts again from here.
    fn begin_turn(&mut self, from: f64) {
        self.turn += 1;
        self.version += 1;
        self.from = from;
        self.video.restart();
        self.sound.restart();
        self.sound_ready = false;
        self.sound_done = self.sound.stream.is_none();
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(|broken| broken.into_inner())
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.lock();
        let answer = change(&mut state);
        state.version += 1;
        drop(state);
        self.wake.notify_all();
        answer
    }

    /// Sleeps until something changes that was not there at `seen`.
    fn sleep(&self, seen: u64, at_most: Duration) {
        let state = self.lock();
        if state.version == seen && !state.closed {
            let _ = self.wake.wait_timeout(state, at_most);
        }
    }

    fn close(&self) {
        self.change(|state| state.closed = true);
        self.store.close();
        self.voice.set_playing(false);
    }

    fn fail(&self, why: &str) {
        if !self.lock().closed {
            self.events.send(PlayerEvent::Error(why.into()));
        }
    }

    fn update_gain(&self, state: &State) {
        let silent = state.muted || state.tab_muted || state.track_off;
        self.voice.set_gain(if silent { 0.0 } else { state.volume });
    }

    fn show(&self, (width, height, pixels): (usize, usize, Vec<u8>)) {
        let Some(renderer) = &self.renderer else {
            return;
        };
        let picture = Arc::new(Picture(Arc::new(pixels)));
        if let Some(frame) = VideoFrame::new(width as i32, height as i32, picture) {
            renderer
                .lock()
                .unwrap_or_else(|broken| broken.into_inner())
                .render(frame);
            self.events.send(PlayerEvent::VideoFrameUpdated);
        }
    }
}

struct Picture(Arc<Vec<u8>>);

impl Buffer for Picture {
    fn to_vec(&self) -> Option<VideoFrameData> {
        Some(VideoFrameData::Raw(self.0.clone()))
    }
}

impl MallocSizeOf for Picture {
    fn size_of(&self, _: &mut MallocSizeOfOps) -> usize {
        self.0.len()
    }
}

/// Takes the file apart.
fn read(shared: &Arc<Shared>) {
    let reader = Reader {
        store: shared.store.clone(),
        at: 0,
    };
    let Some(mut input) = Input::open(Box::new(reader)) else {
        return shared.fail("this is not a kind of media that can be played");
    };
    let picture = shared.renderer.as_ref().and_then(|_| input.video_stream());
    let video = match picture {
        Some(stream) => match VideoDecoder::new(&input, stream) {
            Some(decoder) => Some((stream, decoder)),
            None => {
                let codec = input.codec(stream);
                return shared.fail(&format!("there is no decoder for {codec} video"));
            }
        },
        None => None,
    };
    let sound = input.audio_stream().and_then(|stream| {
        let decoder = AudioDecoder::new(&input, stream, shared.voice.rate(), Some(2));
        if decoder.is_none() {
            log::warn!("there is no decoder for {} sound", input.codec(stream));
        }
        Some((stream, decoder?))
    });
    if video.is_none() && sound.is_none() {
        return shared.fail("there is nothing in it that can be played");
    }

    let duration = input.duration().map(Duration::from_secs_f64);
    let (width, height) = video.as_ref().map_or((0, 0), |(_, video)| video.size());
    let title = input.title();
    let track = |stream: &i32| input.codec(*stream);
    let metadata = Metadata {
        duration,
        width,
        height,
        format: input.format(),
        is_seekable: true,
        video_tracks: video.iter().map(|(stream, _)| track(stream)).collect(),
        audio_tracks: sound.iter().map(|(stream, _)| track(stream)).collect(),
        is_live: false,
        title,
    };
    shared.change(|state| {
        state.ready = true;
        state.duration = duration;
        state.video.stream = video.as_ref().map(|(stream, _)| *stream);
        state.sound.stream = sound.as_ref().map(|(stream, _)| *stream);
        state.sound_done = sound.is_none();
    });
    shared.events.send(PlayerEvent::MetadataUpdated(metadata));

    if let Some((_, decoder)) = sound {
        spawn("media sound", shared, |shared| hear(&shared, decoder));
    }
    let decoder = video.map(|(_, decoder)| decoder);
    spawn("media pictures", shared, |shared| {
        Pictures::new(&shared, decoder).run();
    });

    loop {
        let mut state = shared.lock();
        if state.closed {
            return;
        }
        if let Some(to) = state.jump.take() {
            shared.store.interrupt(false);
            state.begin_turn(to);
            shared.voice.clear(state.turn);
            shared.clock.set(to);
            drop(state);
            shared.wake.notify_all();
            if input.seek(to) == Err(Fault::Broken) {
                log::warn!("could not jump to {to}");
            }
            continue;
        }
        let full = state.video.size + state.sound.size > PACKETS_SIZE
            || (state.video.has_enough() && state.sound.has_enough());
        if full || state.video.ended {
            let seen = state.version;
            drop(state);
            shared.sleep(seen, Duration::from_secs(60));
            continue;
        }
        let turn = state.turn;
        drop(state);

        let step = input.read();
        shared.change(|state| {
            if state.turn != turn || state.jump.is_some() {
                return;
            }
            match step {
                Ok(Step::Ready(packet)) => {
                    let stream = Some(packet.stream);
                    if state.video.stream == stream {
                        state.video.push(packet, None);
                    } else if state.sound.stream == stream {
                        state.sound.push(packet, None);
                    }
                }
                Err(Fault::Interrupted) => {}
                // What was read before the damage can still be played.
                Ok(Step::Again | Step::End) | Err(Fault::Broken) => {
                    state.video.ended = true;
                    state.sound.ended = true;
                }
            }
        });
    }
}

/// Takes the pieces that the page appends, instead of a file.
fn feed(shared: &Arc<Shared>, source: &Source) {
    let (video, sound) = loop {
        let state = shared.lock();
        if state.closed {
            return;
        }
        let seen = state.version;
        drop(state);
        if let Some(headers) = source.headers() {
            break headers;
        }
        shared.sleep(seen, Duration::from_secs(60));
    };
    let video = video.filter(|_| shared.renderer.is_some());
    let pictures = video.as_ref().and_then(|header| header.video_decoder());
    let hearing = sound
        .as_ref()
        .and_then(|header| header.sound_decoder(shared.voice.rate()));
    if pictures.is_none() && hearing.is_none() {
        return shared.fail("there is nothing in it that can be played");
    }
    let names = |header: &Option<Arc<Header>>, sort| {
        header.iter().map(|header| header.codec(sort)).collect()
    };
    let (width, height) = pictures.as_ref().map_or((0, 0), VideoDecoder::size);
    let (duration, metadata) = shared.change(|state| {
        state.ready = true;
        state.level = Level::Metadata;
        // Any number will do, because the two never share a queue here.
        state.video.stream = pictures.as_ref().map(|_| 0);
        state.sound.stream = hearing.as_ref().map(|_| 1);
        state.sound_done = hearing.is_none();
        let metadata = Metadata {
            duration: state.duration,
            width,
            height,
            format: "pieces".into(),
            is_seekable: true,
            video_tracks: names(&video, Sort::Video),
            audio_tracks: names(&sound, Sort::Sound),
            is_live: false,
            title: None,
        };
        (state.duration, metadata)
    });
    log::debug!("playing pieces that last {duration:?}");
    shared.events.send(PlayerEvent::MetadataUpdated(metadata));
    if let Some(decoder) = hearing {
        spawn("media sound", shared, |shared| hear(&shared, decoder));
    }
    spawn("media pictures", shared, |shared| {
        Pictures::new(&shared, pictures).run();
    });

    let (mut seen_video, mut heard) = (Cursor::new(0.0), Cursor::new(0.0));
    loop {
        // Before the lock: the page may hold the source while it waits for us.
        let ended = source.has_ended();
        let mut state = shared.lock();
        if state.closed {
            return;
        }
        // The page may append more after it said that this was all.
        let reopened = !ended
            && ((state.video.ended && state.video.stream.is_some())
                || (state.sound.ended && state.sound.stream.is_some()));
        let from = state.jump.take().or(reopened.then(|| shared.clock.now()));
        if let Some(from) = from {
            state.begin_turn(from);
            shared.voice.clear(state.turn);
            shared.clock.set(from);
            drop(state);
            shared.wake.notify_all();
            (seen_video, heard) = (Cursor::new(from), Cursor::new(from));
            continue;
        }
        let (turn, seen) = (state.turn, state.version);
        let wants =
            |queue: &Queue| !queue.ended && !queue.has_enough() && queue.size < PACKETS_SIZE;
        let (wants_video, wants_sound) = (wants(&state.video), wants(&state.sound));
        drop(state);

        let mut found = false;
        let mut take = |sort, cursor: &mut Cursor| {
            let next = source.next(sort, cursor);
            // Waking the others for nothing would keep all of them busy.
            if matches!(next, Next::Wait) {
                return;
            }
            found = true;
            shared.change(|state| {
                if state.turn != turn {
                    return;
                }
                let queue = match sort {
                    Sort::Video => &mut state.video,
                    Sort::Sound => &mut state.sound,
                };
                match next {
                    Next::Frame(packet, header) => queue.push(packet, Some(header)),
                    Next::End => queue.ended = true,
                    Next::Wait => {}
                }
            });
        };
        if wants_video {
            take(Sort::Video, &mut seen_video);
        }
        if wants_sound {
            take(Sort::Sound, &mut heard);
        }
        if !found {
            shared.sleep(seen, Duration::from_secs(60));
        }
    }
}

/// Decodes the sound and hands it to the mixer.
fn hear(shared: &Shared, mut decoder: AudioDecoder) {
    let (mut turn, mut from, mut rate) = (0, 0.0, 1.0);
    // Which header the decoder was made for, and what comes after it.
    let mut header = None;
    let mut following: Option<(AudioDecoder, u64, Packet)> = None;
    let mut next: Option<f64> = None;
    let mut finishing = false;
    let mut done = false;
    loop {
        let state = shared.lock();
        if state.closed {
            return;
        }
        if state.turn != turn {
            (turn, from) = (state.turn, state.from);
            decoder.flush();
            following = None;
            next = None;
            finishing = false;
            done = false;
        }
        if state.rate != rate && state.rate > 0.0 {
            rate = state.rate;
            decoder.set_tempo(rate);
        }
        let seen = state.version;
        let playing = state.wants_to_run();
        drop(state);
        if done || shared.voice.queued_seconds() > SOUND_AHEAD {
            // The sound card does not say when it has made room.
            let wait = if done || !playing { 60_000 } else { 60 };
            shared.sleep(seen, Duration::from_millis(wait));
            continue;
        }

        match decoder.receive() {
            Ok(Step::Ready(sound)) => {
                let step = rate / f64::from(shared.voice.rate());
                let mut start = next.or(sound.heard).unwrap_or(from);
                // A gap in the file. Small differences are rounding.
                let rounding = if header.is_some() && rate == 1.0 {
                    0.02
                } else {
                    0.25
                };
                let mut heard_until = from;
                if let Some(heard) = sound.heard
                    && (heard - start).abs() > rounding
                {
                    // Pieces may overlap. Nobody wants to hear that twice.
                    if header.is_some() {
                        heard_until = from.max(start);
                    }
                    start = heard;
                }
                let frames = sound.samples.len() / 2;
                next = Some((start + frames as f64 * step).max(heard_until));
                let early = (((heard_until - start) / step).ceil().max(0.0) as usize).min(frames);
                if early < frames {
                    let start = start + early as f64 * step;
                    let samples = sound.samples[early * 2..].to_vec();
                    shared.voice.push(turn, start, step, samples);
                    shared.change(|state| state.sound_ready |= state.turn == turn);
                }
            }
            Ok(Step::Again) => {
                let mut state = shared.lock();
                if state.turn != turn {
                    continue;
                }
                match state.sound.pop() {
                    Some(queued) => {
                        drop(state);
                        let other = queued
                            .header
                            .filter(|it| header.is_none_or(|header| header != it.id));
                        let made = other
                            .and_then(|it| Some((it.sound_decoder(shared.voice.rate())?, it.id)));
                        match made {
                            // First the last sound of the one before.
                            Some((decoder_after, id)) => {
                                following = Some((decoder_after, id, queued.packet));
                                decoder.send(None);
                            }
                            // Reading out made room, so this always fits.
                            None => {
                                decoder.send(Some(&queued.packet));
                            }
                        }
                        // The first thread may be waiting for room.
                        shared.change(|_| ());
                    }
                    None if state.sound.ended && !finishing => {
                        drop(state);
                        finishing = true;
                        decoder.send(None);
                    }
                    None => {
                        let seen = state.version;
                        drop(state);
                        shared.sleep(seen, Duration::from_secs(1));
                    }
                }
            }
            Ok(Step::End) | Err(_) if following.is_some() => {
                if let Some((after, id, packet)) = following.take() {
                    decoder = after;
                    decoder.set_tempo(rate);
                    decoder.send(Some(&packet));
                    header = Some(id);
                }
            }
            Ok(Step::End) | Err(_) => {
                done = true;
                shared.change(|state| {
                    if state.turn == turn {
                        state.sound_done = true;
                        state.sound_end = next.unwrap_or(from);
                    }
                });
            }
        }
    }
}

/// A decoded picture that waits for its time.
struct Shot {
    pts: f64,
    end: f64,
    picture: (usize, usize, Vec<u8>),
}

/// Decodes and shows the pictures, and runs the show.
struct Pictures<'a> {
    shared: &'a Shared,
    decoder: Option<VideoDecoder>,
    /// Which header the decoder was made for, and what comes after it.
    header: Option<u64>,
    following: Option<(VideoDecoder, u64, Packet)>,
    turn: u64,
    from: f64,
    next: Option<Shot>,
    /// The last picture before the place to start from, in case none follows.
    spare: Option<Shot>,
    /// Where the last picture starts and ends.
    start: f64,
    end: f64,
    shown: bool,
    last_shown: Instant,
    starved: bool,
    finishing: bool,
    done: bool,
    /// Whether there is something to see and hear since the last jump.
    settled: bool,
    ended: bool,
    running: bool,
    /// Whether playback has caught up with what the page has appended.
    waiting: bool,
    /// What the page was told last.
    said_playing: Option<bool>,
    said_position: f64,
    last_tick: Instant,
}

impl<'a> Pictures<'a> {
    fn new(shared: &'a Shared, decoder: Option<VideoDecoder>) -> Self {
        Self {
            done: decoder.is_none(),
            shared,
            decoder,
            header: None,
            following: None,
            turn: 0,
            from: 0.0,
            next: None,
            spare: None,
            start: f64::MIN,
            end: 0.0,
            shown: false,
            last_shown: Instant::now(),
            starved: false,
            finishing: false,
            settled: false,
            ended: false,
            running: false,
            waiting: false,
            said_playing: None,
            said_position: 0.0,
            last_tick: Instant::now(),
        }
    }

    fn restart(&mut self, turn: u64, from: f64) {
        self.turn = turn;
        self.from = from;
        self.following = None;
        self.next = None;
        self.spare = None;
        self.start = f64::MIN;
        self.end = from;
        self.shown = false;
        self.starved = false;
        self.finishing = false;
        self.done = self.decoder.is_none();
        self.settled = false;
        self.ended = false;
        self.waiting = false;
        self.said_position = from;
        if let Some(decoder) = &mut self.decoder {
            decoder.flush();
        }
    }

    fn run(&mut self) {
        loop {
            let state = self.shared.lock();
            if state.closed {
                self.shared.clock.run(false);
                return;
            }
            let (turn, from) = (state.turn, state.from);
            let jumping = state.jump.is_some();
            let seen = state.version;
            let wanted = state.wants_to_run();
            let duration = state.duration();
            let (sound_ready, sound_done) = (state.sound_ready, state.sound_done);
            let sound_end = state.sound_end;
            drop(state);
            if turn != self.turn {
                self.restart(turn, from);
            }

            if self.next.is_none() && !self.done {
                self.decode(duration);
            }
            self.show_what_is_due();

            if !self.settled && !jumping && (self.shown || self.done) && (sound_ready || sound_done)
            {
                self.settled = true;
                self.shared.events.send(if self.turn == 0 {
                    PlayerEvent::StateChanged(PlaybackState::Paused)
                } else {
                    PlayerEvent::SeekDone(self.from)
                });
            }
            if self.settled && self.said_playing != Some(wanted) {
                let first = self.said_playing.replace(wanted).is_none();
                if wanted || !first {
                    let state = if wanted {
                        PlaybackState::Playing
                    } else {
                        PlaybackState::Paused
                    };
                    self.shared.events.send(PlayerEvent::StateChanged(state));
                }
            }

            let silent = sound_done && self.shared.voice.queued_frames() == 0;
            self.shared.clock.set_led(!silent);
            self.follow_the_page(jumping);
            let run = self.settled && wanted && !self.ended && !jumping && !self.waiting;
            // Without sound to wait for, wait for the pictures.
            let hold = self.starved && self.next.is_none() && silent;
            self.shared.clock.run(run && !hold);
            if run != self.running {
                self.running = run;
                self.shared.voice.set_playing(run);
            }
            if run {
                self.tick(duration, silent, sound_end);
            }
            if !self.starved && self.next.is_none() && !self.done {
                continue;
            }
            self.shared.sleep(seen, self.until_next());
        }
    }

    /// Stops where the pieces stop, and says how ready the media is.
    fn follow_the_page(&mut self, jumping: bool) {
        let Some(source) = &self.shared.source else {
            return;
        };
        let ahead = source.ahead(self.shared.clock.now());
        if !self.settled || jumping || self.ended {
            self.waiting = false;
        } else if self.waiting {
            self.waiting = ahead.is_none_or(|ahead| ahead < ENOUGH);
        } else if self.running && ahead.is_none_or(|ahead| ahead <= 0.005) {
            self.waiting = true;
        }
        let mut state = self.shared.lock();
        let level = if !self.settled || jumping {
            Level::Metadata
        } else if self.waiting {
            Level::Current
        } else {
            let now = match ahead {
                Some(ahead) if ahead >= ENOUGH * 2.0 => Level::Enough,
                Some(ahead) if ahead >= ENOUGH => Level::Future,
                _ => Level::Current,
            };
            // It only gets worse when playback really has to wait.
            now.max(state.level)
        };
        let changed = state.level != level;
        state.level = level;
        drop(state);
        if changed {
            // Servo has no word for this. The page asks for the level when it
            // hears that something about it changed.
            let event = PlayerEvent::StateChanged(PlaybackState::Buffering);
            self.shared.events.send(event);
        }
    }

    /// Gets the decoder one step closer to the next picture.
    fn decode(&mut self, duration: Option<f64>) {
        let Some(decoder) = &mut self.decoder else {
            return;
        };
        self.starved = false;
        match decoder.receive() {
            Ok(Step::Ready(frame)) => self.take(&frame, duration),
            Ok(Step::Again) => {
                let mut state = self.shared.lock();
                if state.turn != self.turn {
                    return;
                }
                match state.video.pop() {
                    Some(queued) => {
                        drop(state);
                        let header = self.header;
                        let other = queued
                            .header
                            .filter(|it| header.is_none_or(|header| header != it.id));
                        match other.and_then(|it| Some((it.video_decoder()?, it.id))) {
                            // First the last pictures of the one before.
                            Some((after, id)) => {
                                self.following = Some((after, id, queued.packet));
                                decoder.send(None);
                            }
                            None => {
                                decoder.send(Some(&queued.packet));
                            }
                        }
                        self.shared.wake.notify_all();
                    }
                    None if state.video.ended && !self.finishing => {
                        drop(state);
                        self.finishing = true;
                        decoder.send(None);
                    }
                    None => self.starved = true,
                }
            }
            Ok(Step::End) if self.following.is_some() => {
                if let Some((mut after, id, packet)) = self.following.take() {
                    after.send(Some(&packet));
                    self.decoder = Some(after);
                    self.header = Some(id);
                }
            }
            Ok(Step::End) => {
                self.done = true;
                if !self.shown {
                    self.next = self.spare.take();
                }
            }
            // The next picture may be fine.
            Err(_) => {}
        }
    }

    fn take(&mut self, frame: &Frame, duration: Option<f64>) {
        let Some(decoder) = &mut self.decoder else {
            return;
        };
        let pts = frame.pts.unwrap_or(self.end);
        let end = pts + frame.duration.max(0.001);
        // Pieces may overlap. That stretch was shown already.
        if self.header.is_some() && self.shown && pts <= self.start + 0.001 {
            return;
        }
        let early = !self.shown && end <= self.from;
        if early && duration.is_none_or(|duration| self.from < duration - 0.5) {
            return;
        }
        let late = self.running && self.shared.clock.now() - pts > TOO_LATE;
        if late && self.shown && self.last_shown.elapsed() < MUST_MOVE {
            self.start = pts;
            self.end = end;
            return;
        }
        let Some(picture) = decoder.picture(frame) else {
            return;
        };
        let shot = Shot { pts, end, picture };
        if early {
            self.spare = Some(shot);
        } else {
            self.next = Some(shot);
        }
    }

    fn show_what_is_due(&mut self) {
        let due = |shot: &Shot| {
            !self.shown || (self.running && self.shared.clock.now() >= shot.pts - 0.001)
        };
        if !self.next.as_ref().is_some_and(due) {
            return;
        }
        if let Some(shot) = self.next.take() {
            self.shared.show(shot.picture);
            self.shown = true;
            self.last_shown = Instant::now();
            self.start = shot.pts;
            self.end = shot.end;
        }
    }

    fn tick(&mut self, duration: Option<f64>, silent: bool, sound_end: f64) {
        let now = self.shared.clock.now();
        let end = self.end.max(sound_end);
        if self.done && self.next.is_none() && silent && now >= end - 0.005 {
            self.ended = true;
            self.running = false;
            self.shared.clock.run(false);
            self.shared.voice.set_playing(false);
            // The page takes this for the end only if it is all of it.
            let end = duration.unwrap_or_else(|| {
                let length = Duration::from_secs_f64(end.max(0.0));
                let event = PlayerEvent::DurationChanged(Some(length));
                self.shared.events.send(event);
                length.as_secs_f64()
            });
            self.shared.events.send(PlayerEvent::PositionChanged(end));
            self.shared.events.send(PlayerEvent::EndOfStream);
            return;
        }
        if self.last_tick.elapsed() < TICK {
            return;
        }
        self.last_tick = Instant::now();
        // Allowing for the delay of the sound card can turn the clock back.
        let position = now.min(duration.unwrap_or(f64::MAX));
        if position > self.said_position {
            self.said_position = position;
            self.shared
                .events
                .send(PlayerEvent::PositionChanged(position));
        }
    }

    fn until_next(&self) -> Duration {
        if !self.running {
            return Duration::from_secs(60);
        }
        let tick = TICK.saturating_sub(self.last_tick.elapsed());
        let rate = self.shared.lock().rate.max(0.01);
        let next = self.next.as_ref().map_or(tick, |shot| {
            let left = (shot.pts - self.shared.clock.now()) / rate;
            Duration::from_secs_f64(left.clamp(0.0, 1.0))
        });
        tick.min(next).max(Duration::from_millis(1))
    }
}

fn spawn(name: &str, shared: &Arc<Shared>, work: impl FnOnce(Arc<Shared>) + Send + 'static) {
    let theirs = shared.clone();
    let started = std::thread::Builder::new()
        .name(name.into())
        .spawn(move || work(theirs));
    if let Err(error) = started {
        shared.fail(&format!("could not start a thread: {error}"));
    }
}

/// Asks the page to fetch from another place in the file.
fn ask(events: &Arc<Events>, store: &std::sync::Weak<Store>, at: u64) {
    let Some((lock_channel, answer)) = generic_channel::channel() else {
        return;
    };
    events.send(PlayerEvent::SeekData(at, SeekLock { lock_channel }));
    let store = store.clone();
    // The page blocks until this answers, so it must not wait for anything else.
    let _ = std::thread::Builder::new()
        .name("media request".into())
        .spawn(move || {
            // An error means that the page has thrown the request away.
            if let Ok((started, done)) = answer.recv() {
                if let Some(store) = store.upgrade() {
                    store.fetching_from(at, started);
                }
                let _ = done.send(());
            }
        });
}

pub struct CometPlayer {
    id: usize,
    shared: Arc<Shared>,
}

impl CometPlayer {
    pub fn new(
        page: ClientContextId,
        events: GenericCallback<PlayerEvent>,
        renderer: Option<Renderer>,
        source: Option<Arc<Source>>,
    ) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        let events = Arc::new(Events(Mutex::new(events)));
        let asking = events.clone();
        let store = Arc::new_cyclic(|store: &std::sync::Weak<Store>| {
            let store = store.clone();
            Store::new(Box::new(move |at| ask(&asking, &store, at)))
        });
        let clock = Arc::new(Clock::new());
        let output = Output::get();
        let shared = Arc::new(Shared {
            voice: output.voice(page, output.rate(), Some(clock.clone()), None),
            store,
            source,
            clock,
            events,
            renderer,
            state: Mutex::new(State {
                version: 0,
                closed: false,
                playing: false,
                suspended: false,
                rate: 1.0,
                volume: 1.0,
                muted: false,
                tab_muted: false,
                track_off: false,
                jump: None,
                ready: false,
                duration: None,
                level: Level::Nothing,
                turn: 0,
                from: 0.0,
                video: Queue::default(),
                sound: Queue::default(),
                sound_ready: false,
                sound_done: false,
                sound_end: 0.0,
            }),
            wake: Condvar::new(),
        });
        match shared.source.clone() {
            Some(source) => {
                source.set_player(Arc::downgrade(&shared));
                shared.set_duration(source.duration());
                spawn("media pieces", &shared, move |shared| {
                    feed(&shared, &source)
                });
            }
            None => spawn("media file", &shared, |shared| read(&shared)),
        }
        Self {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            shared,
        }
    }

    pub fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }

    fn set_gain(&self, change: impl FnOnce(&mut State)) {
        self.shared.change(|state| {
            change(state);
            self.shared.update_gain(state);
        });
    }
}

impl Shared {
    pub fn set_tab_muted(&self, muted: bool) {
        self.change(|state| {
            state.tab_muted = muted;
            self.update_gain(state);
        });
    }

    pub fn set_suspended(&self, suspended: bool) {
        self.change(|state| state.suspended = suspended);
    }

    /// The page has appended or removed something.
    pub fn pieces_changed(&self) {
        self.change(|_| ());
    }

    pub fn set_duration(&self, duration: Option<f64>) {
        let duration = duration.and_then(|it| Duration::try_from_secs_f64(it).ok());
        self.change(|state| state.duration = duration);
    }

    pub fn now(&self) -> f64 {
        self.clock.now()
    }

    pub fn level(&self) -> Level {
        self.lock().level
    }
}

impl Drop for CometPlayer {
    fn drop(&mut self) {
        self.shared.close();
    }
}

impl MallocSizeOf for CometPlayer {
    fn size_of(&self, _: &mut MallocSizeOfOps) -> usize {
        0
    }
}

impl MediaInstance for CometPlayer {
    fn get_id(&self) -> usize {
        self.id
    }

    fn mute(&self, muted: bool) -> Result<(), MediaInstanceError> {
        self.shared.set_tab_muted(muted);
        Ok(())
    }

    fn suspend(&self) -> Result<(), MediaInstanceError> {
        self.shared.set_suspended(true);
        Ok(())
    }

    fn resume(&self) -> Result<(), MediaInstanceError> {
        self.shared.set_suspended(false);
        Ok(())
    }
}

impl Player for CometPlayer {
    fn play(&self) -> Result<(), PlayerError> {
        self.shared.store.set_playing(true);
        self.shared.change(|state| state.playing = true);
        Ok(())
    }

    fn pause(&self) -> Result<(), PlayerError> {
        self.shared.change(|state| state.playing = false);
        Ok(())
    }

    fn paused(&self) -> bool {
        !self.shared.lock().playing
    }

    fn can_resume(&self) -> bool {
        true
    }

    fn stop(&self) -> Result<(), PlayerError> {
        self.shared.close();
        Ok(())
    }

    fn seek(&self, time: f64) -> Result<(), PlayerError> {
        self.shared.change(|state| {
            state.jump = Some(time.max(0.0));
            // Before that, a read is part of finding out what the file is.
            if state.ready && self.shared.source.is_none() {
                self.shared.store.interrupt(true);
            }
        });
        Ok(())
    }

    fn seekable(&self) -> Vec<Range<f64>> {
        if let Some(source) = &self.shared.source {
            return source.seekable();
        }
        let state = self.shared.lock();
        let end = state.duration().filter(|_| state.ready);
        end.map(|end| 0.0..end).into_iter().collect()
    }

    fn set_mute(&self, muted: bool) -> Result<(), PlayerError> {
        self.set_gain(|state| state.muted = muted);
        Ok(())
    }

    fn muted(&self) -> bool {
        self.shared.lock().muted
    }

    fn set_volume(&self, volume: f64) -> Result<(), PlayerError> {
        self.set_gain(|state| state.volume = volume);
        Ok(())
    }

    fn volume(&self) -> f64 {
        self.shared.lock().volume
    }

    fn set_input_size(&self, size: u64) -> Result<(), PlayerError> {
        self.shared.store.set_len(size);
        Ok(())
    }

    fn set_seekable(&self, seekable: bool) -> Result<(), PlayerError> {
        self.shared.store.answered(seekable);
        // The page keeps what it receives until it hears this.
        self.shared.events.send(PlayerEvent::NeedData);
        Ok(())
    }

    fn set_download_buffering_enabled(&self, _: bool) -> Result<(), PlayerError> {
        Ok(())
    }

    fn set_playback_rate(&self, rate: f64) -> Result<(), PlayerError> {
        let rate = if rate > 0.0 {
            rate.clamp(0.0625, 16.0)
        } else {
            0.0
        };
        self.shared.change(|state| state.rate = rate);
        self.shared.clock.set_rate(rate);
        Ok(())
    }

    fn playback_rate(&self) -> f64 {
        self.shared.lock().rate
    }

    fn push_data(&self, data: Vec<u8>) -> Result<(), PlayerError> {
        self.shared
            .store
            .push(&data)
            .map_err(|_| PlayerError::EnoughData)
    }

    fn end_of_stream(&self) -> Result<(), PlayerError> {
        self.shared.store.finish();
        Ok(())
    }

    fn buffered(&self) -> Vec<Range<f64>> {
        if let Some(source) = &self.shared.source {
            return source.buffered();
        }
        let Some(duration) = self.shared.lock().duration() else {
            return Vec::new();
        };
        let parts = self.shared.store.buffered();
        parts
            .into_iter()
            .map(|part| part.start * duration..part.end * duration)
            .collect()
    }

    fn set_stream(&self, _: &MediaStreamId, _: bool) -> Result<(), PlayerError> {
        Err(PlayerError::SetStreamFailed)
    }

    fn render_use_gl(&self) -> bool {
        false
    }

    fn set_audio_track(&self, _: i32, enabled: bool) -> Result<(), PlayerError> {
        self.set_gain(|state| state.track_off = !enabled);
        Ok(())
    }

    fn set_video_track(&self, _: i32, _: bool) -> Result<(), PlayerError> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{self, Receiver};

    /// Two seconds at 30 pictures a second, with a beep in each. The top of
    /// each picture spells its number, in 16 squares from the lowest bit up.
    const FILE: &[u8] = include_bytes!("../tests/count.mp4");

    #[derive(Default)]
    struct Screen(Vec<u32>);

    impl VideoFrameRenderer for Screen {
        fn render(&mut self, frame: VideoFrame) {
            let (width, pixels) = (frame.get_width() as usize, frame.get_data());
            let square = width / 16;
            let row = square / 2 * width;
            let number = (0..16).filter(|bit| pixels[(row + bit * square + square / 2) * 4] > 128);
            self.0.push(number.map(|bit| 1 << bit).sum());
        }
    }

    impl MallocSizeOf for Screen {
        fn size_of(&self, _: &mut MallocSizeOfOps) -> usize {
            0
        }
    }

    struct Page {
        player: CometPlayer,
        screen: Arc<Mutex<Screen>>,
        events: Receiver<PlayerEvent>,
    }

    impl Page {
        /// Sends the file as a page would, in pieces and from where it is asked.
        fn open(file: &'static [u8]) -> Self {
            let (tell, events) = mpsc::channel();
            let callback = GenericCallback::new(move |event| {
                let _ = tell.send(event.unwrap());
            });
            let screen = Arc::new(Mutex::new(Screen::default()));
            let page = ClientContextId::build(1, 1);
            let player = CometPlayer::new(page, callback.unwrap(), Some(screen.clone()), None);
            player.set_seekable(true).unwrap();
            player.set_input_size(file.len() as u64).unwrap();
            for piece in file.chunks(1000) {
                player.push_data(piece.to_vec()).unwrap();
            }
            player.end_of_stream().unwrap();
            Self {
                player,
                screen,
                events,
            }
        }

        fn wait(&self, wanted: impl Fn(&PlayerEvent) -> bool) -> PlayerEvent {
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                let left = deadline.saturating_duration_since(Instant::now());
                let event = self.events.recv_timeout(left).expect("an event in time");
                if wanted(&event) {
                    return event;
                }
            }
        }

        fn wait_until_ready(&self) {
            self.wait(|event| matches!(event, PlayerEvent::StateChanged(PlaybackState::Paused)));
        }

        fn shown(&self) -> Vec<u32> {
            std::mem::take(&mut self.screen.lock().unwrap().0)
        }
    }

    #[test]
    fn plays_every_picture_in_order_and_in_time() {
        let page = Page::open(FILE);
        let event = page.wait(|event| matches!(event, PlayerEvent::MetadataUpdated(_)));
        let PlayerEvent::MetadataUpdated(metadata) = event else {
            unreachable!()
        };
        assert_eq!((metadata.width, metadata.height), (640, 360));
        assert_eq!(metadata.video_tracks, ["h264"]);
        assert_eq!(metadata.audio_tracks, ["aac"]);
        page.wait_until_ready();
        assert_eq!(page.shown(), [0], "only the first picture before play");

        let start = Instant::now();
        page.player.play().unwrap();
        page.wait(|event| matches!(event, PlayerEvent::EndOfStream));
        let took = start.elapsed().as_secs_f64();
        assert!((1.8..3.0).contains(&took), "took {took} s");
        let shown = page.shown();
        assert!(shown.is_sorted(), "{shown:?}");
        assert_eq!(shown.last(), Some(&59));
        // A busy computer may skip a few.
        assert!(shown.len() > 40, "showed {} of 59", shown.len());
    }

    #[test]
    fn a_jump_shows_the_picture_at_that_moment() {
        let page = Page::open(FILE);
        page.wait_until_ready();
        for (to, picture) in [(1.5, 45), (0.5, 15), (2.0, 59), (0.0, 0)] {
            page.shown();
            page.player.seek(to).unwrap();
            page.wait(|event| matches!(event, PlayerEvent::SeekDone(at) if *at == to));
            assert_eq!(page.shown(), [picture], "at {to}");
        }
    }

    #[test]
    fn plays_again_after_the_end() {
        let page = Page::open(FILE);
        page.wait_until_ready();
        for _ in 0..2 {
            page.player.seek(1.8).unwrap();
            page.player.play().unwrap();
            page.wait(|event| matches!(event, PlayerEvent::EndOfStream));
            assert_eq!(page.shown().last(), Some(&59));
        }
    }

    #[test]
    fn damaged_files_do_no_harm() {
        let mut damaged = FILE.to_vec();
        for byte in damaged.iter_mut().skip(4000).step_by(97) {
            *byte ^= 0x5a;
        }
        let damaged: &[u8] = damaged.leak();
        for file in [damaged, &FILE[..FILE.len() / 2], &[0; 5000], b"<html>"] {
            let page = Page::open(file);
            let _ = page.player.play();
            page.wait(|event| matches!(event, PlayerEvent::Error(_) | PlayerEvent::EndOfStream));
        }
    }
}
