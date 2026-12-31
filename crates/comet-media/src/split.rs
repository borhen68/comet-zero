//! Finds the headers and the pieces of media in a stream of bytes, which a page
//! may cut anywhere.

/// More than this in one box is damage, not media. Text looks larger than this.
const TOO_LARGE: u64 = 1 << 28;

const EBML: u32 = 0x1A45_DFA3;
const SEGMENT: u32 = 0x1853_8067;
const INFO: u32 = 0x1549_A966;
const TRACKS: u32 = 0x1654_AE6B;
const CLUSTER: u32 = 0x1F43_B675;
const TIME: u32 = 0xE7;
const SIMPLE_BLOCK: u32 = 0xA3;
const BLOCK_GROUP: u32 = 0xA0;
const TIME_SCALE: u32 = 0x002A_D7B1;
const DURATION: u32 = 0x4489;

/// A segment of unknown size, so that anything may follow.
const OPEN_SEGMENT: [u8; 12] = [
    0x18, 0x53, 0x80, 0x67, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF,
];
/// FFmpeg reads a header up to the first cluster, so there has to be one.
const EMPTY_CLUSTER: [u8; 8] = [0x1F, 0x43, 0xB6, 0x75, 0x83, 0xE7, 0x81, 0x00];

#[derive(Debug, PartialEq)]
pub struct Damaged;

#[derive(Debug, PartialEq)]
pub enum Piece {
    /// Describes what follows. `opens` is a file by itself.
    Header {
        header: Vec<u8>,
        opens: Vec<u8>,
        duration: Option<f64>,
    },
    /// Makes a file together with the header before it.
    Media(Vec<u8>),
}

#[derive(Default)]
struct Cluster {
    /// How much of it is still to come, if it says so.
    left: Option<u64>,
    time: Vec<u8>,
    blocks: Vec<u8>,
}

pub struct Splitter {
    webm: bool,
    bytes: Vec<u8>,
    at: usize,
    /// The start of a header or of a piece of MP4, until the rest is there.
    begun: Vec<u8>,
    in_fragment: bool,
    duration: Option<f64>,
    cluster: Option<Cluster>,
}

impl Splitter {
    pub fn new(webm: bool) -> Self {
        Self {
            webm,
            bytes: Vec::new(),
            at: 0,
            begun: Vec::new(),
            in_fragment: false,
            duration: None,
            cluster: None,
        }
    }

    pub fn is_webm(&self) -> bool {
        self.webm
    }

    pub fn push(&mut self, bytes: &[u8]) {
        self.bytes.drain(..self.at);
        self.at = 0;
        self.bytes.extend_from_slice(bytes);
    }

    /// The next whole piece, or `None` until more is pushed.
    pub fn next(&mut self) -> Result<Option<Piece>, Damaged> {
        if self.webm {
            self.next_webm()
        } else {
            self.next_mp4()
        }
    }

    fn rest(&self) -> &[u8] {
        self.bytes.get(self.at..).unwrap_or_default()
    }

    /// Takes a whole element, once it is there.
    fn take(&mut self, size: u64) -> Result<Option<Vec<u8>>, Damaged> {
        if size > TOO_LARGE {
            return Err(Damaged);
        }
        let Some(element) = self.rest().get(..size as usize).map(<[u8]>::to_vec) else {
            return Ok(None);
        };
        self.at += element.len();
        Ok(Some(element))
    }

    fn next_mp4(&mut self) -> Result<Option<Piece>, Damaged> {
        loop {
            let Some((kind, _, size)) = mp4_box(self.rest())? else {
                return Ok(None);
            };
            let Some(element) = self.take(size)? else {
                return Ok(None);
            };
            match &kind {
                b"ftyp" => {
                    self.begun = element;
                    self.in_fragment = false;
                }
                b"moov" => {
                    let duration = mp4_duration(&element);
                    let mut header = if self.in_fragment {
                        Vec::new()
                    } else {
                        std::mem::take(&mut self.begun)
                    };
                    self.begun.clear();
                    self.in_fragment = false;
                    header.extend(element);
                    return Ok(Some(Piece::Header {
                        opens: header.clone(),
                        header,
                        duration,
                    }));
                }
                b"moof" => {
                    self.begun = element;
                    self.in_fragment = true;
                }
                b"mdat" if self.in_fragment => {
                    self.in_fragment = false;
                    let mut media = std::mem::take(&mut self.begun);
                    media.extend(element);
                    return Ok(Some(Piece::Media(media)));
                }
                // The positions in a fragment count what is in between.
                _ if self.in_fragment => self.begun.extend(element),
                _ => {}
            }
        }
    }

    fn next_webm(&mut self) -> Result<Option<Piece>, Damaged> {
        loop {
            if self.cluster.as_ref().is_some_and(|it| it.left == Some(0)) {
                let done = self.cluster.take().and_then(|mut it| it.piece());
                if done.is_some() {
                    return Ok(done);
                }
            }
            let Some((id, head, size)) = element(self.rest())? else {
                return Ok(self.cluster.as_mut().and_then(Cluster::piece));
            };
            if self.cluster.is_some() {
                // Only the start of something else ends a cluster of unknown size.
                if id > 0x00FF_FFFF {
                    if let Some(done) = self.cluster.take().and_then(|mut it| it.piece()) {
                        return Ok(Some(done));
                    }
                    continue;
                }
                let size = size.ok_or(Damaged)? + head as u64;
                let Some(element) = self.take(size)? else {
                    return Ok(self.cluster.as_mut().and_then(Cluster::piece));
                };
                if let Some(cluster) = &mut self.cluster {
                    if let Some(left) = &mut cluster.left {
                        *left = left.checked_sub(size).ok_or(Damaged)?;
                    }
                    match id {
                        TIME => cluster.time = element,
                        SIMPLE_BLOCK | BLOCK_GROUP => cluster.blocks.extend(element),
                        _ => {}
                    }
                }
                continue;
            }
            if id == CLUSTER || id == SEGMENT {
                // Go inside.
                self.at += head;
                if id == CLUSTER {
                    self.cluster = Some(Cluster {
                        left: size,
                        ..Cluster::default()
                    });
                }
                continue;
            }
            let Some(element) = self.take(size.ok_or(Damaged)? + head as u64)? else {
                return Ok(None);
            };
            match id {
                EBML => {
                    self.begun = element;
                    self.begun.extend(OPEN_SEGMENT);
                    self.duration = None;
                }
                INFO => {
                    self.duration = webm_duration(&element[head..]);
                    self.begun.extend(element);
                }
                TRACKS => {
                    let mut header = std::mem::take(&mut self.begun);
                    header.extend(element);
                    let mut opens = header.clone();
                    opens.extend(EMPTY_CLUSTER);
                    return Ok(Some(Piece::Header {
                        header,
                        opens,
                        duration: self.duration,
                    }));
                }
                _ => {}
            }
        }
    }
}

impl Cluster {
    /// A cluster of the blocks that arrived since the last time.
    fn piece(&mut self) -> Option<Piece> {
        if self.blocks.is_empty() || self.time.is_empty() {
            return None;
        }
        let blocks = std::mem::take(&mut self.blocks);
        let size = (self.time.len() + blocks.len()) as u64 | 1 << 56;
        let mut media = CLUSTER.to_be_bytes().to_vec();
        media.extend(size.to_be_bytes());
        media.extend(&self.time);
        media.extend(blocks);
        Some(Piece::Media(media))
    }
}

fn number(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .fold(0, |all, byte| all << 8 | u64::from(*byte))
}

type Mp4Box = ([u8; 4], usize, u64);

/// The kind of a box, where its content starts, and its whole size.
fn mp4_box(bytes: &[u8]) -> Result<Option<Mp4Box>, Damaged> {
    let (Some(size), Some(kind)) = (bytes.get(..4), bytes.get(4..8)) else {
        return Ok(None);
    };
    let kind = [kind[0], kind[1], kind[2], kind[3]];
    let (head, size) = match number(size) {
        1 => match bytes.get(8..16) {
            Some(size) => (16, number(size)),
            None => return Ok(None),
        },
        size => (8, size),
    };
    // Zero means "until the end", and a stream has no end.
    if size < head as u64 || !kind.iter().all(|c| (b' '..=b'~').contains(c)) {
        return Err(Damaged);
    }
    Ok(Some((kind, head, size)))
}

/// What is inside the first box of this kind.
fn inside<'a>(mut bytes: &'a [u8], wanted: &[u8; 4]) -> Option<&'a [u8]> {
    while let Ok(Some((kind, head, size))) = mp4_box(bytes) {
        let element = bytes.get(..size as usize)?;
        if kind == *wanted {
            return element.get(head..);
        }
        bytes = &bytes[size as usize..];
    }
    None
}

fn mp4_duration(moov: &[u8]) -> Option<f64> {
    let moov = inside(moov, b"moov")?;
    let mvhd = inside(moov, b"mvhd")?;
    let long = *mvhd.first()? == 1;
    let (scale, own) = if long {
        (mvhd.get(20..24)?, mvhd.get(24..32)?)
    } else {
        (mvhd.get(12..16)?, mvhd.get(16..20)?)
    };
    let all = inside(moov, b"mvex")
        .and_then(|mvex| inside(mvex, b"mehd"))
        .and_then(|mehd| mehd.get(4..))
        .map_or(0, number);
    let unknown = if long { u64::MAX } else { u64::from(u32::MAX) };
    let ticks = if all > 0 { all } else { number(own) };
    let scale = number(scale);
    (ticks > 0 && ticks != unknown && scale > 0).then_some(ticks as f64 / scale as f64)
}

type Element = (u32, usize, Option<u64>);

/// The name of a WebM element, where its content starts, and how large that is
/// if it says so.
fn element(bytes: &[u8]) -> Result<Option<Element>, Damaged> {
    let Some(first) = bytes.first() else {
        return Ok(None);
    };
    let name = first.leading_zeros() as usize + 1;
    if name > 4 {
        return Err(Damaged);
    }
    let Some(second) = bytes.get(name) else {
        return Ok(None);
    };
    let length = second.leading_zeros() as usize + 1;
    if length > 8 {
        return Err(Damaged);
    }
    let Some(size) = bytes.get(name..name + length) else {
        return Ok(None);
    };
    let most = (1u64 << (7 * length)) - 1;
    let size = number(size) & most;
    let id = number(&bytes[..name]) as u32;
    Ok(Some((id, name + length, (size != most).then_some(size))))
}

fn webm_duration(mut info: &[u8]) -> Option<f64> {
    let (mut scale, mut duration) = (1_000_000, None);
    while let Ok(Some((id, head, Some(size)))) = element(info) {
        let value = info.get(head..head.checked_add(size as usize)?)?;
        match (id, value.len()) {
            (TIME_SCALE, 1..=8) => scale = number(value),
            (DURATION, 4) => duration = Some(f64::from(f32::from_bits(number(value) as u32))),
            (DURATION, 8) => duration = Some(f64::from_bits(number(value))),
            _ => {}
        }
        info = &info[head + size as usize..];
    }
    let seconds = duration? * scale as f64 / 1e9;
    (seconds.is_finite() && seconds > 0.0).then_some(seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mp4(kind: &[u8; 4], content: &[u8]) -> Vec<u8> {
        let mut all = (content.len() as u32 + 8).to_be_bytes().to_vec();
        all.extend(kind);
        all.extend(content);
        all
    }

    fn webm(id: u32, content: &[u8]) -> Vec<u8> {
        let id = id.to_be_bytes();
        let zeros = id.iter().take_while(|byte| **byte == 0).count();
        let mut all = id[zeros..].to_vec();
        all.push(0x80 | content.len() as u8);
        all.extend(content);
        all
    }

    /// Feeds `all` in parts of `step` bytes.
    fn split(webm: bool, all: &[u8], step: usize) -> Vec<Piece> {
        let mut splitter = Splitter::new(webm);
        let mut found = Vec::new();
        for part in all.chunks(step) {
            splitter.push(part);
            while let Some(piece) = splitter.next().unwrap() {
                found.push(piece);
            }
        }
        found
    }

    #[test]
    fn finds_the_fragments_of_an_mp4_wherever_it_is_cut() {
        let mut mvhd = vec![0; 100];
        mvhd[12..16].copy_from_slice(&1000u32.to_be_bytes());
        mvhd[16..20].copy_from_slice(&2500u32.to_be_bytes());
        let header = [mp4(b"ftyp", b"iso5"), mp4(b"moov", &mp4(b"mvhd", &mvhd))].concat();
        let first = [mp4(b"moof", b"one"), mp4(b"free", b""), mp4(b"mdat", b"11")].concat();
        let second = [mp4(b"moof", b"two"), mp4(b"mdat", b"2222")].concat();
        let all = [
            header.clone(),
            mp4(b"styp", b"x"),
            mp4(b"sidx", b"y"),
            first.clone(),
            second.clone(),
        ]
        .concat();
        for step in [1, 7, 20, all.len()] {
            assert_eq!(
                split(false, &all, step),
                [
                    Piece::Header {
                        header: header.clone(),
                        opens: header.clone(),
                        duration: Some(2.5)
                    },
                    Piece::Media(first.clone()),
                    Piece::Media(second.clone()),
                ],
                "in steps of {step}"
            );
        }
    }

    #[test]
    fn finds_the_blocks_of_a_webm_wherever_it_is_cut() {
        let info = webm(INFO, &webm(DURATION, &2500f32.to_be_bytes()));
        let head = webm(EBML, b"webm");
        let tracks = webm(TRACKS, b"t");
        let block = |name: &[u8]| webm(SIMPLE_BLOCK, name);
        let known = webm(
            CLUSTER,
            &[webm(TIME, &[1]), block(b"a"), block(b"b")].concat(),
        );
        let open = [
            CLUSTER.to_be_bytes().to_vec(),
            vec![0xFF],
            webm(TIME, &[2]),
            block(b"c"),
        ]
        .concat();
        let all = [
            head,
            SEGMENT.to_be_bytes().to_vec(),
            vec![0xFF],
            webm(0x114D_9B74, b"seek"),
            info,
            tracks,
            known,
            open.clone(),
            open,
        ]
        .concat();
        for step in [1, 5, all.len()] {
            let pieces = split(true, &all, step);
            assert!(matches!(
                &pieces[0],
                Piece::Header { duration: Some(duration), .. } if *duration == 2.5
            ));
            // However it is cut, every block comes out once, after its time.
            let media: Vec<u8> = pieces[1..]
                .iter()
                .flat_map(|piece| match piece {
                    Piece::Media(media) => media[12..].to_vec(),
                    Piece::Header { .. } => panic!("a second header"),
                })
                .collect();
            let names: Vec<u8> = media
                .windows(3)
                .filter(|it| it[0] == 0xA3 && it[1] == 0x81)
                .map(|it| it[2])
                .collect();
            assert_eq!(names, b"abcc", "in steps of {step}");
        }
    }

    #[test]
    fn refuses_what_is_neither() {
        let mut splitter = Splitter::new(false);
        splitter.push(b"<!DOCTYPE html><html>");
        assert_eq!(splitter.next(), Err(Damaged));
        let mut splitter = Splitter::new(true);
        splitter.push(&[0; 16]);
        assert_eq!(splitter.next(), Err(Damaged));
    }
}
