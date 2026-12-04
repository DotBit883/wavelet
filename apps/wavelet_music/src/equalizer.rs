//! Bass and treble: two shelving filters between the decoder and the output.
//! The levels are shared, so moving a slider changes the song that is playing.

use std::{
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use rodio::{ChannelCount, SampleRate, Source, source::SeekError};

const BASS_HZ: f32 = 200.0;
const TREBLE_HZ: f32 = 4000.0;
/// How often (in samples) a playing song looks for new levels.
const CHECK_EVERY: u32 = 1024;

// f32 bit patterns, in decibels.
static BASS: AtomicU32 = AtomicU32::new(0);
static TREBLE: AtomicU32 = AtomicU32::new(0);

pub fn set(bass_db: f32, treble_db: f32) {
    BASS.store(bass_db.to_bits(), Ordering::Relaxed);
    TREBLE.store(treble_db.to_bits(), Ordering::Relaxed);
}

fn levels() -> (f32, f32) {
    (f32::from_bits(BASS.load(Ordering::Relaxed)), f32::from_bits(TREBLE.load(Ordering::Relaxed)))
}

/// One second-order filter (RBJ "Audio EQ Cookbook" shelf, slope 1).
#[derive(Clone, Copy)]
struct Shelf {
    b: [f32; 3],
    a: [f32; 2],
}

impl Shelf {
    fn new(low: bool, hz: f32, db: f32, rate: f32) -> Self {
        let amp = 10f32.powf(db / 40.0);
        let w = std::f32::consts::TAU * hz.min(rate * 0.45) / rate;
        let (sin, cos) = w.sin_cos();
        let beta = 2.0 * amp.sqrt() * sin / std::f32::consts::SQRT_2;
        // The high shelf is the low one with the signs of these terms flipped.
        let s = if low { 1.0 } else { -1.0 };

        let a0 = (amp + 1.0) + s * (amp - 1.0) * cos + beta;
        Self {
            b: [
                amp * ((amp + 1.0) - s * (amp - 1.0) * cos + beta) / a0,
                s * 2.0 * amp * ((amp - 1.0) - s * (amp + 1.0) * cos) / a0,
                amp * ((amp + 1.0) - s * (amp - 1.0) * cos - beta) / a0,
            ],
            a: [
                s * -2.0 * ((amp - 1.0) + s * (amp + 1.0) * cos) / a0,
                ((amp + 1.0) + s * (amp - 1.0) * cos - beta) / a0,
            ],
        }
    }

    fn run(&self, input: f32, state: &mut [f32; 2]) -> f32 {
        let output = self.b[0] * input + state[0];
        state[0] = self.b[1] * input - self.a[0] * output + state[1];
        state[1] = self.b[2] * input - self.a[1] * output;
        output
    }
}

pub struct Equalized<S> {
    inner: S,
    levels: (f32, f32),
    rate: u32,
    shelves: [Shelf; 2],
    /// Turns the song down by the largest boost, so it does not clip.
    headroom: f32,
    /// Filter memory per channel.
    state: Vec<[[f32; 2]; 2]>,
    channel: usize,
    countdown: u32,
}

impl<S: Source> Equalized<S> {
    pub fn new(inner: S) -> Self {
        let flat = Shelf { b: [1.0, 0.0, 0.0], a: [0.0, 0.0] };
        Self {
            inner,
            levels: (0.0, 0.0),
            rate: 0,
            shelves: [flat; 2],
            headroom: 1.0,
            state: Vec::new(),
            channel: 0,
            countdown: 0,
        }
    }

    fn refresh(&mut self) {
        let (levels, rate) = (levels(), self.inner.sample_rate().get());
        let channels = self.inner.channels().get() as usize;
        if self.state.len() != channels {
            self.state = vec![[[0.0; 2]; 2]; channels];
            self.channel = 0;
        }
        if levels != self.levels || rate != self.rate {
            (self.levels, self.rate) = (levels, rate);
            self.shelves = [
                Shelf::new(true, BASS_HZ, levels.0, rate as f32),
                Shelf::new(false, TREBLE_HZ, levels.1, rate as f32),
            ];
            self.headroom = 10f32.powf(-levels.0.max(levels.1).max(0.0) / 20.0);
        }
    }
}

impl<S: Source> Iterator for Equalized<S> {
    type Item = S::Item;

    fn next(&mut self) -> Option<S::Item> {
        let sample = self.inner.next()?;
        if self.countdown == 0 {
            self.refresh();
            self.countdown = CHECK_EVERY;
        }
        self.countdown -= 1;

        let channel = self.channel;
        self.channel = (channel + 1) % self.state.len();
        // Flat: leave the audio exactly as it was.
        if self.levels == (0.0, 0.0) {
            return Some(sample);
        }

        let state = &mut self.state[channel];
        let output = self.shelves[0].run(sample * self.headroom, &mut state[0]);
        Some(self.shelves[1].run(output, &mut state[1]))
    }
}

impl<S: Source> Source for Equalized<S> {
    fn current_span_len(&self) -> Option<usize> {
        self.inner.current_span_len()
    }

    fn channels(&self) -> ChannelCount {
        self.inner.channels()
    }

    fn sample_rate(&self) -> SampleRate {
        self.inner.sample_rate()
    }

    fn total_duration(&self) -> Option<Duration> {
        self.inner.total_duration()
    }

    fn try_seek(&mut self, position: Duration) -> Result<(), SeekError> {
        self.inner.try_seek(position)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// How much louder a steady tone at `hz` comes out of a shelf.
    fn gain_db(shelf: Shelf, hz: f32) -> f32 {
        let mut state = [0.0; 2];
        let peak = (0..44_100)
            .map(|n| shelf.run((std::f32::consts::TAU * hz * n as f32 / 44_100.0).sin(), &mut state))
            .skip(22_050)
            .fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        20.0 * peak.log10()
    }

    #[test]
    fn shelves_change_only_their_end_of_the_spectrum() {
        let bass = Shelf::new(true, BASS_HZ, 6.0, 44_100.0);
        assert!((gain_db(bass, 30.0) - 6.0).abs() < 0.5);
        assert!(gain_db(bass, 5000.0).abs() < 0.5);

        let treble = Shelf::new(false, TREBLE_HZ, -6.0, 44_100.0);
        assert!((gain_db(treble, 15_000.0) + 6.0).abs() < 0.5);
        assert!(gain_db(treble, 100.0).abs() < 0.5);
    }
}
