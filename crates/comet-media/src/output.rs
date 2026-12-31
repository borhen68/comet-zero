//! Mixes everything that makes sound in this process and plays it.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SizedSample};
use servo_media_traits::ClientContextId;

use crate::clock::Clock;

/// How long to keep the sound card after the last sound.
const LINGER: Duration = Duration::from_secs(4);
/// How often to pretend to play when there is no sound card.
const PRETEND: Duration = Duration::from_millis(20);
const FALLBACK_RATE: u32 = 48_000;
/// Softer than this is silence.
const AUDIBLE: f32 = 0.0005;
/// How long a page may pause before it counts as silent.
const HUSH: Duration = Duration::from_millis(1500);

/// One thing that makes sound. Its samples are stereo.
pub struct Voice {
    page: ClientContextId,
    state: Mutex<VoiceState>,
    rate: u32,
    clock: Option<Arc<Clock>>,
    /// Called from the sound card's thread when little is left to play.
    hungry: Option<(usize, Box<dyn Fn() + Send + Sync>)>,
}

#[derive(Default)]
struct VoiceState {
    queue: VecDeque<Segment>,
    frames: usize,
    turn: u64,
    playing: bool,
    gain: f32,
    /// Follows `gain`, because a sudden change clicks.
    heard_gain: f32,
    /// How far between two frames, if the sound card runs at another rate.
    between: f64,
    /// When this was last loud enough to hear.
    last_heard: Option<Instant>,
}

struct Segment {
    /// When its first frame belongs in the media, and how long a frame lasts there.
    start: f64,
    step: f64,
    samples: Vec<f32>,
    at: usize,
}

impl VoiceState {
    fn front(&self) -> Option<[f32; 2]> {
        let segment = self.queue.front()?;
        let at = segment.at * 2;
        Some([segment.samples[at], segment.samples[at + 1]])
    }

    fn advance(&mut self) {
        let Some(segment) = self.queue.front_mut() else {
            return;
        };
        segment.at += 1;
        self.frames -= 1;
        if segment.at * 2 >= segment.samples.len() {
            self.queue.pop_front();
        }
    }
}

impl Voice {
    fn lock(&self) -> MutexGuard<'_, VoiceState> {
        self.state
            .lock()
            .unwrap_or_else(|broken| broken.into_inner())
    }

    /// Adds sound, unless [`Voice::clear`] has moved on to another turn.
    pub fn push(&self, turn: u64, start: f64, step: f64, samples: Vec<f32>) {
        let mut state = self.lock();
        if samples.len() < 2 || state.turn != turn {
            return;
        }
        state.frames += samples.len() / 2;
        state.queue.push_back(Segment {
            start,
            step,
            samples,
            at: 0,
        });
    }

    pub fn clear(&self, turn: u64) {
        let mut state = self.lock();
        state.queue.clear();
        state.frames = 0;
        state.between = 0.0;
        state.turn = turn;
    }

    pub fn queued_frames(&self) -> usize {
        self.lock().frames
    }

    pub fn queued_seconds(&self) -> f64 {
        self.queued_frames() as f64 / f64::from(self.rate)
    }

    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn set_gain(&self, gain: f64) {
        self.lock().gain = gain.clamp(0.0, 1.0) as f32;
    }

    pub fn set_playing(&self, playing: bool) {
        self.lock().playing = playing;
        if playing {
            let _ = Output::get().wake.lock().map(|wake| wake.send(()));
        }
    }

    fn is_playing(&self) -> bool {
        self.lock().playing
    }

    fn was_just_heard(&self) -> bool {
        self.lock().last_heard.is_some_and(|at| at.elapsed() < HUSH)
    }

    /// Adds this voice to `mix`, which is stereo at `rate`. It will be heard
    /// after `latency` seconds.
    fn mix(&self, mix: &mut [f32], rate: u32, latency: f64) {
        let mut state = self.lock();
        if !state.playing {
            return;
        }
        if let (Some(clock), Some(segment)) = (&self.clock, state.queue.front()) {
            let media = segment.start + segment.at as f64 * segment.step;
            clock.lead(media - latency * segment.step * f64::from(self.rate));
        }
        let frames = (mix.len() / 2).max(1);
        let change = (state.gain - state.heard_gain) / frames as f32;
        let step = f64::from(self.rate) / f64::from(rate);
        let mut loudest = 0.0f32;
        for out in mix.as_chunks_mut::<2>().0 {
            state.heard_gain += change;
            let Some(frame) = state.front() else {
                break;
            };
            let gain = state.heard_gain;
            out[0] += frame[0] * gain;
            out[1] += frame[1] * gain;
            loudest = loudest.max(frame[0].abs().max(frame[1].abs()) * gain);
            state.between += step;
            while state.between >= 1.0 {
                state.between -= 1.0;
                state.advance();
            }
        }
        state.heard_gain = state.gain;
        if loudest > AUDIBLE {
            state.last_heard = Some(Instant::now());
        }
        let left = state.frames;
        drop(state);
        if let Some((enough, hungry)) = &self.hungry
            && left < *enough
        {
            hungry();
        }
    }
}

type Voices = Arc<Mutex<Vec<Weak<Voice>>>>;

static ON_SOUND: OnceLock<fn(ClientContextId, bool)> = OnceLock::new();

pub fn tell_of_sound(listener: fn(ClientContextId, bool)) {
    let _ = ON_SOUND.set(listener);
}

pub struct Output {
    voices: Voices,
    wake: Mutex<Sender<()>>,
    rate: u32,
}

impl Output {
    pub fn get() -> &'static Self {
        static OUTPUT: OnceLock<Output> = OnceLock::new();
        OUTPUT.get_or_init(|| {
            let voices = Voices::default();
            let (wake, woken) = mpsc::channel();
            let rate = cpal::default_host()
                .default_output_device()
                .and_then(|device| device.default_output_config().ok())
                .map_or(FALLBACK_RATE, |config| config.sample_rate());
            let playing = voices.clone();
            std::thread::Builder::new()
                .name("sound".into())
                .spawn(move || run(&playing, &woken))
                .expect("a thread for sound");
            Self {
                voices,
                wake: Mutex::new(wake),
                rate,
            }
        })
    }

    /// The rate at which the sound card runs, which saves converting.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn voice(
        &self,
        page: ClientContextId,
        rate: u32,
        clock: Option<Arc<Clock>>,
        hungry: Option<(usize, Box<dyn Fn() + Send + Sync>)>,
    ) -> Arc<Voice> {
        let voice = Arc::new(Voice {
            page,
            state: Mutex::new(VoiceState {
                gain: 1.0,
                heard_gain: 1.0,
                ..VoiceState::default()
            }),
            rate,
            clock,
            hungry,
        });
        lock(&self.voices).push(Arc::downgrade(&voice));
        voice
    }
}

fn lock(voices: &Voices) -> MutexGuard<'_, Vec<Weak<Voice>>> {
    voices.lock().unwrap_or_else(|broken| broken.into_inner())
}

fn mix(voices: &Voices, into: &mut [f32], rate: u32, latency: f64) {
    into.fill(0.0);
    for voice in lock(voices).iter().filter_map(Weak::upgrade) {
        voice.mix(into, rate, latency);
    }
}

fn run(voices: &Voices, woken: &Receiver<()>) {
    let mut stream: Option<(cpal::Stream, Arc<AtomicBool>)> = None;
    let mut last_sound = Instant::now();
    let mut last_try: Option<Instant> = None;
    let mut last_pretend = Instant::now();
    let mut scratch = Vec::new();
    let mut loud = HashSet::new();
    loop {
        let playing = {
            let mut voices = lock(voices);
            voices.retain(|voice| voice.strong_count() > 0);
            let voices: Vec<_> = voices.iter().filter_map(Weak::upgrade).collect();
            let now_loud = voices.iter().filter(|voice| voice.was_just_heard());
            tell_changes(&mut loud, now_loud.map(|voice| voice.page).collect());
            voices.iter().any(|voice| voice.is_playing())
        };
        if playing {
            last_sound = Instant::now();
        }
        let lost = |(_, lost): &(cpal::Stream, Arc<AtomicBool>)| lost.load(Ordering::Relaxed);
        if stream.as_ref().is_some_and(lost) || last_sound.elapsed() > LINGER {
            stream = None;
        }
        if playing && stream.is_none() && last_try.is_none_or(|at| at.elapsed().as_secs() >= 1) {
            last_try = Some(Instant::now());
            match open(voices) {
                Ok(opened) => {
                    stream = Some(opened);
                    last_try = None;
                }
                Err(error) => log::warn!("no sound: {error}"),
            }
            last_pretend = Instant::now();
        }
        let wait = match (&stream, playing) {
            // Media has to go on even if nobody can hear it.
            (None, true) => {
                let passed = last_pretend.elapsed().as_secs_f64().min(0.2);
                last_pretend = Instant::now();
                scratch.resize((passed * f64::from(FALLBACK_RATE)) as usize * 2, 0.0);
                mix(voices, &mut scratch, FALLBACK_RATE, 0.0);
                PRETEND
            }
            (Some(_), _) => Duration::from_millis(250),
            (None, false) if !loud.is_empty() => Duration::from_millis(250),
            (None, false) => Duration::from_secs(3600),
        };
        if woken.recv_timeout(wait) == Err(RecvTimeoutError::Disconnected) {
            return;
        }
    }
}

fn tell_changes(loud: &mut HashSet<ClientContextId>, now: HashSet<ClientContextId>) {
    if let Some(tell) = ON_SOUND.get() {
        for page in loud.symmetric_difference(&now) {
            tell(*page, now.contains(page));
        }
    }
    *loud = now;
}

fn open(voices: &Voices) -> Result<(cpal::Stream, Arc<AtomicBool>), String> {
    let device = cpal::default_host()
        .default_output_device()
        .ok_or("there is no sound card")?;
    let config = device
        .default_output_config()
        .map_err(|error| error.to_string())?;
    let format = config.sample_format();
    let config = config.config();
    let lost = Arc::new(AtomicBool::new(false));
    let stream = match format {
        cpal::SampleFormat::F32 => build::<f32>(&device, config, voices, &lost),
        cpal::SampleFormat::I16 => build::<i16>(&device, config, voices, &lost),
        cpal::SampleFormat::I32 => build::<i32>(&device, config, voices, &lost),
        other => return Err(format!("the sound card wants {other}")),
    }
    .and_then(|stream| stream.play().map(|()| stream))
    .map_err(|error| error.to_string())?;
    Ok((stream, lost))
}

fn build<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    voices: &Voices,
    lost: &Arc<AtomicBool>,
) -> Result<cpal::Stream, cpal::Error> {
    let voices = voices.clone();
    let lost = lost.clone();
    let channels = usize::from(config.channels.max(1));
    let rate = config.sample_rate;
    let mut stereo = Vec::new();
    device.build_output_stream(
        config,
        move |out: &mut [T], info: &cpal::OutputCallbackInfo| {
            let time = info.timestamp();
            let latency = time.playback.duration_since(time.callback);
            stereo.resize(out.len() / channels * 2, 0.0);
            mix(&voices, &mut stereo, rate, latency.as_secs_f64().min(0.5));
            for (out, sound) in out.chunks_mut(channels).zip(stereo.as_chunks::<2>().0) {
                let [left, right] = sound.map(|sample| sample.clamp(-1.0, 1.0));
                if channels == 1 {
                    out[0] = T::from_sample((left + right) / 2.0);
                    continue;
                }
                out.fill(T::EQUILIBRIUM);
                out[0] = T::from_sample(left);
                out[1] = T::from_sample(right);
            }
        },
        move |error| match error.kind() {
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
                log::debug!("sound: {error}");
            }
            _ => {
                log::warn!("sound: {error}");
                lost.store(true, Ordering::Relaxed);
            }
        },
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn voice(rate: u32, clock: Option<Arc<Clock>>) -> Voice {
        Voice {
            page: ClientContextId::build(1, 1),
            state: Mutex::new(VoiceState {
                playing: true,
                gain: 1.0,
                heard_gain: 1.0,
                ..VoiceState::default()
            }),
            rate,
            clock,
            hungry: None,
        }
    }

    #[test]
    fn voices_add_up_and_run_dry_quietly() {
        let (one, two) = (voice(4, None), voice(4, None));
        one.push(0, 0.0, 0.25, vec![0.25; 8]);
        two.push(0, 0.0, 0.25, vec![0.5; 4]);
        let mut out = [0.0; 12];
        one.mix(&mut out, 4, 0.0);
        two.mix(&mut out, 4, 0.0);
        assert_eq!(out[..4], [0.75; 4]);
        assert_eq!(out[4..8], [0.25; 4]);
        assert_eq!(out[8..], [0.0; 4]);
    }

    #[test]
    fn sound_leads_the_clock_and_allows_for_the_delay() {
        let clock = Arc::new(Clock::new());
        clock.set_led(true);
        clock.run(true);
        let voice = voice(100, Some(clock.clone()));
        voice.push(0, 7.0, 0.01, vec![0.0; 200]);
        voice.mix(&mut [0.0; 100], 100, 0.0);
        voice.mix(&mut [0.0; 2], 100, 0.2);
        // Half a second was played, of which the last fifth is still to be heard.
        assert!((clock.now() - 7.3).abs() < 0.05, "{}", clock.now());
    }

    #[test]
    fn only_what_can_be_heard_counts_as_sound() {
        let quiet = voice(4, None);
        quiet.push(0, 0.0, 0.25, vec![0.0; 8]);
        quiet.mix(&mut [0.0; 8], 4, 0.0);
        assert!(!quiet.was_just_heard());

        let muted = voice(4, None);
        muted.set_gain(0.0);
        muted.push(0, 0.0, 0.25, vec![1.0; 16]);
        muted.lock().heard_gain = 0.0;
        muted.mix(&mut [0.0; 8], 4, 0.0);
        assert!(!muted.was_just_heard());

        muted.set_gain(1.0);
        muted.mix(&mut [0.0; 8], 4, 0.0);
        assert!(muted.was_just_heard());
    }

    #[test]
    fn sound_from_before_a_jump_is_not_heard_after_it() {
        let voice = voice(4, None);
        voice.push(0, 0.0, 0.25, vec![1.0; 8]);
        voice.clear(1);
        voice.push(0, 1.0, 0.25, vec![1.0; 8]);
        assert_eq!(voice.queued_frames(), 0);
    }

    #[test]
    fn a_voice_at_half_the_rate_lasts_twice_as_long() {
        let voice = voice(2, None);
        voice.push(0, 0.0, 0.5, vec![1.0; 4]);
        let mut out = [0.0; 12];
        voice.mix(&mut out, 4, 0.0);
        assert_eq!(out.iter().filter(|s| **s > 0.0).count(), 8);
    }
}
