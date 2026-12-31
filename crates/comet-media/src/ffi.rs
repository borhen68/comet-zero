//! Safe wrappers around `native/shim.c`.

use std::ffi::{CStr, c_char, c_double, c_int, c_void};
use std::ptr::NonNull;

/// What the decoders read a file through.
pub trait Bytes: Send {
    /// `Ok(0)` is the end of the file.
    fn read(&mut self, into: &mut [u8]) -> Result<usize, ReadError>;
    fn position(&self) -> u64;
    fn set_position(&mut self, to: u64);
    fn len(&self) -> Option<u64>;
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ReadError {
    Failed,
    /// Someone asked for the read to stop, usually to seek.
    Interrupted,
}

#[derive(Debug, PartialEq)]
pub enum Step<T> {
    Ready(T),
    /// The decoder needs another packet first.
    Again,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Fault {
    Broken,
    Interrupted,
}

const AGAIN: c_int = 1;
const END: c_int = 2;
const ERROR: c_int = -1;
const INTERRUPTED: c_int = -2;
const NO_TIME: i64 = i64::MIN;

#[repr(C)]
struct RawPacket {
    stream: c_int,
    size: c_int,
    pts: i64,
    dts: i64,
    duration: i64,
    key: c_int,
    packet: *mut c_void,
}

type ReadFn = unsafe extern "C" fn(*mut c_void, *mut u8, c_int) -> c_int;
type SeekFn = unsafe extern "C" fn(*mut c_void, i64, c_int) -> i64;

// SAFETY: these are the functions of `native/shim.c`, with the same types.
unsafe extern "C" {
    fn cm_quiet();
    fn cm_input_open(reader: *mut c_void, read: ReadFn, seek: SeekFn, piece: c_int) -> *mut c_void;
    fn cm_input_free(input: *mut c_void);
    fn cm_input_duration(input: *const c_void) -> i64;
    fn cm_input_format(input: *const c_void) -> *const c_char;
    fn cm_input_title(input: *const c_void) -> *const c_char;
    fn cm_input_stream(input: *const c_void, video: c_int) -> c_int;
    fn cm_input_codec(input: *const c_void, stream: c_int) -> *const c_char;
    fn cm_input_read(input: *mut c_void, out: *mut RawPacket) -> c_int;
    fn cm_input_seek(input: *mut c_void, to: i64) -> c_int;
    fn cm_packet_free(packet: *mut c_void);
    fn cm_packet_share(packet: *const c_void) -> *mut c_void;
    fn cm_packet_move(input: *const c_void, packet: *mut c_void, by: i64);
    fn cm_video_new(input: *const c_void, stream: c_int, threads: c_int) -> *mut c_void;
    fn cm_video_free(video: *mut c_void);
    fn cm_video_size(video: *const c_void, width: *mut c_int, height: *mut c_int);
    fn cm_video_turns(video: *const c_void) -> c_int;
    fn cm_video_send(video: *mut c_void, packet: *const c_void) -> c_int;
    fn cm_video_flush(video: *mut c_void);
    fn cm_video_receive(
        video: *mut c_void,
        pts: *mut i64,
        duration: *mut i64,
        width: *mut c_int,
        height: *mut c_int,
    ) -> c_int;
    fn cm_video_picture(video: *mut c_void, into: *mut u8, size: usize) -> c_int;
    fn cm_audio_new(input: *const c_void, stream: c_int, rate: c_int, ch: c_int) -> *mut c_void;
    fn cm_audio_free(audio: *mut c_void);
    fn cm_audio_channels(audio: *const c_void) -> c_int;
    fn cm_audio_send(audio: *mut c_void, packet: *const c_void) -> c_int;
    fn cm_audio_flush(audio: *mut c_void);
    fn cm_audio_tempo(audio: *mut c_void, tempo: c_double);
    fn cm_audio_receive(
        audio: *mut c_void,
        samples: *mut *const f32,
        frames: *mut c_int,
        heard: *mut i64,
    ) -> c_int;
}

fn seconds(us: i64) -> Option<f64> {
    (us != NO_TIME).then_some(us as f64 / 1e6)
}

fn microseconds(seconds: f64) -> i64 {
    (seconds.clamp(0.0, 1e12) * 1e6) as i64
}

/// # Safety
/// `text` is null or a C string that stays valid during the call.
unsafe fn text(text: *const c_char) -> Option<String> {
    if text.is_null() {
        return None;
    }
    // SAFETY: the caller promises it.
    let text = unsafe { CStr::from_ptr(text) };
    Some(text.to_string_lossy().into_owned())
}

unsafe extern "C" fn read(reader: *mut c_void, into: *mut u8, size: c_int) -> c_int {
    // SAFETY: `Input` passes this pointer in and keeps the reader alive, and
    // only the thread that uses the `Input` gets here.
    let reader = unsafe { &mut *reader.cast::<Box<dyn Bytes>>() };
    // SAFETY: FFmpeg passes a buffer of this size. It may not have been written
    // to yet, so clear it before Rust looks at it.
    let into = unsafe {
        std::ptr::write_bytes(into, 0, size as usize);
        std::slice::from_raw_parts_mut(into, size as usize)
    };
    match reader.read(into) {
        Ok(n) => n as c_int,
        Err(ReadError::Failed) => ERROR,
        Err(ReadError::Interrupted) => INTERRUPTED,
    }
}

unsafe extern "C" fn seek(reader: *mut c_void, to: i64, from: c_int) -> i64 {
    // SAFETY: as in `read`.
    let reader = unsafe { &mut *reader.cast::<Box<dyn Bytes>>() };
    let to = match from {
        0 => to,
        1 => reader.position() as i64 + to,
        _ => return reader.len().map_or(-1, |len| len as i64),
    };
    if to < 0 {
        return -1;
    }
    reader.set_position(to as u64);
    to
}

/// A media file that is being read.
pub struct Input {
    raw: NonNull<c_void>,
    // A box in a box, because C can only hold a thin pointer.
    reader: *mut Box<dyn Bytes>,
}

// SAFETY: nothing in it belongs to one thread, and `&mut self` guards its use.
unsafe impl Send for Input {}

impl Input {
    pub fn open(reader: Box<dyn Bytes>) -> Option<Self> {
        Self::open_as(reader, false)
    }

    /// Opens a piece of a stream: its header, followed by nothing or by the
    /// media of a few seconds. Times are those in the piece.
    pub fn open_piece(bytes: Vec<u8>) -> Option<Self> {
        Self::open_as(Box::new(InMemory::new(bytes)), true)
    }

    fn open_as(reader: Box<dyn Bytes>, piece: bool) -> Option<Self> {
        let reader = Box::into_raw(Box::new(reader));
        // SAFETY: the reader lives until `drop`, after the input is gone.
        let raw = unsafe {
            cm_quiet();
            cm_input_open(reader.cast(), read, seek, piece.into())
        };
        match NonNull::new(raw) {
            Some(raw) => Some(Self { raw, reader }),
            None => {
                // SAFETY: it came from `Box::into_raw` and C let go of it.
                drop(unsafe { Box::from_raw(reader) });
                None
            }
        }
    }

    pub fn duration(&self) -> Option<f64> {
        // SAFETY: `raw` is a live input, here and in the rest of this block.
        seconds(unsafe { cm_input_duration(self.raw.as_ptr()) })
    }

    pub fn format(&self) -> String {
        // SAFETY: the name is a constant in FFmpeg.
        unsafe { text(cm_input_format(self.raw.as_ptr())) }.unwrap_or_default()
    }

    pub fn title(&self) -> Option<String> {
        // SAFETY: the title belongs to the input.
        unsafe { text(cm_input_title(self.raw.as_ptr())) }
    }

    pub fn video_stream(&self) -> Option<i32> {
        // SAFETY: `raw` is a live input.
        let stream = unsafe { cm_input_stream(self.raw.as_ptr(), 1) };
        (stream >= 0).then_some(stream)
    }

    pub fn audio_stream(&self) -> Option<i32> {
        // SAFETY: `raw` is a live input.
        let stream = unsafe { cm_input_stream(self.raw.as_ptr(), 0) };
        (stream >= 0).then_some(stream)
    }

    pub fn codec(&self, stream: i32) -> String {
        // SAFETY: streams only come from the two functions above.
        unsafe { text(cm_input_codec(self.raw.as_ptr(), stream)) }.unwrap_or_default()
    }

    pub fn read(&mut self) -> Result<Step<Packet>, Fault> {
        let mut raw = RawPacket {
            stream: 0,
            size: 0,
            pts: NO_TIME,
            dts: NO_TIME,
            duration: 0,
            key: 0,
            packet: std::ptr::null_mut(),
        };
        // SAFETY: `raw` has the layout that C writes.
        match unsafe { cm_input_read(self.raw.as_ptr(), &mut raw) } {
            0 => Ok(Step::Ready(Packet {
                stream: raw.stream,
                size: raw.size.max(0) as usize,
                pts: seconds(raw.pts),
                dts: seconds(raw.dts),
                duration: raw.duration.max(0) as f64 / 1e6,
                key: raw.key != 0,
                raw: raw.packet,
            })),
            END => Ok(Step::End),
            INTERRUPTED => Err(Fault::Interrupted),
            _ => Err(Fault::Broken),
        }
    }

    pub fn seek(&mut self, to: f64) -> Result<(), Fault> {
        // SAFETY: `raw` is a live input.
        match unsafe { cm_input_seek(self.raw.as_ptr(), microseconds(to)) } {
            0 => Ok(()),
            INTERRUPTED => Err(Fault::Interrupted),
            _ => Err(Fault::Broken),
        }
    }
}

impl Drop for Input {
    fn drop(&mut self) {
        // SAFETY: C stops using the reader before Rust frees it.
        unsafe {
            cm_input_free(self.raw.as_ptr());
            drop(Box::from_raw(self.reader));
        }
    }
}

/// A piece of compressed video or sound.
pub struct Packet {
    pub stream: i32,
    pub size: usize,
    pub pts: Option<f64>,
    pub dts: Option<f64>,
    pub duration: f64,
    /// Whether decoding can start here.
    pub key: bool,
    raw: *mut c_void,
}

// SAFETY: a packet owns its data and belongs to no thread.
unsafe impl Send for Packet {}

impl Packet {
    /// Another packet with the same bytes, which are not copied.
    pub fn share(&self) -> Option<Self> {
        // SAFETY: the packet is live, and C counts the owners of its bytes.
        let raw = unsafe { cm_packet_share(self.raw) };
        (!raw.is_null()).then_some(Self { raw, ..*self })
    }

    /// Moves it to another time. It must come from this input.
    pub fn shift(&mut self, from: &Input, by: f64) {
        self.pts = self.pts.map(|pts| pts + by);
        self.dts = self.dts.map(|dts| dts + by);
        // SAFETY: both are live, and the caller says that they belong together.
        unsafe { cm_packet_move(from.raw.as_ptr(), self.raw, (by * 1e6).round() as i64) }
    }
}

impl Drop for Packet {
    fn drop(&mut self) {
        // SAFETY: `Input::read` gave us the packet to free.
        unsafe { cm_packet_free(self.raw) }
    }
}

fn packet(packet: Option<&Packet>) -> *const c_void {
    packet.map_or(std::ptr::null(), |p| p.raw.cast_const())
}

pub struct VideoDecoder(NonNull<c_void>);

// SAFETY: a decoder can move between threads, as long as one uses it at a time.
unsafe impl Send for VideoDecoder {}

#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub pts: Option<f64>,
    pub duration: f64,
    pub width: usize,
    pub height: usize,
}

impl VideoDecoder {
    pub fn new(input: &Input, stream: i32) -> Option<Self> {
        let threads = std::thread::available_parallelism().map_or(2, |n| n.get().min(4));
        // SAFETY: the input is live and the stream is one of its own.
        let raw = unsafe { cm_video_new(input.raw.as_ptr(), stream, threads as c_int) };
        NonNull::new(raw).map(Self)
    }

    /// The size of the upright picture, as far as is known before decoding.
    pub fn size(&self) -> (u32, u32) {
        let (mut width, mut height) = (0, 0);
        // SAFETY: C writes to these two and nothing else.
        unsafe { cm_video_size(self.0.as_ptr(), &mut width, &mut height) };
        (width.max(0) as u32, height.max(0) as u32)
    }

    /// `false` if the decoder has frames to give away first. Without a packet,
    /// it gives away the last ones.
    pub fn send(&mut self, next: Option<&Packet>) -> bool {
        // SAFETY: the decoder is live, and so is the packet.
        unsafe { cm_video_send(self.0.as_ptr(), packet(next)) != AGAIN }
    }

    pub fn flush(&mut self) {
        // SAFETY: the decoder is live.
        unsafe { cm_video_flush(self.0.as_ptr()) }
    }

    pub fn receive(&mut self) -> Result<Step<Frame>, Fault> {
        let (mut pts, mut duration, mut width, mut height) = (NO_TIME, 0, 0, 0);
        // SAFETY: C writes to these four and nothing else.
        let step = unsafe {
            cm_video_receive(
                self.0.as_ptr(),
                &mut pts,
                &mut duration,
                &mut width,
                &mut height,
            )
        };
        match step {
            0 => Ok(Step::Ready(Frame {
                pts: seconds(pts),
                duration: duration.max(0) as f64 / 1e6,
                width: width.max(0) as usize,
                height: height.max(0) as usize,
            })),
            AGAIN => Ok(Step::Again),
            END => Ok(Step::End),
            _ => Err(Fault::Broken),
        }
    }

    /// The frame that was received last, upright, as BGRA.
    pub fn picture(&mut self, frame: &Frame) -> Option<(usize, usize, Vec<u8>)> {
        let mut pixels = vec![0; frame.width * frame.height * 4];
        // SAFETY: C checks the size before it writes.
        let error = unsafe { cm_video_picture(self.0.as_ptr(), pixels.as_mut_ptr(), pixels.len()) };
        if error != 0 {
            return None;
        }
        // SAFETY: the decoder is live.
        let turns = unsafe { cm_video_turns(self.0.as_ptr()) };
        Some(turn(frame.width, frame.height, pixels, turns))
    }
}

impl Drop for VideoDecoder {
    fn drop(&mut self) {
        // SAFETY: nobody else has the decoder.
        unsafe { cm_video_free(self.0.as_ptr()) }
    }
}

/// Phones store video as the sensor saw it, and say how to turn it.
fn turn(width: usize, height: usize, pixels: Vec<u8>, turns: i32) -> (usize, usize, Vec<u8>) {
    if turns == 0 {
        return (width, height, pixels);
    }
    let (wide, high) = if turns == 2 {
        (width, height)
    } else {
        (height, width)
    };
    let mut turned = vec![0; pixels.len()];
    for (y, row) in turned.chunks_exact_mut(wide * 4).enumerate() {
        for (x, pixel) in row.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let (from_x, from_y) = match turns {
                1 => (y, height - 1 - x),
                2 => (width - 1 - x, height - 1 - y),
                _ => (width - 1 - y, x),
            };
            let at = (from_y * width + from_x) * 4;
            pixel.copy_from_slice(&pixels[at..at + 4]);
        }
    }
    (wide, high, turned)
}

pub struct AudioDecoder(NonNull<c_void>);

// SAFETY: as for `VideoDecoder`.
unsafe impl Send for AudioDecoder {}

/// Interleaved samples, and when the media they were made from began.
pub struct Sound<'a> {
    pub samples: &'a [f32],
    pub heard: Option<f64>,
}

impl AudioDecoder {
    /// Without `channels`, as many as the media has, up to two.
    pub fn new(input: &Input, stream: i32, rate: u32, channels: Option<u8>) -> Option<Self> {
        let channels = channels.map_or(0, c_int::from);
        // SAFETY: the input is live and the stream is one of its own.
        let raw = unsafe { cm_audio_new(input.raw.as_ptr(), stream, rate as c_int, channels) };
        NonNull::new(raw).map(Self)
    }

    pub fn channels(&self) -> usize {
        // SAFETY: the decoder is live, here and in the rest of this block.
        unsafe { cm_audio_channels(self.0.as_ptr()) }.max(1) as usize
    }

    pub fn send(&mut self, next: Option<&Packet>) -> bool {
        // SAFETY: the decoder is live, and so is the packet.
        unsafe { cm_audio_send(self.0.as_ptr(), packet(next)) != AGAIN }
    }

    pub fn flush(&mut self) {
        // SAFETY: the decoder is live.
        unsafe { cm_audio_flush(self.0.as_ptr()) }
    }

    pub fn set_tempo(&mut self, tempo: f64) {
        // SAFETY: the decoder is live.
        unsafe { cm_audio_tempo(self.0.as_ptr(), tempo) }
    }

    pub fn receive(&mut self) -> Result<Step<Sound<'_>>, Fault> {
        let channels = self.channels();
        let (mut samples, mut frames, mut heard) = (std::ptr::null(), 0, NO_TIME);
        // SAFETY: C writes to these three and nothing else.
        let step =
            unsafe { cm_audio_receive(self.0.as_ptr(), &mut samples, &mut frames, &mut heard) };
        match step {
            0 if frames <= 0 || samples.is_null() => Ok(Step::Ready(Sound {
                samples: &[],
                heard: None,
            })),
            0 => Ok(Step::Ready(Sound {
                // SAFETY: C keeps this many samples until the next call, and
                // the result borrows the decoder until then.
                samples: unsafe { std::slice::from_raw_parts(samples, frames as usize * channels) },
                heard: seconds(heard),
            })),
            AGAIN => Ok(Step::Again),
            END => Ok(Step::End),
            _ => Err(Fault::Broken),
        }
    }
}

impl Drop for AudioDecoder {
    fn drop(&mut self) {
        // SAFETY: nobody else has the decoder.
        unsafe { cm_audio_free(self.0.as_ptr()) }
    }
}

/// A file that is already in memory.
pub struct InMemory {
    bytes: Vec<u8>,
    at: usize,
}

impl InMemory {
    pub fn new(bytes: Vec<u8>) -> Self {
        Self { bytes, at: 0 }
    }
}

impl Bytes for InMemory {
    fn read(&mut self, into: &mut [u8]) -> Result<usize, ReadError> {
        let left = self.bytes.get(self.at..).unwrap_or_default();
        let n = left.len().min(into.len());
        into[..n].copy_from_slice(&left[..n]);
        self.at += n;
        Ok(n)
    }

    fn position(&self) -> u64 {
        self.at as u64
    }

    fn set_position(&mut self, to: u64) {
        self.at = to as usize;
    }

    fn len(&self) -> Option<u64> {
        Some(self.bytes.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_picture_turns_clockwise() {
        let pixels = |values: &[u8]| values.iter().flat_map(|v| [*v; 4]).collect::<Vec<u8>>();
        // 1 2 3
        // 4 5 6
        let picture = pixels(&[1, 2, 3, 4, 5, 6]);
        assert_eq!(
            turn(3, 2, picture.clone(), 1),
            (2, 3, pixels(&[4, 1, 5, 2, 6, 3]))
        );
        assert_eq!(
            turn(3, 2, picture.clone(), 2),
            (3, 2, pixels(&[6, 5, 4, 3, 2, 1]))
        );
        assert_eq!(turn(3, 2, picture, 3), (2, 3, pixels(&[3, 6, 2, 5, 1, 4])));
    }
}
