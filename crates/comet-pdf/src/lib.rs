//! PDF files, for reading only.
//!
//! Anyone can put anything into a PDF, so none of it is parsed in the browser's
//! own process. [`Document`] starts a copy of this program, hands it the bytes
//! of the file and asks it for pictures and text. That process can be given
//! less memory, can be stopped when it takes too long, and can crash without
//! taking anything along. `hayro` does the parsing and the drawing.

mod client;
mod text;
mod wire;
mod worker;

pub use client::{Document, Event};
pub use text::{Glyph, PageText, Span};
pub use wire::{LONGEST_SIDE, Place, Refusal, Request, Tile};
pub use worker::run;

/// The most bytes of a file that are worth handing over.
pub const MOST_BYTES: usize = 512 << 20;
