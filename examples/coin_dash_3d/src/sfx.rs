//! Synthesized sound effects.

use std::f32::consts::TAU;

use efeengine_audio::{ClipHandle, Clips};

/// Samples per second of every effect (mono).
pub const SAMPLE_RATE: u32 = 44_100;

/// Handles to every sound effect (a resource).
#[derive(Clone, Copy)]
pub struct Sfx {
    pub coin: ClipHandle,
    pub hit: ClipHandle,
    pub round: ClipHandle,
    pub click: ClipHandle,
}

impl Sfx {
    pub fn register(clips: &mut Clips) -> Self {
        let [coin, hit, round, click] = sounds().map(|samples| clips.add_pcm(samples, SAMPLE_RATE, 1));
        Self { coin, hit, round, click }
    }
}

/// The samples of coin, hit, round and click.
pub fn sounds() -> [Vec<f32>; 4] {
    [coin(), hit(), round(), click()]
}

fn silence(seconds: f32) -> Vec<f32> {
    vec![0.0; (seconds * SAMPLE_RATE as f32) as usize]
}

/// Add a tone to `out`, starting at `at` seconds: `voice` gives the sample at a time since then.
/// It rises over 3 ms and its last 15 ms fade to exactly nothing.
fn add(out: &mut [f32], at: f32, length: f32, mut voice: impl FnMut(f32) -> f32) {
    let first = (at * SAMPLE_RATE as f32) as usize;
    let count = ((length * SAMPLE_RATE as f32) as usize).min(out.len().saturating_sub(first));
    for i in 0..count {
        let t = i as f32 / SAMPLE_RATE as f32;
        let left = (count - 1 - i) as f32 / SAMPLE_RATE as f32;
        let edge = (t / 0.003).min(1.0) * (left / 0.015).min(1.0);
        out[first + i] += voice(t) * edge;
    }
}

/// A struck bell: the note with two quieter partials that die sooner.
fn bell(frequency: f32, decay: f32) -> impl FnMut(f32) -> f32 {
    move |t| {
        let partial = |ratio: f32, fade: f32| (TAU * frequency * ratio * t).sin() * (-t * fade).exp();
        partial(1.0, decay) + 0.28 * partial(2.0, decay * 1.8) + 0.12 * partial(3.01, decay * 3.0)
    }
}

fn gain(mut samples: Vec<f32>, peak: f32) -> Vec<f32> {
    let loudest = samples.iter().fold(0.0_f32, |m, s| m.max(s.abs()));
    if loudest > 0.0 {
        samples.iter_mut().for_each(|s| *s *= peak / loudest);
    }
    samples
}

/// Two bright notes, B5 then E6.
fn coin() -> Vec<f32> {
    let mut out = silence(0.34);
    add(&mut out, 0.0, 0.09, bell(987.77, 14.0));
    add(&mut out, 0.07, 0.27, bell(1318.51, 12.0));
    gain(out, 0.42)
}

/// A soft low thud with a falling tone.
fn hit() -> Vec<f32> {
    let mut out = silence(0.42);
    let mut phase = 0.0;
    add(&mut out, 0.0, 0.42, |t| {
        let frequency = 70.0 + 210.0 * (-t * 11.0).exp();
        phase += TAU * frequency / SAMPLE_RATE as f32;
        (phase.sin() + 0.25 * (2.0 * phase).sin()) * (-t * 8.0).exp()
    });
    let mut state = 0x9e37_79b9_u32;
    let mut low = 0.0;
    add(&mut out, 0.0, 0.12, |t| {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        let white = (state >> 8) as f32 / (1u32 << 23) as f32 - 1.0;
        low += (white - low) * 0.09;
        low * 1.6 * (-t * 35.0).exp()
    });
    gain(out, 0.65)
}

/// A rising arpeggio: C, E, G and the C above.
fn round() -> Vec<f32> {
    let mut out = silence(0.75);
    for (i, frequency) in [523.25, 659.25, 783.99].into_iter().enumerate() {
        add(&mut out, i as f32 * 0.09, 0.22, bell(frequency, 11.0));
    }
    add(&mut out, 0.27, 0.48, bell(1046.5, 6.0));
    add(&mut out, 0.27, 0.48, bell(523.25, 7.0));
    gain(out, 0.5)
}

fn click() -> Vec<f32> {
    let mut out = silence(0.05);
    add(&mut out, 0.0, 0.05, |t| (TAU * 1150.0 * t).sin() * (-t * 110.0).exp());
    gain(out, 0.3)
}
