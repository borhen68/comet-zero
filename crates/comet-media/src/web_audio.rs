//! What Web Audio needs from outside: somewhere to play, and a decoder.

use std::sync::mpsc::Sender;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use servo_media_audio::block::{Chunk, FRAMES_PER_BLOCK_USIZE};
use servo_media_audio::decoder::{
    AudioDecoder as Decoder, AudioDecoderCallbacks, AudioDecoderError, AudioDecoderOptions,
};
use servo_media_audio::render_thread::{AudioRenderThreadMsg, SinkEosCallback};
use servo_media_audio::sink::{AudioSink, AudioSinkError};
use servo_media_streams::MediaSocket;
use servo_media_traits::ClientContextId;

use crate::ffi::{AudioDecoder, InMemory, Input, Step};
use crate::output::{Output, Voice};

/// How much to keep ready. More is safer, less answers a key press sooner.
const AHEAD: usize = 2048;

/// The page that is making an audio context. Servo asks for a sink without
/// saying whose it is, so contexts are made one at a time.
static MAKING: Mutex<Option<ClientContextId>> = Mutex::new(None);

fn making() -> MutexGuard<'static, Option<ClientContextId>> {
    MAKING.lock().unwrap_or_else(|broken| broken.into_inner())
}

pub fn made_for<T>(page: ClientContextId, make: impl FnOnce() -> T) -> T {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|broken| broken.into_inner());
    *making() = Some(page);
    let made = make();
    *making() = None;
    made
}

#[derive(Default)]
pub struct Sink(OnceLock<Arc<Voice>>);

impl AudioSink for Sink {
    fn init(
        &self,
        sample_rate: f32,
        render_thread: Sender<AudioRenderThreadMsg>,
    ) -> Result<(), AudioSinkError> {
        let hungry = move || {
            let _ = render_thread.send(AudioRenderThreadMsg::SinkNeedData);
        };
        let page = making().ok_or_else(|| AudioSinkError::Backend("nobody wants this".into()))?;
        let hungry = Some((AHEAD, Box::new(hungry) as Box<dyn Fn() + Send + Sync>));
        let voice = Output::get().voice(page, sample_rate as u32, None, hungry);
        self.0
            .set(voice)
            .map_err(|_| AudioSinkError::Backend("this sink is in use".into()))
    }

    fn init_stream(&self, _: u8, _: f32, _: Box<dyn MediaSocket>) -> Result<(), AudioSinkError> {
        Err(AudioSinkError::Backend(
            "media streams are not supported".into(),
        ))
    }

    fn play(&self) -> Result<(), AudioSinkError> {
        let voice = self.0.get().ok_or(AudioSinkError::StateChangeFailed)?;
        voice.set_playing(true);
        Ok(())
    }

    fn stop(&self) -> Result<(), AudioSinkError> {
        if let Some(voice) = self.0.get() {
            voice.set_playing(false);
        }
        Ok(())
    }

    fn has_enough_data(&self) -> bool {
        self.0
            .get()
            .is_none_or(|voice| voice.queued_frames() >= AHEAD)
    }

    fn push_data(&self, mut chunk: Chunk) -> Result<(), AudioSinkError> {
        let voice = self.0.get().ok_or(AudioSinkError::BufferPushFailed)?;
        let mut samples = vec![0.0; FRAMES_PER_BLOCK_USIZE * 2];
        if let Some(block) = chunk.blocks.first_mut()
            && !block.is_silence()
        {
            block.explicit_repeat();
            let right = u8::from(block.chan_count() > 1);
            for (channel, from) in [0, right].into_iter().enumerate() {
                let from = block.data_chan(from);
                for (frame, sample) in samples.as_chunks_mut::<2>().0.iter_mut().zip(from) {
                    frame[channel] = *sample;
                }
            }
        }
        voice.push(0, 0.0, 0.0, samples);
        Ok(())
    }

    fn set_eos_callback(&self, _: SinkEosCallback) {}
}

pub struct FileDecoder;

impl Decoder for FileDecoder {
    fn decode(
        &self,
        data: Vec<u8>,
        callbacks: AudioDecoderCallbacks,
        options: Option<AudioDecoderOptions>,
    ) {
        let rate = options.unwrap_or_default().sample_rate as u32;
        let callbacks = Arc::new(callbacks);
        let theirs = callbacks.clone();
        let started = std::thread::Builder::new()
            .name("decode sound".into())
            .spawn(move || match decode(data, rate) {
                Some(channels) => {
                    theirs.ready(channels.len() as u32);
                    for (i, channel) in channels.into_iter().enumerate() {
                        // Servo wants the position of a speaker, which is a bit.
                        theirs.progress(Box::new(channel), 1 << i);
                    }
                    theirs.eos();
                }
                None => theirs.error(AudioDecoderError::InvalidMediaFormat),
            });
        if let Err(error) = started {
            callbacks.error(AudioDecoderError::Backend(error.to_string()));
        }
    }
}

/// Decodes a whole file into one list of samples for each channel.
fn decode(data: Vec<u8>, rate: u32) -> Option<Vec<Vec<f32>>> {
    let mut input = Input::open(Box::new(InMemory::new(data)))?;
    let stream = input.audio_stream()?;
    let mut decoder = AudioDecoder::new(&input, stream, rate, None)?;
    let mut channels = vec![Vec::new(); decoder.channels()];
    loop {
        let packet = match input.read() {
            Ok(Step::Ready(packet)) if packet.stream != stream => continue,
            Ok(Step::Ready(packet)) => Some(packet),
            _ => None,
        };
        decoder.send(packet.as_ref());
        while let Ok(Step::Ready(sound)) = decoder.receive() {
            for frame in sound.samples.chunks_exact(channels.len()) {
                for (channel, sample) in channels.iter_mut().zip(frame) {
                    channel.push(*sample);
                }
            }
        }
        if packet.is_none() {
            return channels.iter().any(|c| !c.is_empty()).then_some(channels);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A second of a tone, as a WAV file.
    fn wav(rate: u32, channels: u16) -> Vec<u8> {
        let samples: Vec<u8> = (0..rate)
            .flat_map(|i| {
                let angle = i as f32 / rate as f32 * 440.0 * std::f32::consts::TAU;
                let sample = (angle.sin() * 16_000.0) as i16;
                std::iter::repeat_n(sample.to_le_bytes(), channels.into()).flatten()
            })
            .collect();
        let mut file = b"RIFF".to_vec();
        file.extend((36 + samples.len() as u32).to_le_bytes());
        file.extend(b"WAVEfmt ");
        file.extend(16u32.to_le_bytes());
        file.extend(1u16.to_le_bytes());
        file.extend(channels.to_le_bytes());
        file.extend(rate.to_le_bytes());
        file.extend((rate * u32::from(channels) * 2).to_le_bytes());
        file.extend((channels * 2).to_le_bytes());
        file.extend(16u16.to_le_bytes());
        file.extend(b"data");
        file.extend((samples.len() as u32).to_le_bytes());
        file.extend(samples);
        file
    }

    #[test]
    fn a_file_keeps_its_length_and_loudness_at_another_rate() {
        for channels in [1, 2] {
            let decoded = decode(wav(22_050, channels), 48_000).unwrap();
            assert_eq!(decoded.len(), usize::from(channels));
            for channel in decoded {
                assert!(channel.len().abs_diff(48_000) < 100, "{}", channel.len());
                let loudest = channel.iter().fold(0.0f32, |a, b| a.max(b.abs()));
                assert!((loudest - 0.49).abs() < 0.03, "{loudest}");
            }
        }
    }

    #[test]
    fn nonsense_is_refused() {
        assert!(decode(vec![7; 10_000], 48_000).is_none());
        assert!(decode(Vec::new(), 48_000).is_none());
    }
}
