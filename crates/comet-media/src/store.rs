//! The part of a media file that has arrived so far.
//!
//! The page fetches the file and pushes what it gets. The decoders read, wait
//! for what is on its way, and ask for another part of the file when they jump.

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

use crate::ffi::{Bytes, ReadError};

/// How far ahead of the decoders to download before and after someone presses play.
const AHEAD_IDLE: u64 = 4 << 20;
const AHEAD_PLAYING: u64 = 32 << 20;
/// What to keep in memory, if the rest can be fetched again.
const KEEP: usize = 96 << 20;
const KEEP_BEHIND: u64 = 8 << 20;
/// Waiting for this much is faster than asking for another part of the file.
const WORTH_WAITING: u64 = 1 << 20;

/// Asks the page to fetch from here on. It answers with [`Store::fetching_from`].
pub type Request = Box<dyn Fn(u64) + Send + Sync>;

pub struct Store {
    parts: Mutex<Parts>,
    arrived: Condvar,
    request: Request,
}

#[derive(Default)]
struct Parts {
    /// By where they start. They never overlap.
    chunks: BTreeMap<u64, Vec<u8>>,
    size: usize,
    len: Option<u64>,
    /// Where the bytes that arrive next belong.
    write: u64,
    fetching: bool,
    requested: Option<u64>,
    /// Whether the server can send a part of the file.
    seekable: bool,
    failed: bool,
    reader: u64,
    playing: bool,
    interrupted: bool,
    closed: bool,
}

/// The page may stop sending: there is enough.
#[derive(Debug, PartialEq)]
pub struct Enough;

impl Parts {
    /// The chunk with the byte at this position in it.
    fn chunk_at(&self, at: u64) -> Option<(u64, &Vec<u8>)> {
        let (start, chunk) = self.chunks.range(..=at).next_back()?;
        (at < start + chunk.len() as u64).then_some((*start, chunk))
    }

    /// Where the bytes that follow this position without a gap end.
    fn end_of_run(&self, from: u64) -> u64 {
        let mut end = from;
        while let Some((start, chunk)) = self.chunk_at(end) {
            end = start + chunk.len() as u64;
        }
        end
    }

    fn insert(&mut self, mut at: u64, mut bytes: &[u8]) {
        while !bytes.is_empty() {
            if let Some((start, chunk)) = self.chunk_at(at) {
                let known = (start + chunk.len() as u64 - at).min(bytes.len() as u64);
                at += known;
                bytes = &bytes[known as usize..];
                continue;
            }
            let room = self
                .chunks
                .range(at..)
                .next()
                .map_or(bytes.len(), |(next, _)| {
                    bytes.len().min((next - at) as usize)
                });
            self.chunks.insert(at, bytes[..room].to_vec());
            self.size += room;
            at += room as u64;
            bytes = &bytes[room..];
        }
    }

    fn forget_some(&mut self) {
        while self.seekable && self.size > KEEP {
            let behind = self.reader.saturating_sub(KEEP_BEHIND);
            let first = self
                .chunks
                .iter()
                .next()
                .filter(|(start, chunk)| *start + chunk.len() as u64 <= behind)
                .map(|(start, _)| *start);
            let ahead = self.reader + 2 * AHEAD_PLAYING;
            let last = self.chunks.keys().next_back().copied();
            let Some(start) = first.or(last.filter(|start| *start > ahead)) else {
                return;
            };
            if let Some(chunk) = self.chunks.remove(&start) {
                self.size -= chunk.len();
            }
        }
    }
}

impl Store {
    pub fn new(request: Request) -> Self {
        Self {
            parts: Mutex::new(Parts {
                // The page starts at the beginning without being asked.
                requested: Some(0),
                ..Parts::default()
            }),
            arrived: Condvar::new(),
            request,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Parts> {
        self.parts
            .lock()
            .unwrap_or_else(|broken| broken.into_inner())
    }

    /// The page got an answer from the server.
    pub fn answered(&self, seekable: bool) {
        let mut parts = self.lock();
        parts.seekable = seekable;
        parts.fetching = true;
        parts.requested = None;
        self.arrived.notify_all();
    }

    pub fn set_len(&self, len: u64) {
        self.lock().len = Some(len);
        self.arrived.notify_all();
    }

    pub fn push(&self, bytes: &[u8]) -> Result<(), Enough> {
        let mut parts = self.lock();
        let at = parts.write;
        parts.insert(at, bytes);
        parts.write += bytes.len() as u64;
        parts.fetching = true;
        parts.forget_some();
        self.arrived.notify_all();
        let limit = if parts.playing {
            AHEAD_PLAYING
        } else {
            AHEAD_IDLE
        };
        let ahead = parts.end_of_run(parts.reader).saturating_sub(parts.reader);
        // Bytes that belong elsewhere say nothing about how much is ahead.
        if parts.seekable && ahead > limit {
            parts.fetching = false;
            return Err(Enough);
        }
        Ok(())
    }

    /// The server has sent everything it was asked for.
    pub fn finish(&self) {
        let mut parts = self.lock();
        parts.fetching = false;
        if parts.len.is_none() {
            parts.len = Some(parts.write);
        }
        self.arrived.notify_all();
    }

    /// The page has started to fetch from another place, or could not.
    pub fn fetching_from(&self, at: u64, started: bool) {
        let mut parts = self.lock();
        if started {
            parts.write = at;
            parts.fetching = true;
        } else {
            parts.failed = true;
        }
        if parts.requested == Some(at) {
            parts.requested = None;
        }
        self.arrived.notify_all();
    }

    pub fn set_playing(&self, playing: bool) {
        self.lock().playing |= playing;
    }

    /// Makes a read that is waiting give up, until this is called with `false`.
    pub fn interrupt(&self, interrupted: bool) {
        self.lock().interrupted = interrupted;
        self.arrived.notify_all();
    }

    pub fn close(&self) {
        let mut parts = self.lock();
        parts.closed = true;
        parts.chunks.clear();
        parts.size = 0;
        self.arrived.notify_all();
    }

    /// What has arrived, as parts of the whole.
    pub fn buffered(&self) -> Vec<Range<f64>> {
        let parts = self.lock();
        let Some(len) = parts.len.filter(|len| *len > 0) else {
            return Vec::new();
        };
        let mut ranges: Vec<Range<u64>> = Vec::new();
        for (start, chunk) in &parts.chunks {
            let end = start + chunk.len() as u64;
            match ranges.last_mut() {
                Some(range) if range.end == *start => range.end = end,
                _ => ranges.push(*start..end),
            }
        }
        ranges
            .into_iter()
            .map(|r| r.start as f64 / len as f64..(r.end as f64 / len as f64).min(1.0))
            .collect()
    }

    fn read(&self, at: u64, into: &mut [u8]) -> Result<usize, ReadError> {
        let mut parts = self.lock();
        loop {
            if parts.closed || parts.interrupted {
                return Err(ReadError::Interrupted);
            }
            parts.reader = at;
            if let Some((start, chunk)) = parts.chunk_at(at) {
                let from = &chunk[(at - start) as usize..];
                let n = from.len().min(into.len());
                into[..n].copy_from_slice(&from[..n]);
                parts.reader = at + n as u64;
                return Ok(n);
            }
            if parts.len.is_some_and(|len| at >= len) {
                return Ok(0);
            }
            if parts.failed {
                return Err(ReadError::Failed);
            }
            let coming = parts.fetching
                && parts.write <= at
                && (!parts.seekable || at - parts.write < WORTH_WAITING);
            // Until the first answer, nobody knows what the server can do.
            if !coming && parts.requested.is_none() {
                parts.requested = Some(at);
                drop(parts);
                (self.request)(at);
                parts = self.lock();
                continue;
            }
            // A request for a place that nobody waits for any more is replaced
            // as soon as the page has answered it.
            parts = self
                .arrived
                .wait(parts)
                .unwrap_or_else(|broken| broken.into_inner());
        }
    }
}

pub struct Reader {
    pub store: Arc<Store>,
    pub at: u64,
}

impl Bytes for Reader {
    fn read(&mut self, into: &mut [u8]) -> Result<usize, ReadError> {
        let n = self.store.read(self.at, into)?;
        self.at += n as u64;
        Ok(n)
    }

    fn position(&self) -> u64 {
        self.at
    }

    fn set_position(&mut self, to: u64) {
        self.at = to;
    }

    fn len(&self) -> Option<u64> {
        self.store.lock().len
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    fn store() -> (Arc<Store>, mpsc::Receiver<u64>) {
        let (ask, asked) = mpsc::channel();
        let store = Store::new(Box::new(move |at| ask.send(at).unwrap()));
        (Arc::new(store), asked)
    }

    #[test]
    fn reads_across_chunks_and_stops_at_the_end() {
        let (store, _asked) = store();
        store.answered(true);
        store.set_len(6);
        store.push(&[1, 2, 3]).unwrap();
        store.push(&[4, 5, 6]).unwrap();
        store.finish();
        let mut reader = Reader { store, at: 0 };
        let mut all = Vec::new();
        let mut some = [0; 4];
        loop {
            let n = reader.read(&mut some).unwrap();
            if n == 0 {
                break;
            }
            all.extend_from_slice(&some[..n]);
        }
        assert_eq!(all, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn bytes_that_arrive_twice_are_kept_once() {
        let mut parts = Parts::default();
        parts.insert(4, &[4, 5]);
        parts.insert(0, &[0, 1]);
        parts.insert(0, &[0, 1, 2, 3, 4, 5, 6]);
        assert_eq!(parts.size, 7);
        assert_eq!(parts.end_of_run(0), 7);
        let all: Vec<u8> = parts.chunks.values().flatten().copied().collect();
        assert_eq!(all, [0, 1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn a_jump_asks_for_the_place_it_needs() {
        let (store, asked) = store();
        store.answered(true);
        store.set_len(50 << 20);
        store.push(&[0; 16]).unwrap();
        let reading = {
            let store = store.clone();
            std::thread::spawn(move || {
                let mut byte = [0];
                store.read(40 << 20, &mut byte).map(|_| byte[0])
            })
        };
        let at = asked.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(at, 40 << 20);
        store.fetching_from(at, true);
        store.push(&[7]).unwrap();
        assert_eq!(reading.join().unwrap(), Ok(7));
    }

    #[test]
    fn a_server_that_cannot_jump_is_waited_for() {
        let (store, asked) = store();
        store.answered(false);
        store.set_len(4 << 20);
        let reading = {
            let store = store.clone();
            std::thread::spawn(move || store.read(3 << 20, &mut [0]))
        };
        for _ in 0..4 {
            store.push(&[0; 1 << 20]).unwrap();
        }
        assert_eq!(reading.join().unwrap(), Ok(1));
        assert!(asked.try_recv().is_err());
    }

    #[test]
    fn a_video_nobody_plays_is_not_downloaded_whole() {
        let (store, _asked) = store();
        store.answered(true);
        store.set_len(100 << 20);
        let mut pushed = 0;
        while store.push(&[0; 1 << 20]).is_ok() {
            pushed += 1;
        }
        assert_eq!(pushed, AHEAD_IDLE >> 20);
    }

    #[test]
    fn a_waiting_read_can_be_interrupted() {
        let (store, _asked) = store();
        let reading = {
            let store = store.clone();
            std::thread::spawn(move || store.read(0, &mut [0]))
        };
        store.interrupt(true);
        assert_eq!(reading.join().unwrap(), Err(ReadError::Interrupted));
    }
}
