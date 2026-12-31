//! Stands in for `pieces` where media does not play yet. No kind of media is
//! supported, so a page never gets as far as using the rest.

use std::ops::Range;
use std::sync::Arc;

pub fn supports(_: &str) -> bool {
    false
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    #[default]
    Nothing,
    Metadata,
    Current,
    Future,
    Enough,
}

#[derive(Clone, Copy, Debug)]
pub struct Placing {
    pub offset: f64,
    pub in_sequence: bool,
    pub window: (f64, f64),
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Appended {
    pub offset: f64,
    pub first_header: Option<Option<f64>>,
    pub end: f64,
}

pub struct Buffer(());

impl Buffer {
    pub fn reset(&self) {}
    pub fn change_kind(&self, _: &str) {}
    pub fn start_next_at(&self, _: Option<f64>) {}
    pub fn ranges(&self, _: bool) -> Vec<Range<f64>> {
        Vec::new()
    }
}

pub struct Source(());

impl Source {
    pub fn new() -> Arc<Self> {
        Arc::new(Self(()))
    }
    pub fn play_next(self: &Arc<Self>) {}
    pub fn add(&self, _: &str) -> Arc<Buffer> {
        Arc::new(Buffer(()))
    }
    pub fn drop_buffer(&self, _: &Buffer) {}
    pub fn make_room(&self, _: &Buffer, _: usize) -> Result<(), usize> {
        Err(0)
    }
    pub fn append(&self, _: &Buffer, _: &[u8], _: Placing) -> Result<Appended, &'static str> {
        Err("media does not play here yet")
    }
    pub fn remove(&self, _: &Buffer, _: f64, _: f64) {}
    pub fn set_ended(&self, _: bool) {}
    pub fn set_duration(&self, _: Option<f64>) {}
    pub fn set_live(&self, _: Option<Range<f64>>) {}
    pub fn level(&self) -> Level {
        Level::Nothing
    }
    pub fn end(&self) -> Option<f64> {
        None
    }
}
