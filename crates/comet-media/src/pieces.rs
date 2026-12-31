//! Media that a page hands over in pieces (Media Source Extensions).
//!
//! A [`Source`] is what a `MediaSource` holds, and a [`Buffer`] is what a
//! `SourceBuffer` holds. Each piece is taken apart as soon as it arrives. The
//! coded frames stay here, in groups that each start with a frame that needs no
//! other, so that a page can append in any order, replace a stretch with one of
//! another quality, and throw stretches away. The player asks for the next frame
//! whenever it wants one.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak};

use crate::ffi::{AudioDecoder, Input, Packet, Step, VideoDecoder};
use crate::kinds;
use crate::player::Shared;
use crate::split::{Piece, Splitter};

/// Times that differ by less are the same, but for rounding.
const SAME: f64 = 0.001;
/// How much one buffer may hold. The same as in Chrome.
const VIDEO_ROOM: usize = 150 << 20;
const SOUND_ROOM: usize = 12 << 20;
/// How much to keep behind the place that is playing when room is needed.
const KEEP_BEHIND: f64 = 5.0;
/// Media that starts a little late still plays from the start.
const LATE_START: f64 = 1.0;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn new_id() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Whether a page may hand over this kind of media in pieces.
pub fn supports(kind: &str) -> bool {
    kinds::plays_in_pieces(kind)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sort {
    Video,
    Sound,
}

/// How ready the media is to play, in the terms of `readyState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Nothing,
    Metadata,
    Current,
    Future,
    Enough,
}

/// Describes the coded frames that come after it.
pub struct Header {
    pub id: u64,
    bytes: Vec<u8>,
    input: Mutex<Input>,
    video: Option<i32>,
    sound: Option<i32>,
}

impl Header {
    pub fn video_decoder(&self) -> Option<VideoDecoder> {
        VideoDecoder::new(&lock(&self.input), self.video?)
    }

    pub fn sound_decoder(&self, rate: u32) -> Option<AudioDecoder> {
        AudioDecoder::new(&lock(&self.input), self.sound?, rate, Some(2))
    }

    pub fn codec(&self, sort: Sort) -> String {
        let stream = match sort {
            Sort::Video => self.video,
            Sort::Sound => self.sound,
        };
        stream.map_or_else(String::new, |stream| lock(&self.input).codec(stream))
    }
}

/// What describes the video, and what describes the sound.
type Headers = (Option<Arc<Header>>, Option<Arc<Header>>);

struct Coded {
    pts: f64,
    end: f64,
    header: Arc<Header>,
    packet: Packet,
}

/// Frames in the order of decoding. Only the first needs no other.
struct Group {
    id: u64,
    start: f64,
    end: f64,
    frames: Vec<Coded>,
}

#[derive(Default)]
struct Track {
    /// In the order of time.
    groups: Vec<Group>,
    size: usize,
    /// How long the longest frame lasts.
    longest: f64,
    /// What there is, as the page sees it.
    ranges: Vec<Range<f64>>,

    // Where appending has got to. A new stretch forgets all of it.
    current: Option<(u64, f64)>,
    last_dts: Option<f64>,
    highest_end: Option<f64>,
    needs_key: bool,
}

impl Track {
    fn new() -> Self {
        Self {
            needs_key: true,
            ..Self::default()
        }
    }

    /// A hole that is no larger than this does not stop playback.
    fn gap(&self) -> f64 {
        (self.longest * 2.0).clamp(0.05, 0.25)
    }

    fn find(&self, (id, start): (u64, f64)) -> Option<usize> {
        let from = self.groups.partition_point(|group| group.start < start);
        (from..self.groups.len())
            .take_while(|at| self.groups[*at].start <= start)
            .find(|at| self.groups[*at].id == id)
    }

    fn begin_stretch(&mut self) {
        self.current = None;
        self.last_dts = None;
        self.highest_end = None;
        self.needs_key = true;
    }

    /// Takes out the frames that start in `times`, and those that need them.
    fn take_out(&mut self, times: Range<f64>, except: Option<u64>) {
        let mut at = self.groups.partition_point(|group| group.start < times.end);
        while at > 0 {
            at -= 1;
            let group = &mut self.groups[at];
            if group.end <= times.start {
                break;
            }
            if Some(group.id) == except {
                continue;
            }
            let first = group.frames.iter().position(|it| times.contains(&it.pts));
            let Some(first) = first else {
                continue;
            };
            for gone in group.frames.drain(first..) {
                self.size -= gone.packet.size;
            }
            if group.frames.is_empty() {
                self.groups.remove(at);
            } else {
                group.end = group
                    .frames
                    .iter()
                    .fold(f64::MIN, |end, it| end.max(it.end));
            }
        }
    }

    fn push(&mut self, frame: Coded, key: bool) {
        self.size += frame.packet.size;
        self.longest = self.longest.max((frame.end - frame.pts).min(1.0));
        if !key && let Some(at) = self.current.and_then(|current| self.find(current)) {
            let group = &mut self.groups[at];
            group.end = group.end.max(frame.end);
            group.frames.push(frame);
            return;
        }
        let group = Group {
            id: new_id(),
            start: frame.pts,
            end: frame.end,
            frames: vec![frame],
        };
        self.current = Some((group.id, group.start));
        let at = self.groups.partition_point(|it| it.start < group.start);
        self.groups.insert(at, group);
    }

    fn measure(&mut self) {
        let gap = self.gap();
        self.ranges.clear();
        for group in &self.groups {
            match self.ranges.last_mut() {
                Some(last) if group.start <= last.end + gap => last.end = last.end.max(group.end),
                _ => self.ranges.push(group.start..group.end),
            }
        }
    }

    fn end(&self) -> Option<f64> {
        self.ranges.last().map(|range| range.end)
    }

    /// The next frame to decode.
    fn next(&self, cursor: &mut Cursor, ended: bool) -> Next {
        if let Some((current, index)) = cursor.at
            && let Some(at) = self.find(current)
            && let Some(frame) = self.groups[at].frames.get(index)
        {
            cursor.at = Some((current, index + 1));
            return self.give(cursor, frame);
        }
        // The group is over, or something replaced the rest of it. More may be
        // appended to it, so the cursor stays there until another follows. If all
        // of it is gone, what took its place may start at the same time.
        let after = cursor
            .at
            .filter(|(current, _)| self.find(*current).is_some())
            .map(|((_, start), _)| start);
        let gap = if cursor.at.is_none() && cursor.from < LATE_START {
            LATE_START
        } else {
            self.gap()
        };
        let wanted = |group: &&Group| {
            group.end > cursor.from + SAME && after.is_none_or(|after| group.start > after)
        };
        // Groups overlap by a few frames at most, so look a little further back.
        let first = self
            .groups
            .partition_point(|group| group.start <= cursor.from + SAME)
            .saturating_sub(2);
        let mut next = self.groups[first..].iter().find(wanted);
        if ended && next.is_none() && cursor.at.is_none() {
            // Someone wants to see the end.
            next = self.groups.last();
        }
        match next.filter(|group| group.start <= cursor.from + gap) {
            Some(group) => {
                let Some(frame) = group.frames.first() else {
                    return Next::Wait;
                };
                cursor.at = Some(((group.id, group.start), 1));
                self.give(cursor, frame)
            }
            None if ended && next.is_none() => Next::End,
            None => Next::Wait,
        }
    }

    fn give(&self, cursor: &mut Cursor, frame: &Coded) -> Next {
        cursor.from = cursor.from.max(frame.end);
        match frame.packet.share() {
            Some(packet) => Next::Frame(packet, frame.header.clone()),
            None => Next::Wait,
        }
    }
}

/// How far the player has got in a track.
pub struct Cursor {
    /// The first moment that it does not have yet.
    from: f64,
    at: Option<((u64, f64), usize)>,
}

impl Cursor {
    pub fn new(from: f64) -> Self {
        Self { from, at: None }
    }
}

pub enum Next {
    Frame(Packet, Arc<Header>),
    /// It has not been appended yet.
    Wait,
    End,
}

/// How a page wants its next piece to be placed.
#[derive(Clone, Copy, Debug)]
pub struct Placing {
    /// `timestampOffset`
    pub offset: f64,
    /// Whether to put pieces one after the other, whatever time they say.
    pub in_sequence: bool,
    /// `appendWindowStart` and `appendWindowEnd`
    pub window: (f64, f64),
}

/// What appending did.
#[derive(Clone, Copy, Debug, Default)]
pub struct Appended {
    pub offset: f64,
    /// Whether the first header has arrived, and how long it says that the
    /// media is.
    pub first_header: Option<Option<f64>>,
    /// The end of what was appended last.
    pub end: f64,
}

/// The coded frames of one `SourceBuffer`.
pub struct Buffer {
    id: u64,
    inside: Mutex<Inside>,
}

struct Inside {
    splitter: Splitter,
    header: Option<Arc<Header>>,
    video: Option<Track>,
    sound: Option<Track>,
    /// Where the next stretch has to start, if the page says so.
    group_start: Option<f64>,
    group_end: f64,
}

fn is_webm(kind: &str) -> bool {
    kind.to_ascii_lowercase().contains("/webm")
}

impl Inside {
    fn tracks(&mut self) -> impl Iterator<Item = &mut Track> {
        self.video.iter_mut().chain(&mut self.sound)
    }

    fn size(&self) -> usize {
        let size = |track: &Option<Track>| track.as_ref().map_or(0, |track| track.size);
        size(&self.video) + size(&self.sound)
    }

    fn begin_header(&mut self, header: Vec<u8>, opens: Vec<u8>) -> Result<bool, &'static str> {
        self.tracks().for_each(Track::begin_stretch);
        // Pages repeat the header all the time.
        if self.header.as_ref().is_some_and(|it| it.bytes == header) {
            return Ok(false);
        }
        let input = Input::open_piece(opens).ok_or("the header is damaged")?;
        let (video, sound) = (input.video_stream(), input.audio_stream());
        if video.is_none() && sound.is_none() {
            return Err("there is no video or sound in it");
        }
        let first = self.header.is_none();
        if first {
            self.video = video.map(|_| Track::new());
            self.sound = sound.map(|_| Track::new());
        } else if self.video.is_some() != video.is_some() || self.sound.is_some() != sound.is_some()
        {
            return Err("it has other tracks than before");
        }
        let header = Header {
            id: new_id(),
            bytes: header,
            input: Mutex::new(input),
            video,
            sound,
        };
        if (video.is_some() && header.video_decoder().is_none())
            || (sound.is_some() && header.sound_decoder(48_000).is_none())
        {
            return Err("there is no decoder for it");
        }
        self.header = Some(Arc::new(header));
        Ok(first)
    }

    fn take_media(&mut self, media: &[u8], placing: &mut Placing) -> Result<(), &'static str> {
        let header = self.header.clone().ok_or("media before any header")?;
        let input = Input::open_piece([&header.bytes, media].concat());
        let mut input = input.ok_or("the media is damaged")?;
        let mut packets = Vec::new();
        // What comes before the damage is still good.
        while let Ok(Step::Ready(packet)) = input.read() {
            let stream = Some(packet.stream);
            if packet.pts.is_some() && (stream == header.video || stream == header.sound) {
                packets.push(packet);
            }
        }
        self.guess_durations(&mut packets, &header);
        for packet in packets {
            self.place(packet, &input, &header, placing);
        }
        Ok(())
    }

    /// WebM seldom says how long a frame lasts.
    fn guess_durations(&mut self, packets: &mut [Packet], header: &Header) {
        for (stream, track) in [(header.video, &self.video), (header.sound, &self.sound)] {
            let mut last = track.as_ref().map_or(0.0, |track| track.longest);
            let mut next: Option<f64> = None;
            let own = packets
                .iter_mut()
                .rev()
                .filter(|it| Some(it.stream) == stream);
            let mut unknown = Vec::new();
            for packet in own {
                let Some(pts) = packet.pts else {
                    continue;
                };
                if packet.duration > 0.0 {
                    last = packet.duration;
                } else if let Some(length) = next.map(|next| next - pts).filter(|it| *it > 0.0) {
                    packet.duration = length;
                    last = length;
                } else {
                    unknown.push(packet);
                }
                next = Some(pts);
            }
            // The last one of a piece is probably like the others.
            for packet in unknown {
                packet.duration = if last > 0.0 { last.min(0.1) } else { 0.04 };
            }
        }
    }

    /// Puts one frame in its place, by the steps of the standard.
    /// <https://w3c.github.io/media-source/#sourcebuffer-coded-frame-processing>
    fn place(
        &mut self,
        mut packet: Packet,
        input: &Input,
        header: &Arc<Header>,
        placing: &mut Placing,
    ) {
        let is_video = Some(packet.stream) == header.video;
        // Some files forget to say this about sound.
        let key = packet.key || !is_video;
        let (Some(raw), length) = (packet.pts, packet.duration) else {
            return;
        };
        let raw_dts = packet.dts.unwrap_or(raw);
        let (mut pts, mut dts);
        loop {
            if placing.in_sequence
                && let Some(start) = self.group_start.take()
            {
                placing.offset = start - raw;
                self.group_end = start;
                self.tracks().for_each(|track| track.needs_key = true);
            }
            pts = raw + placing.offset;
            dts = raw_dts + placing.offset;
            let track = if is_video { &self.video } else { &self.sound };
            let Some(track) = track else {
                return;
            };
            let jumped = track.last_dts.is_some_and(|last| {
                dts < last - SAME || dts - last > (track.longest * 2.0).max(0.25)
            });
            if !jumped {
                break;
            }
            if placing.in_sequence {
                self.group_start = Some(self.group_end);
            } else {
                self.group_end = pts;
            }
            self.tracks().for_each(Track::begin_stretch);
        }
        let end = pts + length;
        let track = if is_video {
            &mut self.video
        } else {
            &mut self.sound
        };
        let Some(track) = track else {
            return;
        };
        // Rounding must not cost the first frame.
        if pts < placing.window.0 - SAME || end > placing.window.1 + SAME {
            track.needs_key = true;
            return;
        }
        if track.needs_key && !key {
            return;
        }
        track.needs_key = false;
        let from = match track.highest_end {
            None => Some(pts),
            Some(highest) if highest <= pts + SAME => Some(highest.min(pts)),
            Some(_) => None,
        };
        if let Some(from) = from {
            let current = track.current.map(|(id, _)| id).filter(|_| !key);
            track.take_out(from - SAME..end - SAME, current);
        }
        if placing.offset != 0.0 {
            packet.shift(input, placing.offset);
        }
        let frame = Coded {
            pts,
            end,
            header: header.clone(),
            packet,
        };
        track.push(frame, key);
        track.last_dts = Some(dts);
        track.highest_end = Some(track.highest_end.map_or(end, |highest| highest.max(end)));
        self.group_end = self.group_end.max(end);
    }

    fn ranges(&self, ended: bool) -> Vec<Range<f64>> {
        let tracks: Vec<_> = self.video.iter().chain(&self.sound).collect();
        common(tracks.iter().map(|track| track.ranges.clone()), ended)
    }
}

/// The times that are in all of these. At the end of the media, one may stop
/// before another.
fn common(all: impl Iterator<Item = Vec<Range<f64>>>, ended: bool) -> Vec<Range<f64>> {
    let mut all: Vec<_> = all.collect();
    let end = all
        .iter()
        .filter_map(|ranges| ranges.last())
        .fold(0.0, |end: f64, it| end.max(it.end));
    if ended {
        for last in all.iter_mut().filter_map(|ranges| ranges.last_mut()) {
            last.end = end;
        }
    }
    let both = |some: Vec<Range<f64>>, others: Vec<Range<f64>>| {
        let mut both = Vec::new();
        let (mut some, mut others) = (some.into_iter().peekable(), others.into_iter().peekable());
        while let (Some(one), Some(other)) = (some.peek(), others.peek()) {
            let shared = one.start.max(other.start)..one.end.min(other.end);
            let first_ends = one.end < other.end;
            if shared.start < shared.end {
                both.push(shared);
            }
            if first_ends {
                some.next();
            } else {
                others.next();
            }
        }
        both
    };
    all.into_iter().reduce(both).unwrap_or_default()
}

impl Buffer {
    fn new(kind: &str) -> Self {
        Self {
            id: new_id(),
            inside: Mutex::new(Inside {
                splitter: Splitter::new(is_webm(kind)),
                header: None,
                video: None,
                sound: None,
                group_start: None,
                group_end: 0.0,
            }),
        }
    }

    fn append(&self, bytes: &[u8], mut placing: Placing) -> Result<Appended, &'static str> {
        let mut inside = lock(&self.inside);
        let mut first_header = None;
        inside.splitter.push(bytes);
        let result = loop {
            let piece = match inside.splitter.next() {
                Ok(Some(piece)) => piece,
                Ok(None) => break Ok(()),
                Err(_) => break Err("this is not a stream of the promised kind"),
            };
            let result = match piece {
                Piece::Header {
                    header,
                    opens,
                    duration,
                } => inside.begin_header(header, opens).map(|first| {
                    if first {
                        first_header = Some(duration);
                    }
                }),
                Piece::Media(media) => inside.take_media(&media, &mut placing),
            };
            if result.is_err() {
                break result;
            }
        };
        inside.tracks().for_each(Track::measure);
        result.map(|()| Appended {
            offset: placing.offset,
            first_header,
            end: inside.group_end,
        })
    }

    /// Forgets an unfinished piece.
    pub fn reset(&self) {
        let mut inside = lock(&self.inside);
        let webm = inside.splitter.is_webm();
        inside.splitter = Splitter::new(webm);
        inside.tracks().for_each(Track::begin_stretch);
    }

    pub fn change_kind(&self, kind: &str) {
        self.reset();
        lock(&self.inside).splitter = Splitter::new(is_webm(kind));
    }

    /// In a sequence, the next stretch starts here.
    pub fn start_next_at(&self, time: Option<f64>) {
        let mut inside = lock(&self.inside);
        inside.group_start = Some(time.unwrap_or(inside.group_end));
    }

    pub fn ranges(&self, ended: bool) -> Vec<Range<f64>> {
        lock(&self.inside).ranges(ended)
    }

    fn end(&self) -> Option<f64> {
        let inside = lock(&self.inside);
        let ends = inside
            .video
            .iter()
            .chain(&inside.sound)
            .filter_map(Track::end);
        ends.reduce(f64::max)
    }

    /// Makes room for this many bytes. If that fails, says how many fit in all.
    fn make_room(&self, wanted: usize, now: f64) -> Result<(), usize> {
        let mut inside = lock(&self.inside);
        let room = if inside.sound.is_some() && inside.video.is_none() {
            SOUND_ROOM
        } else {
            VIDEO_ROOM
        };
        let mut size = inside.size();
        if size + wanted <= room {
            return Ok(());
        }
        for track in inside.tracks() {
            let old = track
                .groups
                .iter()
                .take_while(|group| group.end < now - KEEP_BEHIND);
            let mut count = 0;
            for group in old {
                if size + wanted <= room {
                    break;
                }
                let freed = group.frames.iter().map(|it| it.packet.size).sum::<usize>();
                size -= freed;
                track.size -= freed;
                count += 1;
            }
            track.groups.drain(..count);
            track.measure();
        }
        if size + wanted <= room {
            Ok(())
        } else {
            Err(room)
        }
    }

    fn remove(&self, start: f64, end: f64) {
        for track in lock(&self.inside).tracks() {
            // What starts later still needs nothing from before.
            let next = track
                .groups
                .iter()
                .map(|group| group.start)
                .find(|it| *it >= end);
            let end = next.unwrap_or(f64::INFINITY);
            track.take_out(start - SAME..end - SAME, None);
            track.begin_stretch();
            track.measure();
        }
    }

    fn header(&self, sort: Sort) -> Option<Arc<Header>> {
        let inside = lock(&self.inside);
        let has = match sort {
            Sort::Video => inside.video.is_some(),
            Sort::Sound => inside.sound.is_some(),
        };
        inside.header.clone().filter(|_| has)
    }
}

/// The media of one `MediaSource`.
pub struct Source {
    inside: Mutex<SourceInside>,
}

#[derive(Default)]
struct SourceInside {
    buffers: Vec<Arc<Buffer>>,
    ended: bool,
    duration: Option<f64>,
    /// What the page says can be reached in a broadcast.
    live: Option<Range<f64>>,
    player: Weak<Shared>,
}

thread_local! {
    static NEXT_TO_PLAY: RefCell<Option<Arc<Source>>> = const { RefCell::new(None) };
}

/// What the player that is being made has to play, unless it is a file.
pub(crate) fn next_to_play() -> Option<Arc<Source>> {
    NEXT_TO_PLAY.take()
}

impl Source {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            inside: Mutex::default(),
        })
    }

    /// The next player that this thread makes plays this. Servo's way of making
    /// a player has no place to say so.
    pub fn play_next(self: &Arc<Self>) {
        NEXT_TO_PLAY.set(Some(self.clone()));
    }

    pub(crate) fn set_player(&self, player: Weak<Shared>) {
        lock(&self.inside).player = player;
    }

    fn player(&self) -> Option<Arc<Shared>> {
        lock(&self.inside).player.upgrade()
    }

    /// Tells the player to look again.
    fn changed(&self) {
        if let Some(player) = self.player() {
            player.pieces_changed();
        }
    }

    pub fn add(&self, kind: &str) -> Arc<Buffer> {
        let buffer = Arc::new(Buffer::new(kind));
        lock(&self.inside).buffers.push(buffer.clone());
        buffer
    }

    pub fn drop_buffer(&self, buffer: &Buffer) {
        lock(&self.inside).buffers.retain(|it| it.id != buffer.id);
        self.changed();
    }

    /// If it does not fit, the answer is how many bytes do.
    pub fn make_room(&self, buffer: &Buffer, wanted: usize) -> Result<(), usize> {
        buffer.make_room(wanted, self.player().map_or(0.0, |player| player.now()))
    }

    pub fn append(
        &self,
        buffer: &Buffer,
        bytes: &[u8],
        placing: Placing,
    ) -> Result<Appended, &'static str> {
        let result = buffer.append(bytes, placing);
        self.changed();
        result
    }

    pub fn remove(&self, buffer: &Buffer, start: f64, end: f64) {
        buffer.remove(start, end);
        self.changed();
    }

    pub fn set_ended(&self, ended: bool) {
        lock(&self.inside).ended = ended;
        self.changed();
    }

    /// `None` for a broadcast that goes on.
    pub fn set_duration(&self, duration: Option<f64>) {
        lock(&self.inside).duration = duration;
        if let Some(player) = self.player() {
            player.set_duration(duration);
        }
    }

    pub(crate) fn duration(&self) -> Option<f64> {
        lock(&self.inside).duration
    }

    pub fn set_live(&self, live: Option<Range<f64>>) {
        lock(&self.inside).live = live;
    }

    pub fn level(&self) -> Level {
        self.player()
            .map_or(Level::Nothing, |player| player.level())
    }

    pub fn end(&self) -> Option<f64> {
        self.buffers()
            .iter()
            .filter_map(|buffer| buffer.end())
            .reduce(f64::max)
    }

    fn buffers(&self) -> Vec<Arc<Buffer>> {
        lock(&self.inside).buffers.clone()
    }

    pub(crate) fn has_ended(&self) -> bool {
        lock(&self.inside).ended
    }

    pub fn buffered(&self) -> Vec<Range<f64>> {
        let ended = self.has_ended();
        common(
            self.buffers().iter().map(|buffer| buffer.ranges(ended)),
            ended,
        )
    }

    pub(crate) fn seekable(&self) -> Vec<Range<f64>> {
        let (duration, live) = {
            let inside = lock(&self.inside);
            (inside.duration, inside.live.clone())
        };
        let range = match (duration, live) {
            (Some(duration), _) => 0.0..duration,
            (None, live) => {
                let live = live.unwrap_or(0.0..0.0);
                0.0f64.max(if live.end > 0.0 { live.start } else { 0.0 })
                    ..live.end.max(self.end().unwrap_or(0.0))
            }
        };
        (range.start < range.end)
            .then_some(range)
            .into_iter()
            .collect()
    }

    /// How long playback can go on from `now`, or `None` if it cannot.
    pub(crate) fn ahead(&self, now: f64) -> Option<f64> {
        let ranges = self.buffered();
        let ended = self.has_ended();
        let gap = if now < LATE_START { LATE_START } else { 0.05 };
        // The clock may pass the end a little before the last sound is heard.
        if ended && ranges.last().is_some_and(|last| last.start - gap <= now) {
            return Some(f64::INFINITY);
        }
        let at = ranges
            .iter()
            .position(|range| range.start - gap <= now && now <= range.end + SAME)?;
        Some((ranges[at].end - now).max(0.0))
    }

    /// The headers of the video and the sound, once every buffer has its own.
    pub(crate) fn headers(&self) -> Option<Headers> {
        let buffers = self.buffers();
        let ready = |buffer: &Arc<Buffer>| lock(&buffer.inside).header.is_some();
        if buffers.is_empty() || !buffers.iter().all(ready) {
            return None;
        }
        let first = |sort| buffers.iter().find_map(|buffer| buffer.header(sort));
        Some((first(Sort::Video), first(Sort::Sound)))
    }

    pub(crate) fn next(&self, sort: Sort, cursor: &mut Cursor) -> Next {
        let ended = self.has_ended();
        for buffer in self.buffers() {
            let inside = lock(&buffer.inside);
            let track = match sort {
                Sort::Video => &inside.video,
                Sort::Sound => &inside.sound,
            };
            if let Some(track) = track {
                return track.next(cursor, ended);
            }
        }
        // The page took it away.
        Next::End
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIND: &str = "video/webm; codecs=vp8";
    const PLAIN: Placing = Placing {
        offset: 0.0,
        in_sequence: false,
        window: (0.0, f64::INFINITY),
    };

    fn element(id: &[u8], content: &[u8]) -> Vec<u8> {
        let size = (content.len() as u64 | 1 << 56).to_be_bytes();
        [id, &size, content].concat()
    }

    fn header(width: u8) -> Vec<u8> {
        let size = [element(&[0xB0], &[width]), element(&[0xBA], &[16])].concat();
        let track = [
            element(&[0xD7], &[1]),
            element(&[0x73, 0xC5], &[1]),
            element(&[0x83], &[1]),
            element(&[0x86], b"V_VP8"),
            element(&[0xE0], &size),
        ]
        .concat();
        [
            element(&[0x1A, 0x45, 0xDF, 0xA3], &element(&[0x42, 0x82], b"webm")),
            [0x18, 0x53, 0x80, 0x67, 0xFF].to_vec(),
            element(
                &[0x15, 0x49, 0xA9, 0x66],
                &element(&[0x2A, 0xD7, 0xB1], &[0x0F, 0x42, 0x40]),
            ),
            element(&[0x16, 0x54, 0xAE, 0x6B], &element(&[0xAE], &track)),
        ]
        .concat()
    }

    /// Ten frames in each second, and the first of every five needs no other.
    fn media(from: u32, to: u32) -> Vec<u8> {
        let blocks = (from..to).flat_map(|frame| {
            let key = frame % 5 == 0;
            let at = ((frame - from) * 100) as u16;
            let mut block = vec![0x81];
            block.extend(at.to_be_bytes());
            block.push(if key { 0x80 } else { 0 });
            block.extend([
                if key { 0x10 } else { 0x11 },
                0,
                0,
                0x9D,
                0x01,
                0x2A,
                16,
                0,
                16,
                0,
            ]);
            element(&[0xA3], &block)
        });
        let mut inside = element(&[0xE7], &(from * 100).to_be_bytes());
        inside.extend(blocks);
        element(&[0x1F, 0x43, 0xB6, 0x75], &inside)
    }

    fn rounded(ranges: &[Range<f64>]) -> Vec<(i32, i32)> {
        let tenths = |time: f64| (time * 10.0).round() as i32;
        ranges
            .iter()
            .map(|it| (tenths(it.start), tenths(it.end)))
            .collect()
    }

    fn append(buffer: &Buffer, bytes: &[u8]) -> Appended {
        buffer.append(bytes, PLAIN).unwrap()
    }

    /// What a player that starts at `from` gets, as tenths of a second.
    fn frames(buffer: &Buffer, cursor: &mut Cursor, ended: bool) -> Vec<i32> {
        let mut found = Vec::new();
        loop {
            let inside = lock(&buffer.inside);
            match inside.video.as_ref().unwrap().next(cursor, ended) {
                Next::Frame(packet, _) => found.push((packet.pts.unwrap() * 10.0).round() as i32),
                Next::Wait => return found,
                Next::End => {
                    found.push(-1);
                    return found;
                }
            }
        }
    }

    #[test]
    fn pieces_can_come_in_any_order_and_cut_anywhere() {
        let buffer = Buffer::new(KIND);
        assert!(append(&buffer, &header(16)).first_header.is_some());
        append(&buffer, &media(20, 30));
        assert_eq!(rounded(&buffer.ranges(false)), [(20, 30)]);
        append(&buffer, &media(0, 10));
        assert_eq!(rounded(&buffer.ranges(false)), [(0, 10), (20, 30)]);
        for part in media(10, 20).chunks(17) {
            append(&buffer, part);
        }
        assert_eq!(rounded(&buffer.ranges(false)), [(0, 30)]);
        let mut cursor = Cursor::new(0.0);
        assert_eq!(
            frames(&buffer, &mut cursor, false),
            (0..30).collect::<Vec<_>>()
        );
        // More arrives after the player has run dry.
        append(&buffer, &media(30, 32));
        assert_eq!(frames(&buffer, &mut cursor, false), [30, 31]);
        assert_eq!(frames(&buffer, &mut cursor, true), [-1]);
    }

    #[test]
    fn a_jump_starts_at_a_frame_that_needs_no_other() {
        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        append(&buffer, &media(10, 20));
        assert_eq!(
            frames(&buffer, &mut Cursor::new(1.75), false),
            [15, 16, 17, 18, 19]
        );
        // Outside of what there is, it waits until that comes.
        let mut cursor = Cursor::new(3.05);
        assert!(frames(&buffer, &mut cursor, false).is_empty());
        append(&buffer, &media(30, 35));
        assert_eq!(frames(&buffer, &mut cursor, false), [30, 31, 32, 33, 34]);
        // The end of the media is a place too.
        assert_eq!(frames(&buffer, &mut Cursor::new(3.5), true)[..2], [30, 31]);
    }

    #[test]
    fn a_new_piece_replaces_what_was_there() {
        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        append(&buffer, &media(0, 20));
        let mut cursor = Cursor::new(0.0);
        let inside = lock(&buffer.inside);
        let first = match inside.video.as_ref().unwrap().next(&mut cursor, false) {
            Next::Frame(_, header) => header.id,
            _ => panic!("nothing to play"),
        };
        drop(inside);
        let size = lock(&buffer.inside).size();
        assert!(append(&buffer, &header(32)).first_header.is_none());
        append(&buffer, &media(10, 20));
        assert_eq!(rounded(&buffer.ranges(false)), [(0, 20)]);
        assert_eq!(lock(&buffer.inside).size(), size);
        let mut switched = Vec::new();
        while let Next::Frame(packet, header) = lock(&buffer.inside)
            .video
            .as_ref()
            .unwrap()
            .next(&mut cursor, false)
        {
            if header.id != first {
                switched.push((packet.pts.unwrap() * 10.0).round() as i32);
            }
        }
        assert_eq!(switched, (10..20).collect::<Vec<_>>());
    }

    #[test]
    fn the_stretch_that_is_playing_can_be_replaced() {
        for removes_first in [false, true] {
            let buffer = Buffer::new(KIND);
            append(&buffer, &header(16));
            append(&buffer, &media(0, 10));
            let mut cursor = Cursor::new(0.0);
            for _ in 0..3 {
                let inside = lock(&buffer.inside);
                let next = inside.video.as_ref().unwrap().next(&mut cursor, false);
                assert!(matches!(next, Next::Frame(..)));
            }
            if removes_first {
                buffer.remove(0.0, f64::INFINITY);
                assert!(frames(&buffer, &mut cursor, false).is_empty());
            }
            append(&buffer, &header(32));
            // Not enough yet to go on from where the player is.
            append(&buffer, &media(0, 2));
            append(&buffer, &media(2, 10));
            // From the frame that needs no other, and each only once.
            assert_eq!(
                frames(&buffer, &mut cursor, false),
                (0..10).collect::<Vec<_>>()
            );
            assert!(frames(&buffer, &mut cursor, false).is_empty());
        }
    }

    #[test]
    fn removing_takes_the_frames_that_need_the_removed_ones() {
        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        append(&buffer, &media(0, 30));
        // From 0.7 to the next frame that needs no other, after 1.2.
        buffer.remove(0.7, 1.2);
        assert_eq!(rounded(&buffer.ranges(false)), [(0, 7), (15, 30)]);
        buffer.remove(0.0, f64::INFINITY);
        assert!(buffer.ranges(false).is_empty());
        assert_eq!(lock(&buffer.inside).size(), 0);
        // What follows has to start with a frame that needs no other.
        append(&buffer, &media(3, 10));
        assert_eq!(rounded(&buffer.ranges(false)), [(5, 10)]);
    }

    #[test]
    fn times_can_be_moved_cut_and_put_in_sequence() {
        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        let placing = Placing {
            offset: 5.0,
            window: (5.5, 6.0),
            ..PLAIN
        };
        buffer.append(&media(0, 20), placing).unwrap();
        assert_eq!(rounded(&buffer.ranges(false)), [(55, 60)]);
        assert_eq!(
            frames(&buffer, &mut Cursor::new(5.5), false),
            [55, 56, 57, 58, 59]
        );

        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        let mut placing = Placing {
            in_sequence: true,
            ..PLAIN
        };
        buffer.start_next_at(None);
        for from in [50, 20] {
            placing.offset = buffer
                .append(&media(from, from + 10), placing)
                .unwrap()
                .offset;
        }
        assert_eq!(rounded(&buffer.ranges(false)), [(0, 20)]);
    }

    #[test]
    fn old_media_makes_room_and_new_media_does_not() {
        let buffer = Buffer::new(KIND);
        append(&buffer, &header(16));
        append(&buffer, &media(0, 200));
        let size = lock(&buffer.inside).size();
        assert_eq!(buffer.make_room(VIDEO_ROOM - size, 0.0), Ok(()));
        assert_eq!(
            buffer.make_room(VIDEO_ROOM - size + 1, 0.0),
            Err(VIDEO_ROOM)
        );
        assert_eq!(buffer.make_room(VIDEO_ROOM - size + 1, 10.0), Ok(()));
        assert_eq!(rounded(&buffer.ranges(false)), [(5, 200)]);
    }

    #[test]
    fn playback_needs_every_track_until_the_end() {
        let (one, other) = (vec![0.0..5.0, 7.0..10.0], vec![1.0..8.0, 9.0..9.5]);
        let both = |ended| rounded(&common([one.clone(), other.clone()].into_iter(), ended));
        assert_eq!(both(false), [(10, 50), (70, 80), (90, 95)]);
        assert_eq!(both(true), [(10, 50), (70, 80), (90, 100)]);
    }

    #[test]
    fn refuses_media_that_it_cannot_understand() {
        assert!(Buffer::new(KIND).append(&media(0, 5), PLAIN).is_err());
        assert!(
            Buffer::new("video/mp4")
                .append(b"<!DOCTYPE html>", PLAIN)
                .is_err()
        );
    }
}
