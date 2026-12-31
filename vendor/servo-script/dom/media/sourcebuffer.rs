/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] A new file. The media itself is in `comet_media::pieces`.

use std::cell::Cell;
use std::sync::Arc;

use comet_media::pieces::{Appended, Buffer, Placing};
use dom_struct::dom_struct;
use js::context::JSContext;
use script_bindings::reflector::reflect_dom_object;
use stylo_atoms::Atom;

use crate::dom::bindings::buffer_source::get_buffer_source_slice;
use crate::dom::bindings::codegen::Bindings::MediaSourceBinding::EndOfStreamError;
use crate::dom::bindings::codegen::Bindings::SourceBufferBinding::{
    AppendMode, SourceBufferMethods,
};
use crate::dom::bindings::codegen::UnionTypes::ArrayBufferViewOrArrayBuffer;
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::num::Finite;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::{DomRoot, MutNullableDom};
use crate::dom::bindings::str::DOMString;
use crate::dom::eventtarget::EventTarget;
use crate::dom::media::mediasource::MediaSource;
use crate::dom::media::sourcebufferlist::queue_event;
use crate::dom::timeranges::{TimeRanges, TimeRangesContainer};
use crate::dom::window::Window;

/// <https://w3c.github.io/media-source/#sourcebuffer>
#[dom_struct]
pub(crate) struct SourceBuffer {
    eventtarget: EventTarget,
    /// `None` once it is removed.
    media_source: MutNullableDom<MediaSource>,
    #[no_trace]
    #[ignore_malloc_size_of = "Shared with the player"]
    pieces: Arc<Buffer>,
    mode: Cell<AppendMode>,
    timestamp_offset: Cell<f64>,
    append_window: Cell<(f64, f64)>,
    updating: Cell<bool>,
    removing: Cell<bool>,
    /// Goes up when what is going on is aborted, so that its end is not told.
    operation: Cell<u32>,
}

impl SourceBuffer {
    pub(crate) fn new(
        cx: &mut JSContext,
        window: &Window,
        media_source: &MediaSource,
        pieces: Arc<Buffer>,
    ) -> DomRoot<SourceBuffer> {
        let buffer = SourceBuffer {
            eventtarget: EventTarget::new_inherited(),
            media_source: MutNullableDom::new(Some(media_source)),
            pieces,
            mode: Cell::new(AppendMode::Segments),
            timestamp_offset: Cell::new(0.0),
            append_window: Cell::new((0.0, f64::INFINITY)),
            updating: Cell::new(false),
            removing: Cell::new(false),
            operation: Cell::new(0),
        };
        reflect_dom_object(cx, Box::new(buffer), window)
    }

    pub(crate) fn pieces(&self) -> &Buffer {
        &self.pieces
    }

    pub(crate) fn is_updating(&self) -> bool {
        self.updating.get()
    }

    /// Stops what is going on, and says so.
    fn stop_updating(&self) {
        if self.updating.replace(false) {
            self.operation.set(self.operation.get() + 1);
            queue_event(self, "abort");
            queue_event(self, "updateend");
        }
    }

    /// The media source has no use for it any more.
    pub(crate) fn let_go(&self) {
        self.stop_updating();
        self.media_source.set(None);
    }

    /// What most methods here check first.
    fn idle_source(&self) -> Fallible<DomRoot<MediaSource>> {
        match self.media_source.get() {
            Some(media_source) if !self.updating.get() => Ok(media_source),
            _ => Err(Error::InvalidState(None)),
        }
    }

    fn begin(&self) {
        self.updating.set(true);
        queue_event(self, "updatestart");
    }

    /// Tells the page how it went, from a task, as if it had taken a while.
    fn finish(&self, appended: Option<Result<Appended, &'static str>>) {
        let trusted = Trusted::new(self);
        let operation = self.operation.get();
        self.global()
            .task_manager()
            .media_element_task_source()
            .queue(task!(source_buffer_finished: move |cx| {
                let this = trusted.root();
                if this.operation.get() != operation {
                    return;
                }
                let media_source = this.media_source.get();
                let failed = matches!(appended, Some(Err(_)));
                match (appended, &media_source) {
                    (Some(Ok(appended)), Some(media_source)) => {
                        this.take_news(media_source, &appended);
                    },
                    (Some(Err(why)), _) => log::warn!("a page appended bad media: {why}"),
                    _ => {},
                }
                this.updating.set(false);
                this.removing.set(false);
                let target = this.upcast::<EventTarget>();
                target.fire_event(cx, Atom::from(if failed { "error" } else { "update" }));
                target.fire_event(cx, Atom::from("updateend"));
                if failed && let Some(media_source) = media_source && !media_source.is_closed() {
                    media_source.end(cx, Some(EndOfStreamError::Decode));
                }
            }));
    }

    fn take_news(&self, media_source: &MediaSource, appended: &Appended) {
        if self.mode.get() == AppendMode::Sequence {
            self.timestamp_offset.set(appended.offset);
        }
        if let Some(duration) = appended.first_header {
            if media_source.duration().is_nan() {
                media_source.change_duration(duration.unwrap_or(f64::INFINITY));
            }
            media_source.activate(self);
        }
        if appended.end > media_source.duration() {
            media_source.change_duration(appended.end);
        }
    }
}

impl SourceBufferMethods<crate::DomTypeHolder> for SourceBuffer {
    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-mode>
    fn Mode(&self) -> AppendMode {
        self.mode.get()
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-mode>
    fn SetMode(&self, mode: AppendMode) -> ErrorResult {
        self.idle_source()?.reopen();
        if mode == AppendMode::Sequence {
            self.pieces.start_next_at(None);
        }
        self.mode.set(mode);
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-updating>
    fn Updating(&self) -> bool {
        self.updating.get()
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-buffered>
    fn GetBuffered(&self, cx: &mut JSContext) -> Fallible<DomRoot<TimeRanges>> {
        let media_source = self.media_source.get().ok_or(Error::InvalidState(None))?;
        let mut buffered = TimeRangesContainer::default();
        for range in self.pieces.ranges(media_source.has_ended()) {
            let _ = buffered.add(range.start, range.end);
        }
        Ok(TimeRanges::new(cx, self.global().as_window(), buffered))
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset>
    fn TimestampOffset(&self) -> Finite<f64> {
        Finite::wrap(self.timestamp_offset.get())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-timestampoffset>
    fn SetTimestampOffset(&self, offset: Finite<f64>) -> ErrorResult {
        self.idle_source()?.reopen();
        if self.mode.get() == AppendMode::Sequence {
            self.pieces.start_next_at(Some(*offset));
        }
        self.timestamp_offset.set(*offset);
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart>
    fn AppendWindowStart(&self) -> Finite<f64> {
        Finite::wrap(self.append_window.get().0)
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowstart>
    fn SetAppendWindowStart(&self, start: Finite<f64>) -> ErrorResult {
        self.idle_source()?;
        let (_, end) = self.append_window.get();
        if *start < 0.0 || *start >= end {
            return Err(Error::Type(c"The start must come before the end".into()));
        }
        self.append_window.set((*start, end));
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend>
    fn AppendWindowEnd(&self) -> f64 {
        self.append_window.get().1
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendwindowend>
    fn SetAppendWindowEnd(&self, end: f64) -> ErrorResult {
        self.idle_source()?;
        let (start, _) = self.append_window.get();
        if end.is_nan() || end <= start {
            return Err(Error::Type(c"The end must come after the start".into()));
        }
        self.append_window.set((start, end));
        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-sourcebuffer-onupdatestart
    event_handler!(updatestart, GetOnupdatestart, SetOnupdatestart);

    // https://w3c.github.io/media-source/#dom-sourcebuffer-onupdate
    event_handler!(update, GetOnupdate, SetOnupdate);

    // https://w3c.github.io/media-source/#dom-sourcebuffer-onupdateend
    event_handler!(updateend, GetOnupdateend, SetOnupdateend);

    // https://w3c.github.io/media-source/#dom-sourcebuffer-onerror
    event_handler!(error, GetOnerror, SetOnerror);

    // https://w3c.github.io/media-source/#dom-sourcebuffer-onabort
    event_handler!(abort, GetOnabort, SetOnabort);

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-appendbuffer>
    fn AppendBuffer(&self, cx: &mut JSContext, data: ArrayBufferViewOrArrayBuffer) -> ErrorResult {
        let media_source = self.idle_source()?;
        let element = media_source.media_element();
        if element.is_some_and(|element| element.has_failed()) {
            return Err(Error::InvalidState(None));
        }
        media_source.reopen();
        let source = media_source.source();
        let bytes = get_buffer_source_slice(&data, cx.no_gc());
        if let Err(room) = source.make_room(&self.pieces, bytes.len()) {
            return Err(Error::QuotaExceeded {
                quota: Finite::new(room as f64),
                requested: Finite::new(bytes.len() as f64),
            });
        }

        self.begin();
        let placing = Placing {
            offset: self.timestamp_offset.get(),
            in_sequence: self.mode.get() == AppendMode::Sequence,
            window: self.append_window.get(),
        };
        // Taking a piece apart is quick. Decoding it happens elsewhere.
        let appended = source.append(&self.pieces, bytes, placing);
        if appended.is_err() {
            self.pieces.reset();
        }
        self.finish(Some(appended));
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-abort>
    fn Abort(&self) -> ErrorResult {
        let media_source = self.media_source.get().ok_or(Error::InvalidState(None))?;
        if media_source.is_closed() || media_source.has_ended() || self.removing.get() {
            return Err(Error::InvalidState(None));
        }
        self.stop_updating();
        self.pieces.reset();
        self.append_window.set((0.0, f64::INFINITY));
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-changetype>
    fn ChangeType(&self, kind: DOMString) -> ErrorResult {
        if kind.is_empty() {
            return Err(Error::Type(c"The type must not be empty".into()));
        }
        let media_source = self.idle_source()?;
        if !comet_media::pieces::supports(&kind.str()) {
            return Err(Error::NotSupported(None));
        }
        media_source.reopen();
        self.pieces.change_kind(&kind.str());
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-sourcebuffer-remove>
    fn Remove(&self, start: Finite<f64>, end: f64) -> ErrorResult {
        let media_source = self.idle_source()?;
        // This also refuses when the duration is not known.
        let in_media = *start >= 0.0 && *start <= media_source.duration();
        if !in_media || end.is_nan() || end <= *start {
            return Err(Error::Type(c"The range is not valid".into()));
        }
        media_source.reopen();
        self.begin();
        self.removing.set(true);
        media_source.source().remove(&self.pieces, *start, end);
        self.finish(None);
        Ok(())
    }
}
