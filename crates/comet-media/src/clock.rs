//! What time it is in the media.
//!
//! While there is sound, the sound card decides: ears notice a gap that eyes
//! forgive. Without sound, the clock runs by itself.

use std::sync::Mutex;
use std::time::Instant;

/// How long to go on without hearing from the sound card.
const TRUST: f64 = 0.15;

pub struct Clock(Mutex<State>);

#[derive(Clone, Copy)]
struct State {
    media: f64,
    at: Instant,
    running: bool,
    rate: f64,
    /// Whether something else corrects the clock all the time.
    led: bool,
}

impl State {
    fn read(&self, now: Instant) -> f64 {
        if !self.running {
            return self.media;
        }
        let passed = now.saturating_duration_since(self.at).as_secs_f64();
        let passed = if self.led { passed.min(TRUST) } else { passed };
        self.media + passed * self.rate
    }
}

impl Clock {
    pub fn new() -> Self {
        Self(Mutex::new(State {
            media: 0.0,
            at: Instant::now(),
            running: false,
            rate: 1.0,
            led: false,
        }))
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        let mut state = self.0.lock().unwrap_or_else(|broken| broken.into_inner());
        let now = Instant::now();
        state.media = state.read(now);
        state.at = now;
        change(&mut state);
    }

    pub fn now(&self) -> f64 {
        let state = self.0.lock().unwrap_or_else(|broken| broken.into_inner());
        state.read(Instant::now())
    }

    pub fn set(&self, media: f64) {
        self.change(|state| state.media = media);
    }

    pub fn run(&self, running: bool) {
        self.change(|state| state.running = running);
    }

    pub fn set_rate(&self, rate: f64) {
        self.change(|state| state.rate = rate);
    }

    pub fn set_led(&self, led: bool) {
        self.change(|state| state.led = led);
    }

    /// The sound card is playing this moment now.
    pub fn lead(&self, media: f64) {
        self.change(|state| {
            if state.running && state.led {
                state.media = media;
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_clock_led_by_sound_stops_when_the_sound_does() {
        let at = Instant::now();
        let mut state = State {
            media: 10.0,
            at,
            running: true,
            rate: 2.0,
            led: true,
        };
        let later = at + Duration::from_secs(5);
        assert_eq!(state.read(later), 10.0 + TRUST * 2.0);
        state.led = false;
        assert_eq!(state.read(later), 20.0);
        state.running = false;
        assert_eq!(state.read(later), 10.0);
    }
}
