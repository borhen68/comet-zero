/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] A new file. The media itself is in `comet_media::pieces`.

use std::cell::{Cell, RefCell};
use std::ops::Range;
use std::sync::Arc;

use comet_media::pieces::{self, Level, Source};
use dom_struct::dom_struct;
use js::context::JSContext;
use js::rust::HandleObject;
use script_bindings::reflector::reflect_dom_object_with_proto;

use crate::dom::bindings::codegen::Bindings::MediaSourceBinding::{
    EndOfStreamError, MediaSourceMethods, ReadyState,
};
use crate::dom::bindings::error::{Error, ErrorResult, Fallible};
use crate::dom::bindings::num::Finite;
use crate::dom::bindings::root::{Dom, DomRoot, MutNullableDom};
use crate::dom::bindings::str::DOMString;
use crate::dom::eventtarget::EventTarget;
use crate::dom::html::htmlmediaelement::HTMLMediaElement;
use crate::dom::media::sourcebuffer::SourceBuffer;
use crate::dom::media::sourcebufferlist::{SourceBufferList, queue_event};
use crate::dom::window::Window;

/// <https://w3c.github.io/media-source/#mediasource>
#[dom_struct]
pub(crate) struct MediaSource {
    eventtarget: EventTarget,
    #[no_trace]
    #[ignore_malloc_size_of = "Shared with the player"]
    source: RefCell<Arc<Source>>,
    source_buffers: Dom<SourceBufferList>,
    active_source_buffers: Dom<SourceBufferList>,
    ready_state: Cell<ReadyState>,
    duration: Cell<f64>,
    media_element: MutNullableDom<HTMLMediaElement>,
}

impl MediaSource {
    fn new(
        cx: &mut JSContext,
        window: &Window,
        proto: Option<HandleObject>,
    ) -> DomRoot<MediaSource> {
        let source_buffers = SourceBufferList::new(cx, window);
        let active_source_buffers = SourceBufferList::new(cx, window);
        let media_source = MediaSource {
            eventtarget: EventTarget::new_inherited(),
            source: RefCell::new(Source::new()),
            source_buffers: Dom::from_ref(&*source_buffers),
            active_source_buffers: Dom::from_ref(&*active_source_buffers),
            ready_state: Cell::new(ReadyState::Closed),
            duration: Cell::new(f64::NAN),
            media_element: Default::default(),
        };
        reflect_dom_object_with_proto(cx, Box::new(media_source), window, proto)
    }

    pub(crate) fn source(&self) -> Arc<Source> {
        self.source.borrow().clone()
    }

    pub(crate) fn media_element(&self) -> Option<DomRoot<HTMLMediaElement>> {
        self.media_element.get()
    }

    pub(crate) fn duration(&self) -> f64 {
        self.duration.get()
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.ready_state.get() == ReadyState::Closed
    }

    pub(crate) fn has_ended(&self) -> bool {
        self.ready_state.get() == ReadyState::Ended
    }

    /// <https://w3c.github.io/media-source/#mediasource-attach>
    pub(crate) fn attach(&self, element: &HTMLMediaElement) {
        self.media_element.set(Some(element));
        self.ready_state.set(ReadyState::Open);
        queue_event(self, "sourceopen");
    }

    /// <https://w3c.github.io/media-source/#mediasource-detach>
    pub(crate) fn detach(&self) {
        self.media_element.set(None);
        if self.is_closed() {
            return;
        }
        self.ready_state.set(ReadyState::Closed);
        self.duration.set(f64::NAN);
        for buffer in self.source_buffers.all() {
            buffer.let_go();
        }
        self.active_source_buffers.clear();
        self.source_buffers.clear();
        *self.source.borrow_mut() = Source::new();
        queue_event(self, "sourceclose");
    }

    /// Appending, removing and the like open the source again after its end.
    pub(crate) fn reopen(&self) {
        if self.has_ended() {
            self.ready_state.set(ReadyState::Open);
            self.source().set_ended(false);
            queue_event(self, "sourceopen");
        }
    }

    pub(crate) fn activate(&self, buffer: &SourceBuffer) {
        self.active_source_buffers.add(buffer);
    }

    fn is_updating(&self) -> bool {
        self.source_buffers
            .all()
            .iter()
            .any(|buffer| buffer.is_updating())
    }

    /// <https://w3c.github.io/media-source/#duration-change-algorithm>
    pub(crate) fn change_duration(&self, duration: f64) {
        let duration = duration.max(self.source().end().unwrap_or(0.0));
        if duration == self.duration.get() {
            return;
        }
        self.duration.set(duration);
        self.source()
            .set_duration(duration.is_finite().then_some(duration));
        if let Some(element) = self.media_element.get() {
            element.media_source_duration_changed();
        }
    }

    /// <https://w3c.github.io/media-source/#end-of-stream-algorithm>
    pub(crate) fn end(&self, cx: &mut JSContext, error: Option<EndOfStreamError>) {
        self.ready_state.set(ReadyState::Ended);
        queue_event(self, "sourceended");
        match error {
            None => {
                if let Some(end) = self.source().end() {
                    self.duration.set(f64::NAN);
                    self.change_duration(end);
                }
                self.source().set_ended(true);
            }
            Some(error) => {
                if let Some(element) = self.media_element.get() {
                    element.media_source_failed(cx, error == EndOfStreamError::Network);
                }
            }
        }
    }

    fn set_live(&self, live: Option<Range<f64>>) -> ErrorResult {
        if self.ready_state.get() != ReadyState::Open {
            return Err(Error::InvalidState(None));
        }
        self.source().set_live(live);
        Ok(())
    }
}

impl MediaSourceMethods<crate::DomTypeHolder> for MediaSource {
    /// <https://w3c.github.io/media-source/#dom-mediasource-constructor>
    fn Constructor(
        cx: &mut JSContext,
        window: &Window,
        proto: Option<HandleObject>,
    ) -> DomRoot<MediaSource> {
        MediaSource::new(cx, window, proto)
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-istypesupported>
    fn IsTypeSupported(_: &Window, kind: DOMString) -> bool {
        pieces::supports(&kind.str())
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-sourcebuffers>
    fn SourceBuffers(&self) -> DomRoot<SourceBufferList> {
        DomRoot::from_ref(&*self.source_buffers)
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-activesourcebuffers>
    fn ActiveSourceBuffers(&self) -> DomRoot<SourceBufferList> {
        DomRoot::from_ref(&*self.active_source_buffers)
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-readystate>
    fn ReadyState(&self) -> ReadyState {
        self.ready_state.get()
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-duration>
    fn Duration(&self) -> f64 {
        self.duration.get()
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-duration>
    fn SetDuration(&self, duration: f64) -> ErrorResult {
        if duration.is_nan() || duration < 0.0 {
            return Err(Error::Type(c"The duration must not be negative".into()));
        }
        if self.ready_state.get() != ReadyState::Open || self.is_updating() {
            return Err(Error::InvalidState(None));
        }
        self.change_duration(duration);
        Ok(())
    }

    // https://w3c.github.io/media-source/#dom-mediasource-onsourceopen
    event_handler!(sourceopen, GetOnsourceopen, SetOnsourceopen);

    // https://w3c.github.io/media-source/#dom-mediasource-onsourceended
    event_handler!(sourceended, GetOnsourceended, SetOnsourceended);

    // https://w3c.github.io/media-source/#dom-mediasource-onsourceclose
    event_handler!(sourceclose, GetOnsourceclose, SetOnsourceclose);

    /// <https://w3c.github.io/media-source/#dom-mediasource-addsourcebuffer>
    fn AddSourceBuffer(
        &self,
        cx: &mut JSContext,
        kind: DOMString,
    ) -> Fallible<DomRoot<SourceBuffer>> {
        if kind.is_empty() {
            return Err(Error::Type(c"The type must not be empty".into()));
        }
        if !pieces::supports(&kind.str()) {
            return Err(Error::NotSupported(None));
        }
        let source = self.source();
        // The player has chosen what to play by then.
        if source.level() >= Level::Metadata {
            return Err(Error::QuotaExceeded {
                quota: None,
                requested: None,
            });
        }
        if self.ready_state.get() != ReadyState::Open {
            return Err(Error::InvalidState(None));
        }
        let window = self.owner_window();
        let buffer = SourceBuffer::new(cx, &window, self, source.add(&kind.str()));
        self.source_buffers.add(&buffer);
        Ok(buffer)
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-removesourcebuffer>
    fn RemoveSourceBuffer(&self, buffer: &SourceBuffer) -> ErrorResult {
        if !self.source_buffers.contains(buffer) {
            return Err(Error::NotFound(None));
        }
        buffer.let_go();
        self.active_source_buffers.remove(buffer);
        self.source_buffers.remove(buffer);
        self.source().drop_buffer(buffer.pieces());
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-endofstream>
    fn EndOfStream(&self, cx: &mut JSContext, error: Option<EndOfStreamError>) -> ErrorResult {
        if self.ready_state.get() != ReadyState::Open || self.is_updating() {
            return Err(Error::InvalidState(None));
        }
        self.end(cx, error);
        Ok(())
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-setliveseekablerange>
    fn SetLiveSeekableRange(&self, start: Finite<f64>, end: Finite<f64>) -> ErrorResult {
        if *start < 0.0 || *start > *end {
            return Err(Error::Type(c"The range is not valid".into()));
        }
        self.set_live(Some(*start..*end))
    }

    /// <https://w3c.github.io/media-source/#dom-mediasource-clearliveseekablerange>
    fn ClearLiveSeekableRange(&self) -> ErrorResult {
        self.set_live(None)
    }
}

impl MediaSource {
    fn owner_window(&self) -> DomRoot<Window> {
        use crate::dom::bindings::reflector::DomGlobal;
        DomRoot::from_ref(self.global().as_window())
    }
}
