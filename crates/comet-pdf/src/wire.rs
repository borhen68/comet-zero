//! What the browser and the process that reads the file say to each other.
//!
//! Every message is a line of JSON with its length in front, and then as many
//! raw bytes as it says: the file itself one way, pixels the other.

use std::io::{self, Read, Write};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::text::{PageText, Span};

/// The most pixels in one picture. Four bytes each.
pub const MOST_PIXELS: u64 = 40 << 20;
/// The longest side a picture can have. The renderer counts in 16 bits.
pub const LONGEST_SIDE: u32 = 16_384;
/// Far more than a page of text needs, and little enough to hold in memory.
const LONGEST_HEADER: usize = 128 << 20;

/// A part of a page as a picture. Everything but `scale` is in pixels.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
pub struct Tile {
    pub page: u32,
    /// Pixels per point, which is a 72nd of an inch.
    pub scale: f32,
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Tile {
    /// Whether it is small enough to draw.
    pub fn is_sound(&self) -> bool {
        self.scale.is_finite()
            && self.scale > 0.0
            && (1..=LONGEST_SIDE).contains(&self.width)
            && (1..=LONGEST_SIDE).contains(&self.height)
            && u64::from(self.width) * u64::from(self.height) <= MOST_PIXELS
    }

    pub fn bytes(&self) -> usize {
        self.width as usize * self.height as usize * 4
    }
}

/// A place in the text: before the glyph with this number.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Place {
    pub page: u32,
    pub glyph: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub enum Request {
    Draw(Tile),
    Text {
        page: u32,
    },
    /// Searches up to `most` pages from page `from` on, or fewer if that takes
    /// more than a short while.
    Find {
        /// Tells the answers to one search from those to the one before.
        search: u32,
        query: String,
        from: u32,
        most: u32,
    },
    Copy {
        from: Place,
        to: Place,
    },
}

/// Why a file cannot be shown at all.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Refusal {
    Damaged,
    /// It wants a password, or another one than it was given.
    Locked,
    /// It is encrypted in a way that `hayro` does not know.
    UnknownLock,
}

/// What the browser sends.
#[derive(Debug, Deserialize, Serialize)]
pub enum ToWorker {
    /// Comes first, followed by the file.
    Open {
        password: String,
    },
    Ask {
        id: u64,
        request: Request,
    },
}

/// What comes back.
#[derive(Debug, Deserialize, Serialize)]
pub enum FromWorker {
    Opened {
        /// The width and height of every page in points.
        sizes: Vec<(f32, f32)>,
        title: Option<String>,
    },
    Refused(Refusal),
    Done {
        id: u64,
        answer: Answer,
    },
}

#[derive(Debug, Deserialize, Serialize)]
pub enum Answer {
    /// Followed by the pixels.
    Drawn,
    Text(PageText),
    Found {
        /// The first page that has not been searched yet.
        next: u32,
        spans: Vec<Span>,
    },
    Copied(String),
    /// It went wrong in a way that will not get better.
    Failed,
}

pub fn write(to: &mut impl Write, header: &impl Serialize, body: &[u8]) -> io::Result<()> {
    let header = serde_json::to_vec(header)?;
    to.write_all(&(header.len() as u64).to_le_bytes())?;
    to.write_all(&(body.len() as u64).to_le_bytes())?;
    to.write_all(&header)?;
    to.write_all(body)?;
    to.flush()
}

/// Reads one message. `most` limits the raw bytes, because the other side may
/// be under the control of whoever made the file.
pub fn read<T: DeserializeOwned>(from: &mut impl Read, most: usize) -> io::Result<(T, Vec<u8>)> {
    let mut length = || -> io::Result<usize> {
        let mut bytes = [0; 8];
        from.read_exact(&mut bytes)?;
        usize::try_from(u64::from_le_bytes(bytes)).map_err(io::Error::other)
    };
    let (header, body) = (length()?, length()?);
    if header > LONGEST_HEADER || body > most {
        return Err(io::Error::other("a message is too long"));
    }
    let mut bytes = vec![0; header];
    from.read_exact(&mut bytes)?;
    let message = serde_json::from_slice(&bytes)?;
    let mut bytes = vec![0; body];
    from.read_exact(&mut bytes)?;
    Ok((message, bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_survive_the_trip() {
        let request = Request::Text { page: 7 };
        let mut pipe = Vec::new();
        write(
            &mut pipe,
            &ToWorker::Ask {
                id: 3,
                request: request.clone(),
            },
            b"abc",
        )
        .unwrap();
        let (message, body) = read::<ToWorker>(&mut &pipe[..], 3).unwrap();
        assert!(matches!(message, ToWorker::Ask { id: 3, request: r } if r == request));
        assert_eq!(body, b"abc");
        assert!(read::<ToWorker>(&mut &pipe[..], 2).is_err());
        assert!(read::<ToWorker>(&mut &pipe[..20], 3).is_err());
    }

    #[test]
    fn huge_pictures_are_refused() {
        let tile = |width, height, scale| Tile {
            page: 0,
            scale,
            x: 0,
            y: 0,
            width,
            height,
        };
        assert!(tile(3000, 4000, 2.0).is_sound());
        assert!(!tile(16_000, 16_000, 2.0).is_sound());
        assert!(!tile(20_000, 1, 2.0).is_sound());
        assert!(!tile(0, 10, 2.0).is_sound());
        assert!(!tile(10, 10, f32::NAN).is_sound());
    }
}
