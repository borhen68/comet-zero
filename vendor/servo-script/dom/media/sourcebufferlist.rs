/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] A new file.

use dom_struct::dom_struct;
use js::context::JSContext;
use script_bindings::cell::DomRefCell;
use script_bindings::reflector::reflect_dom_object;
use stylo_atoms::Atom;

use crate::dom::bindings::codegen::Bindings::SourceBufferListBinding::SourceBufferListMethods;
use crate::dom::bindings::inheritance::Castable;
use crate::dom::bindings::refcounted::Trusted;
use crate::dom::bindings::reflector::DomGlobal;
use crate::dom::bindings::root::{Dom, DomRoot};
use crate::dom::eventtarget::EventTarget;
use crate::dom::media::sourcebuffer::SourceBuffer;
use crate::dom::window::Window;

/// Fires an event at `target` from a task.
pub(crate) fn queue_event<T>(target: &T, name: &'static str)
where
    T: Castable + DomGlobal + script_bindings::reflector::DomObject + 'static,
    T: script_bindings::conversions::DerivedFrom<EventTarget>,
{
    let trusted = Trusted::new(target);
    target
        .global()
        .task_manager()
        .media_element_task_source()
        .queue(task!(media_source_event: move |cx| {
            let target = trusted.root();
            target.upcast::<EventTarget>().fire_event(cx, Atom::from(name));
        }));
}

/// <https://w3c.github.io/media-source/#sourcebufferlist>
#[dom_struct]
pub(crate) struct SourceBufferList {
    eventtarget: EventTarget,
    buffers: DomRefCell<Vec<Dom<SourceBuffer>>>,
}

impl SourceBufferList {
    pub(crate) fn new(cx: &mut JSContext, window: &Window) -> DomRoot<SourceBufferList> {
        let list = SourceBufferList {
            eventtarget: EventTarget::new_inherited(),
            buffers: DomRefCell::new(Vec::new()),
        };
        reflect_dom_object(cx, Box::new(list), window)
    }

    pub(crate) fn all(&self) -> Vec<DomRoot<SourceBuffer>> {
        let buffers = self.buffers.borrow();
        buffers
            .iter()
            .map(|buffer| DomRoot::from_ref(&**buffer))
            .collect()
    }

    pub(crate) fn contains(&self, buffer: &SourceBuffer) -> bool {
        self.buffers.borrow().iter().any(|it| &**it == buffer)
    }

    pub(crate) fn add(&self, buffer: &SourceBuffer) {
        if self.contains(buffer) {
            return;
        }
        self.buffers.borrow_mut().push(Dom::from_ref(buffer));
        queue_event(self, "addsourcebuffer");
    }

    pub(crate) fn remove(&self, buffer: &SourceBuffer) {
        if !self.contains(buffer) {
            return;
        }
        self.buffers.borrow_mut().retain(|it| &**it != buffer);
        queue_event(self, "removesourcebuffer");
    }

    pub(crate) fn clear(&self) {
        if self.buffers.borrow().is_empty() {
            return;
        }
        self.buffers.borrow_mut().clear();
        queue_event(self, "removesourcebuffer");
    }
}

impl SourceBufferListMethods<crate::DomTypeHolder> for SourceBufferList {
    /// <https://w3c.github.io/media-source/#dom-sourcebufferlist-length>
    fn Length(&self) -> u32 {
        self.buffers.borrow().len() as u32
    }

    /// <https://w3c.github.io/media-source/#dfn-sourcebufferlist-getter>
    fn IndexedGetter(&self, index: u32) -> Option<DomRoot<SourceBuffer>> {
        let buffers = self.buffers.borrow();
        buffers
            .get(index as usize)
            .map(|buffer| DomRoot::from_ref(&**buffer))
    }

    // https://w3c.github.io/media-source/#dom-sourcebufferlist-onaddsourcebuffer
    event_handler!(addsourcebuffer, GetOnaddsourcebuffer, SetOnaddsourcebuffer);

    // https://w3c.github.io/media-source/#dom-sourcebufferlist-onremovesourcebuffer
    event_handler!(
        removesourcebuffer,
        GetOnremovesourcebuffer,
        SetOnremovesourcebuffer
    );
}
