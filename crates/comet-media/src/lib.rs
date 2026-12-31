//! Video and sound for web pages.
//!
//! Servo leaves playing media to a backend and brings none that is small enough
//! to ship. This is ours. FFmpeg takes files apart and decodes them; everything
//! else is here: reading while a file downloads, keeping pictures and sound
//! together, jumping, mixing, and the sound half of Web Audio. The decoders of
//! the operating system are never used.

#[cfg(unix)]
mod backend;
#[cfg(unix)]
mod clock;
#[cfg(unix)]
mod ffi;
#[cfg(unix)]
mod kinds;
#[cfg(unix)]
mod output;
#[cfg(unix)]
pub mod pieces;
#[cfg(not(unix))]
#[path = "no_pieces.rs"]
pub mod pieces;
#[cfg(unix)]
mod player;
#[cfg(unix)]
mod split;
#[cfg(unix)]
mod store;
#[cfg(unix)]
mod web_audio;

/// Makes this the way in which Servo plays media in this process. It must run
/// before Servo starts, because the first backend stays.
///
/// `on_sound` hears when a page can be heard and when it falls silent. It runs
/// on a thread of its own.
#[cfg(unix)]
pub fn install(on_sound: fn(servo_media::ClientContextId, bool)) {
    use servo_media::ServoMedia;

    output::tell_of_sound(on_sound);
    ServoMedia::init_with_backend(|| Box::new(backend::Backend::default()));
    // Starting happens on another thread. Wait, so that Servo is not first.
    ServoMedia::get();
}

/// Media does not play here yet.
#[cfg(not(unix))]
pub fn install<Page>(_: fn(Page, bool)) {}
