/* This Source Code Form is subject to the terms of the Mozilla Public
 * License, v. 2.0. If a copy of the MPL was not distributed with this
 * file, You can obtain one at https://mozilla.org/MPL/2.0/. */

//! [Comet Zero patch] Which pages make sound, silencing them, and whether they may begin
//! without being asked. This covers media elements and Web Audio alike.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, MutexGuard};

use net_traits::pub_domains::is_same_site;
use servo_base::id::PipelineId;
use servo_constellation_traits::{
    LoadData, LoadOrigin, ScriptToConstellationChan, ScriptToConstellationMessage,
};
use servo_media::{ClientContextId, ServoMedia};
use servo_url::ImmutableOrigin;

use crate::dom::window::Window;

/// The pages of this process that have something to play. The media backend finds out on its
/// own threads what can be heard, so this is not part of the DOM.
static PAGES: LazyLock<Mutex<HashMap<ClientContextId, ScriptToConstellationChan>>> =
    LazyLock::new(Default::default);

fn pages() -> MutexGuard<'static, HashMap<ClientContextId, ScriptToConstellationChan>> {
    PAGES.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn media_id(pipeline_id: PipelineId) -> ClientContextId {
    ClientContextId::build(pipeline_id.namespace_id.0, pipeline_id.index.0.get())
}

/// Call this after giving a page something new to play sound with.
pub(crate) fn page_can_play(window: &Window) {
    let id = media_id(window.pipeline_id());
    let chan = window.as_global_scope().script_to_constellation_chan();
    pages().insert(id, chan.clone());
    if window.webview_state().muted.get() {
        ServoMedia::get().mute(&id, true);
    }
}

pub(crate) fn mute_page(pipeline_id: PipelineId, muted: bool) {
    ServoMedia::get().mute(&media_id(pipeline_id), muted);
}

pub(crate) fn page_left(pipeline_id: PipelineId) {
    pages().remove(&media_id(pipeline_id));
}

/// For the media backend: a page has begun or stopped making sound.
pub fn sound_changed(page: ClientContextId, sounding: bool) {
    if let Some(chan) = pages().get(&page) {
        let _ = chan.send(ScriptToConstellationMessage::SoundChanged(sounding));
    }
}

/// Whether a click or key press on the page before this one counts for this one too. It does
/// if it led to another page of the same site, or to a frame that was given `autoplay`.
pub(crate) fn was_asked_for(load_data: &LoadData, is_frame: bool, origin: &ImmutableOrigin) -> bool {
    load_data.has_transient_activation &&
        (is_frame ||
            matches!(&load_data.load_origin, LoadOrigin::Script(initiator)
                if is_same_site(initiator.immutable(), origin)))
}
