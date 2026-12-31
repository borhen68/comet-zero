//! Connects the players and Web Audio to Servo.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Weak, mpsc};

use servo_base::generic_channel::GenericCallback;
use servo_media::{Backend as MediaBackend, SupportsMediaType};
use servo_media_audio::context::{AudioContext, AudioContextOptions};
use servo_media_audio::decoder::AudioDecoder;
use servo_media_audio::sink::AudioSinkError;
use servo_media_audio::{AudioBackend, AudioStreamReader};
use servo_media_dummy::DummyBackend;
use servo_media_player::audio::AudioRenderer;
use servo_media_player::context::PlayerGLContext;
use servo_media_player::video::VideoFrameRenderer;
use servo_media_player::{Player, PlayerEvent, StreamType};
use servo_media_streams::capture::MediaTrackConstraintSet;
use servo_media_streams::device_monitor::MediaDeviceMonitor;
use servo_media_streams::registry::MediaStreamId;
use servo_media_streams::{MediaOutput, MediaSocket, MediaStreamType};
use servo_media_traits::{ClientContextId, MediaInstance};
use servo_media_webrtc::{WebRtcController, WebRtcSignaller};

use crate::player::{CometPlayer, Shared};
use crate::web_audio::{FileDecoder, Sink, made_for};
use crate::{kinds, pieces};

#[derive(Default)]
pub struct Backend {
    /// What each page plays, so that a page can be silenced as a whole.
    pages: Mutex<HashMap<ClientContextId, Vec<Playing>>>,
}

enum Playing {
    Media(Weak<Shared>),
    Context(Weak<Mutex<AudioContext>>),
}

impl Playing {
    fn is_gone(&self) -> bool {
        match self {
            Self::Media(media) => media.strong_count() == 0,
            Self::Context(context) => context.strong_count() == 0,
        }
    }
}

impl Backend {
    fn pages(&self) -> MutexGuard<'_, HashMap<ClientContextId, Vec<Playing>>> {
        self.pages
            .lock()
            .unwrap_or_else(|broken| broken.into_inner())
    }

    fn remember(&self, page: &ClientContextId, playing: Playing) {
        let mut pages = self.pages();
        pages.retain(|_, playing| {
            playing.retain(|playing| !playing.is_gone());
            !playing.is_empty()
        });
        pages.entry(*page).or_default().push(playing);
    }

    fn each(
        &self,
        page: &ClientContextId,
        media: impl Fn(&Shared),
        context: impl Fn(&AudioContext),
    ) {
        for playing in self.pages().get(page).into_iter().flatten() {
            match playing {
                Playing::Media(it) => {
                    if let Some(it) = it.upgrade() {
                        media(&it);
                    }
                }
                Playing::Context(it) => {
                    if let Some(it) = it.upgrade() {
                        context(&it.lock().unwrap_or_else(|broken| broken.into_inner()));
                    }
                }
            }
        }
    }
}

impl MediaBackend for Backend {
    fn create_player(
        &self,
        page: &ClientContextId,
        _: StreamType,
        events: GenericCallback<PlayerEvent>,
        renderer: Option<Arc<Mutex<dyn VideoFrameRenderer>>>,
        _: Option<Arc<Mutex<dyn AudioRenderer>>>,
        _: Box<dyn PlayerGLContext>,
    ) -> Arc<Mutex<dyn Player>> {
        let player = CometPlayer::new(*page, events, renderer, pieces::next_to_play());
        self.remember(page, Playing::Media(Arc::downgrade(player.shared())));
        Arc::new(Mutex::new(player))
    }

    fn create_audio_context(
        &self,
        page: &ClientContextId,
        options: AudioContextOptions,
    ) -> Result<Arc<Mutex<AudioContext>>, AudioSinkError> {
        static NEXT: AtomicUsize = AtomicUsize::new(1);
        // Nobody listens, which Servo takes for an answer.
        let (shut_down, _) = mpsc::channel();
        let shut_down = Arc::new(Mutex::new(shut_down));
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let context = made_for(*page, || {
            AudioContext::new::<Self>(id, page, shut_down, options)
        })?;
        let context = Arc::new(Mutex::new(context));
        self.remember(page, Playing::Context(Arc::downgrade(&context)));
        Ok(context)
    }

    fn can_play_type(&self, kind: &str) -> SupportsMediaType {
        kinds::support(kind)
    }

    fn mute(&self, page: &ClientContextId, muted: bool) {
        self.each(
            page,
            |media| media.set_tab_muted(muted),
            |context| {
                let _ = context.mute(muted);
            },
        );
    }

    fn suspend(&self, page: &ClientContextId) {
        self.each(
            page,
            |media| media.set_suspended(true),
            |context| {
                let _ = MediaInstance::suspend(context);
            },
        );
    }

    fn resume(&self, page: &ClientContextId) {
        self.each(
            page,
            |media| media.set_suspended(false),
            |context| {
                let _ = MediaInstance::resume(context);
            },
        );
    }

    // Cameras, microphones and calls: not yet.

    fn create_audiostream(&self) -> MediaStreamId {
        DummyBackend.create_audiostream()
    }

    fn create_videostream(&self) -> MediaStreamId {
        DummyBackend.create_videostream()
    }

    fn create_stream_output(&self) -> Box<dyn MediaOutput> {
        DummyBackend.create_stream_output()
    }

    fn create_stream_and_socket(
        &self,
        kind: MediaStreamType,
    ) -> (Box<dyn MediaSocket>, MediaStreamId) {
        DummyBackend.create_stream_and_socket(kind)
    }

    fn create_audioinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }

    fn create_videoinput_stream(&self, _: MediaTrackConstraintSet) -> Option<MediaStreamId> {
        None
    }

    fn create_webrtc(&self, signaller: Box<dyn WebRtcSignaller>) -> WebRtcController {
        DummyBackend.create_webrtc(signaller)
    }

    fn get_device_monitor(&self) -> Box<dyn MediaDeviceMonitor> {
        DummyBackend.get_device_monitor()
    }
}

impl AudioBackend for Backend {
    type Sink = Sink;

    fn make_decoder() -> Box<dyn AudioDecoder> {
        Box::new(FileDecoder)
    }

    fn make_sink() -> Result<Self::Sink, AudioSinkError> {
        Ok(Sink::default())
    }

    fn make_streamreader(
        id: MediaStreamId,
        sample_rate: f32,
    ) -> Result<Box<dyn AudioStreamReader + Send>, AudioSinkError> {
        DummyBackend::make_streamreader(id, sample_rate)
    }
}
