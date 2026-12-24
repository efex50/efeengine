//! Procedural retro SFX synthesized into raw PCM clips for `efeengine-audio`.

use std::f32::consts::TAU;

use efeengine_audio::{Audio, Bus, ClipHandle, Clips, PlayParams};
use efeengine_core::prelude::*;

const SAMPLE_RATE: u32 = 44_100;

/// Handles to every synthesized sound effect. Stored as a resource when audio is enabled.
#[derive(Clone, Copy)]
pub struct Sfx {
    pub sword: ClipHandle,
    pub magic: ClipHandle,
    pub enemy_hit: ClipHandle,
    pub enemy_die: ClipHandle,
    pub coin: ClipHandle,
    pub jump: ClipHandle,
    pub player_hurt: ClipHandle,
    pub buy: ClipHandle,
    pub victory: ClipHandle,
}

impl Sfx {
    pub fn register(clips: &mut Clips) -> Self {
        Self {
            sword: clips.add_pcm(synth_sword(), SAMPLE_RATE, 1),
            magic: clips.add_pcm(synth_magic(), SAMPLE_RATE, 1),
            enemy_hit: clips.add_pcm(synth_hit(), SAMPLE_RATE, 1),
            enemy_die: clips.add_pcm(synth_die(), SAMPLE_RATE, 1),
            coin: clips.add_pcm(synth_coin(), SAMPLE_RATE, 1),
            jump: clips.add_pcm(synth_jump(), SAMPLE_RATE, 1),
            player_hurt: clips.add_pcm(synth_hurt(), SAMPLE_RATE, 1),
            buy: clips.add_pcm(synth_buy(), SAMPLE_RATE, 1),
            victory: clips.add_pcm(synth_victory(), SAMPLE_RATE, 1),
        }
    }
}

/// Play a sound effect if the audio plugin and `Sfx` resource are present (no-op in headless tests).
pub fn play(ctx: &Ctx<'_>, pick: impl FnOnce(&Sfx) -> ClipHandle, volume: f32) {
    let (Some(audio), Some(sfx)) = (ctx.resources.get::<Audio>(), ctx.resources.get::<Sfx>()) else {
        return;
    };
    if ctx.resources.get::<crate::settings::Settings>().is_some_and(|s| !s.sound) {
        return;
    }
    audio.play(pick(&sfx), PlayParams::new().bus(Bus::SFX).volume(volume));
}

fn samples_for(secs: f32) -> usize {
    (secs * SAMPLE_RATE as f32) as usize
}

fn next_noise(state: &mut u32) -> f32 {
    *state ^= *state << 13;
    *state ^= *state >> 17;
    *state ^= *state << 5;
    ((*state >> 8) as f32 / (1u32 << 24) as f32) * 2.0 - 1.0
}

fn synth_sword() -> Vec<f32> {
    let n = samples_for(0.14);
    let mut rng = 0x1357_9BDFu32;
    let mut out = Vec::with_capacity(n);
    let mut lp = 0.0f32;
    for i in 0..n {
        let t = i as f32 / SAMPLE_RATE as f32;
        let p = i as f32 / n as f32;
        let env = (1.0 - p).powf(1.8) * (p * 18.0).min(1.0);
        let raw = next_noise(&mut rng);
        lp += (raw - lp) * (0.35 - 0.25 * p);
        let ring = (TAU * (620.0 - 340.0 * p) * t).sin() * 0.25;
        out.push(((lp * 0.85 + ring) * env * 0.45).clamp(-1.0, 1.0));
    }
    out
}

fn synth_magic() -> Vec<f32> {
    let n = samples_for(0.22);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = 420.0 + 780.0 * (1.0 - (1.0 - p).powi(2));
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(1.4) * (p * 24.0).min(1.0);
        let shimmer = (phase * 1.5).sin() * 0.35 + phase.sin() * 0.65;
        out.push((shimmer * env * 0.36).clamp(-1.0, 1.0));
    }
    out
}

fn synth_hit() -> Vec<f32> {
    let n = samples_for(0.11);
    let mut rng = 0xDEAD_BEEFu32;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = 220.0 * (1.0 - 0.65 * p);
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(2.0);
        let sq = if phase.sin() >= 0.0 { 0.6 } else { -0.6 };
        let noise = next_noise(&mut rng) * 0.35;
        out.push(((sq + noise) * env * 0.38).clamp(-1.0, 1.0));
    }
    out
}

fn synth_die() -> Vec<f32> {
    let n = samples_for(0.28);
    let mut rng = 0xCAFE_BABEu32;
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = 260.0 * (1.0 - 0.78 * p);
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(1.5);
        let saw = ((phase / TAU) % 1.0) * 2.0 - 1.0;
        let grit = next_noise(&mut rng) * 0.35 * (1.0 - p);
        out.push(((saw * 0.65 + grit) * env * 0.4).clamp(-1.0, 1.0));
    }
    out
}

fn synth_coin() -> Vec<f32> {
    let n = samples_for(0.20);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = if p < 0.32 { 987.77 } else { 1318.51 }; // B5 -> E6
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(1.3) * (p * 40.0).min(1.0);
        let tri = (phase.sin() * 0.75 + (phase * 2.0).sin() * 0.25) * env;
        out.push((tri * 0.34).clamp(-1.0, 1.0));
    }
    out
}

fn synth_jump() -> Vec<f32> {
    let n = samples_for(0.13);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = 210.0 + 340.0 * p;
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(1.4) * (p * 30.0).min(1.0);
        out.push((phase.sin() * env * 0.28).clamp(-1.0, 1.0));
    }
    out
}

fn synth_hurt() -> Vec<f32> {
    let n = samples_for(0.24);
    let mut out = Vec::with_capacity(n);
    let mut phase = 0.0f32;
    for i in 0..n {
        let p = i as f32 / n as f32;
        let freq = 150.0 - 65.0 * p;
        phase += TAU * freq / SAMPLE_RATE as f32;
        let env = (1.0 - p).powf(1.6);
        let buzz = (phase.sin() * 0.6 + (phase * 1.49).sin() * 0.4) * env;
        out.push((buzz * 0.42).clamp(-1.0, 1.0));
    }
    out
}

fn synth_buy() -> Vec<f32> {
    let notes = [523.25f32, 659.25, 783.99, 1046.50]; // C5 E5 G5 C6
    let step = samples_for(0.065);
    let mut out = Vec::with_capacity(step * notes.len());
    for &freq in &notes {
        let mut phase = 0.0f32;
        for i in 0..step {
            let p = i as f32 / step as f32;
            phase += TAU * freq / SAMPLE_RATE as f32;
            let env = (1.0 - p).powf(1.2) * (p * 25.0).min(1.0);
            out.push((phase.sin() * env * 0.34).clamp(-1.0, 1.0));
        }
    }
    out
}

fn synth_victory() -> Vec<f32> {
    let notes = [(523.25f32, 0.10), (659.25, 0.10), (783.99, 0.12), (1046.50, 0.32)];
    let mut out = Vec::new();
    for (freq, dur) in notes {
        let n = samples_for(dur);
        let mut phase = 0.0f32;
        for i in 0..n {
            let p = i as f32 / n as f32;
            phase += TAU * freq / SAMPLE_RATE as f32;
            let env = (1.0 - p).powf(1.1) * (p * 20.0).min(1.0);
            let tone = phase.sin() * 0.7 + (phase * 2.0).sin() * 0.2 + (phase * 3.0).sin() * 0.1;
            out.push((tone * env * 0.36).clamp(-1.0, 1.0));
        }
    }
    out
}
