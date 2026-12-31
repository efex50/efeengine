//! Embedded firearm recordings, tactical radio WAVs, and procedural game effects.

use std::f32::consts::TAU;

use efeengine_audio::{Audio, Bus, ClipHandle, Clips, PlayParams};

use crate::weapons::WeaponId;

pub const SAMPLE_RATE: u32 = 44_100;
pub(crate) const RADIO_TAG: &str = "adana_radio";

const WAV_CLIPLOAD1: &[u8] = include_bytes!("sfx/clipload1.wav");
const WAV_CLIPLOAD2: &[u8] = include_bytes!("sfx/clipload2.wav");
const WAV_GUN_FIRE: &[u8] = include_bytes!("sfx/gun_fire.wav");
const WAV_GUN_FIRE2: &[u8] = include_bytes!("sfx/gun_fire2.wav");
const WAV_SINGLE_BULLET: &[u8] = include_bytes!("sfx/singlebullet1.wav");

#[derive(Clone, Copy)]
pub struct SfxBank {
    pub knife: ClipHandle,
    pub pistol: ClipHandle,
    pub deagle: ClipHandle,
    pub smg: ClipHandle,
    pub ak47: ClipHandle,
    pub m4a1: ClipHandle,
    pub awp: ClipHandle,
    pub reload: ClipHandle,
    pub headshot: ClipHandle,
    pub hit: ClipHandle,
    pub steps: [ClipHandle; 3],
    pub shell_clink: ClipHandle,
    pub buy: ClipHandle,
    pub c4_beep: ClipHandle,
    pub explosion: ClipHandle,
    pub flashbang: ClipHandle,
    pub smoke: ClipHandle,
    pub radio_go: ClipHandle,
    pub radio_fire_in_hole: ClipHandle,
    pub radio_bomb_planted: ClipHandle,
    pub radio_bomb_defused: ClipHandle,
    pub radio_ct_win: ClipHandle,
    pub radio_t_win: ClipHandle,
}

impl SfxBank {
    pub fn register(clips: &mut Clips) -> Self {
        let mut add_radio = |bytes: &[u8]| {
            let (samples, rate) = decode_wav_mono_with_rate(bytes);
            clips.add_pcm(samples, rate, 1)
        };
        let radio_go = add_radio(include_bytes!("sfx/radio_go.wav"));
        let radio_fire_in_hole = add_radio(include_bytes!("sfx/radio_fire_in_hole.wav"));
        let radio_bomb_planted = add_radio(include_bytes!("sfx/radio_bomb_planted.wav"));
        let radio_bomb_defused = add_radio(include_bytes!("sfx/radio_bomb_defused.wav"));
        let radio_ct_win = add_radio(include_bytes!("sfx/radio_ct_win.wav"));
        let radio_t_win = add_radio(include_bytes!("sfx/radio_t_win.wav"));

        let mut add = |samples: Vec<f32>| clips.add_pcm(samples, SAMPLE_RATE, 1);
        let raw_heavy = decode_wav_mono(WAV_GUN_FIRE);
        let raw_crack = decode_wav_mono(WAV_GUN_FIRE2);
        let raw_pistol = decode_wav_mono(WAV_SINGLE_BULLET);
        let raw_clip1 = decode_wav_mono(WAV_CLIPLOAD1);
        let raw_clip2 = decode_wav_mono(WAV_CLIPLOAD2);

        Self {
            knife: add(synth_knife()),
            pistol: add(sample_pistol(&raw_pistol)),
            deagle: add(sample_deagle(&raw_heavy, &raw_pistol)),
            smg: add(sample_smg(&raw_crack)),
            ak47: add(sample_ak47(&raw_heavy, &raw_crack)),
            m4a1: add(sample_m4a1(&raw_crack, &raw_pistol)),
            awp: add(sample_awp(&raw_heavy, &raw_clip2)),
            reload: add(sample_reload(&raw_clip1, &raw_clip2)),
            headshot: add(synth_headshot()),
            hit: add(synth_hit()),
            steps: [add(synth_step(0x3131, 105.0, 0.028)), add(synth_step(0x3941, 125.0, 0.041)), add(synth_step(0x5579, 115.0, 0.034))],
            shell_clink: add(synth_shell_clink()),
            buy: add(sample_buy(&raw_clip2)),
            c4_beep: add(synth_c4_beep()),
            explosion: add(synth_explosion()),
            flashbang: add(synth_flashbang()),
            smoke: add(synth_smoke()),
            radio_go,
            radio_fire_in_hole,
            radio_bomb_planted,
            radio_bomb_defused,
            radio_ct_win,
            radio_t_win,
        }
    }

    pub fn play_weapon(&self, audio: &Audio, weapon: WeaponId, volume: f32) {
        self.play_weapon_panned(audio, weapon, volume, 0.0);
    }

    pub fn play_weapon_panned(&self, audio: &Audio, weapon: WeaponId, volume: f32, pan: f32) {
        let clip = match weapon {
            WeaponId::Knife => self.knife,
            WeaponId::Glock18 | WeaponId::Usp => self.pistol,
            WeaponId::Deagle => self.deagle,
            WeaponId::Mp5 => self.smg,
            WeaponId::Ak47 => self.ak47,
            WeaponId::M4a1 => self.m4a1,
            WeaponId::Awp => self.awp,
            _ => self.knife,
        };
        audio.play(clip, PlayParams::new().bus(Bus::SFX).volume(volume).pan(pan));
    }

    pub fn play_radio(&self, audio: &Audio, clip: ClipHandle) {
        audio.play(clip, PlayParams::new().bus(Bus::SFX).volume(0.72).pan(0.0).tag(RADIO_TAG));
    }

    pub fn play_step_panned(&self, audio: &Audio, index: usize, volume: f32, pan: f32) {
        let clip = self.steps[index % self.steps.len()];
        audio.play(clip, PlayParams::new().bus(Bus::SFX).volume(volume).pan(pan));
    }
}

/// Decodes 16-bit PCM WAV data and averages the channels into mono.
pub fn decode_wav_mono(bytes: &[u8]) -> Vec<f32> {
    decode_wav_mono_with_rate(bytes).0
}

/// Returns mono PCM and the source sample rate, or an empty buffer and zero for invalid input.
pub fn decode_wav_mono_with_rate(bytes: &[u8]) -> (Vec<f32>, u32) {
    if bytes.len() < 12 || &bytes[..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return (Vec::new(), 0);
    }

    let mut format = None;
    let mut data = None;
    let mut chunks = &bytes[12..];
    while chunks.len() >= 8 {
        let size = u32::from_le_bytes(chunks[4..8].try_into().unwrap()) as usize;
        let Some(chunk) = chunks[8..].get(..size) else {
            return (Vec::new(), 0);
        };
        match &chunks[..4] {
            b"fmt " if chunk.len() >= 16 => {
                let encoding = u16::from_le_bytes(chunk[..2].try_into().unwrap());
                let channels = u16::from_le_bytes(chunk[2..4].try_into().unwrap());
                let rate = u32::from_le_bytes(chunk[4..8].try_into().unwrap());
                let bits = u16::from_le_bytes(chunk[14..16].try_into().unwrap());
                if encoding != 1 || channels == 0 || rate == 0 || bits != 16 {
                    return (Vec::new(), 0);
                }
                format = Some((usize::from(channels), rate));
            }
            b"data" => data = Some(chunk),
            _ => {}
        }
        if format.is_some() && data.is_some() {
            break;
        }
        chunks = chunks[8 + size..].get((size & 1)..).unwrap_or_default();
    }

    let (Some((channels, rate)), Some(data)) = (format, data) else {
        return (Vec::new(), 0);
    };
    let samples = data
        .chunks_exact(channels * 2)
        .map(|frame| {
            let sum: f32 = frame.chunks_exact(2).map(|sample| i16::from_le_bytes([sample[0], sample[1]]) as f32 / 32768.0).sum();
            sum / channels as f32
        })
        .collect();
    (samples, rate)
}

fn resample_pitch(src: &[f32], speed: f32) -> Vec<f32> {
    if src.is_empty() || speed <= 0.05 {
        return Vec::new();
    }
    let out_len = ((src.len() as f32) / speed).max(1.0) as usize;
    let mut out = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let f = i as f32 * speed;
        let idx = f as usize;
        let frac = f - idx as f32;
        let a = src[idx.min(src.len() - 1)];
        let b = src[(idx + 1).min(src.len() - 1)];
        out.push(a + (b - a) * frac);
    }
    out
}

fn mix_at(dst: &mut [f32], src: &[f32], delay_secs: f32, gain: f32) {
    let start = (delay_secs * SAMPLE_RATE as f32) as usize;
    for (i, &v) in src.iter().enumerate() {
        if let Some(slot) = dst.get_mut(start + i) {
            *slot += v * gain;
        }
    }
}

fn trim_and_fade(mut s: Vec<f32>, max_secs: f32, fade_secs: f32) -> Vec<f32> {
    let max_len = (max_secs * SAMPLE_RATE as f32) as usize;
    if s.len() > max_len {
        s.truncate(max_len);
    }
    let fade = ((fade_secs * SAMPLE_RATE as f32) as usize).min(s.len());
    let start = s.len().saturating_sub(fade);
    for i in 0..fade {
        let k = 1.0 - (i as f32 / fade.max(1) as f32);
        s[start + i] *= k;
    }
    s
}

fn sample_pistol(raw_pistol: &[f32]) -> Vec<f32> {
    if raw_pistol.is_empty() {
        return synth_gunshot(0.16, 170.0, 0.22, 0.55, 0x1111);
    }
    let s = trim_and_fade(resample_pitch(raw_pistol, 1.06), 0.26, 0.04);
    normalize(s, 0.62)
}

fn sample_smg(raw_crack: &[f32]) -> Vec<f32> {
    if raw_crack.is_empty() {
        return synth_gunshot(0.11, 240.0, 0.30, 0.45, 0x3333);
    }
    let s = trim_and_fade(resample_pitch(raw_crack, 1.14), 0.14, 0.025);
    normalize(s, 0.52)
}

fn sample_m4a1(raw_crack: &[f32], raw_pistol: &[f32]) -> Vec<f32> {
    if raw_crack.is_empty() || raw_pistol.is_empty() {
        return synth_gunshot(0.18, 195.0, 0.25, 0.62, 0x5555);
    }
    let mut out = silence(0.24);
    mix_at(&mut out, &resample_pitch(raw_crack, 0.94), 0.0, 0.85);
    mix_at(&mut out, &resample_pitch(raw_pistol, 1.18), 0.004, 0.48);
    normalize(trim_and_fade(out, 0.24, 0.04), 0.68)
}

fn sample_ak47(raw_heavy: &[f32], raw_crack: &[f32]) -> Vec<f32> {
    if raw_heavy.is_empty() {
        return synth_gunshot(0.24, 135.0, 0.18, 0.75, 0x4444);
    }
    let mut out = silence(0.36);
    mix_at(&mut out, &resample_pitch(raw_heavy, 1.08), 0.0, 0.92);
    mix_at(&mut out, &resample_pitch(raw_crack, 0.86), 0.0, 0.40);
    normalize(trim_and_fade(out, 0.36, 0.07), 0.78)
}

fn sample_deagle(raw_heavy: &[f32], raw_pistol: &[f32]) -> Vec<f32> {
    if raw_heavy.is_empty() {
        return synth_gunshot(0.28, 120.0, 0.14, 0.78, 0x2222);
    }
    let mut out = silence(0.42);
    mix_at(&mut out, &resample_pitch(raw_heavy, 1.22), 0.0, 0.85);
    mix_at(&mut out, &resample_pitch(raw_pistol, 0.90), 0.0, 0.50);
    normalize(trim_and_fade(out, 0.42, 0.08), 0.80)
}

/// Thunderous recorded sniper boom + real metallic bolt-action rack!
fn sample_awp(raw_heavy: &[f32], raw_clip2: &[f32]) -> Vec<f32> {
    if raw_heavy.is_empty() {
        return synth_awp();
    }
    let mut out = silence(0.82);
    mix_at(&mut out, &resample_pitch(raw_heavy, 0.72), 0.0, 1.0);
    if !raw_clip2.is_empty() {
        mix_at(&mut out, &resample_pitch(raw_clip2, 0.92), 0.46, 0.48);
    }
    normalize(trim_and_fade(out, 0.82, 0.08), 0.88)
}

/// Real two-stage metallic magazine lock + slide/bolt rack!
fn sample_reload(raw_clip1: &[f32], raw_clip2: &[f32]) -> Vec<f32> {
    if raw_clip1.is_empty() && raw_clip2.is_empty() {
        return synth_reload();
    }
    let mut out = silence(0.62);
    mix_at(&mut out, raw_clip1, 0.02, 0.85);
    mix_at(&mut out, raw_clip2, 0.34, 0.90);
    normalize(trim_and_fade(out, 0.62, 0.04), 0.54)
}

fn sample_buy(raw_clip2: &[f32]) -> Vec<f32> {
    if raw_clip2.is_empty() {
        return synth_buy();
    }
    normalize(trim_and_fade(resample_pitch(raw_clip2, 1.08), 0.22, 0.03), 0.46)
}

fn silence(secs: f32) -> Vec<f32> {
    vec![0.0; (secs * SAMPLE_RATE as f32) as usize]
}

fn next_noise(state: &mut u32) -> f32 {
    let mut x = *state;
    x ^= x << 13;
    x ^= x >> 17;
    x ^= x << 5;
    *state = x;
    (x >> 8) as f32 / (1u32 << 23) as f32 * 2.0 - 1.0
}

fn normalize(mut s: Vec<f32>, peak: f32) -> Vec<f32> {
    let m = s.iter().fold(0.0_f32, |a, &v| a.max(v.abs()));
    if m > 1e-6 {
        let g = peak / m;
        for v in &mut s {
            *v *= g;
        }
    }
    s
}

/// Layered punchy ballistic gunshot: supersonic crack + low-mid body thump + metallic tail.
fn synth_gunshot(secs: f32, body_hz: f32, brightness: f32, peak: f32, seed: u32) -> Vec<f32> {
    let mut out = silence(secs);
    let mut rng = seed | 1;
    let mut lp = 0.0_f32;
    let mut phase = 0.0_f32;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let white = next_noise(&mut rng);
        lp += (white - lp) * brightness;
        // Sharp initial muzzle crack
        let crack = white * (-t * 72.0).exp();
        // Tail rumble
        let tail = lp * (-t * 16.0).exp() * 0.7;
        // Sub-bass chamber punch
        let freq = body_hz * (0.4 + 1.6 * (-t * 32.0).exp());
        phase += TAU * freq / SAMPLE_RATE as f32;
        let punch = phase.sin() * (-t * 28.0).exp() * 0.65;
        let env = (t / 0.0015).min(1.0);
        *sample = (crack + tail + punch) * env;
    }
    normalize(out, peak)
}

/// Iconic AWP thunderous boom + crisp metallic bolt cycle!
fn synth_awp() -> Vec<f32> {
    let mut out = silence(0.75);
    let boom = synth_gunshot(0.42, 85.0, 0.12, 0.92, 0x9999);
    for (i, &v) in boom.iter().enumerate() {
        out[i] += v;
    }
    // Mechanical bolt pull at 0.45s and push at 0.56s
    let mut rng = 0x7777_u32;
    for &(at, freq) in &[(0.45_f32, 1650.0_f32), (0.56, 2100.0)] {
        let start = (at * SAMPLE_RATE as f32) as usize;
        let len = (0.045 * SAMPLE_RATE as f32) as usize;
        for k in 0..len.min(out.len().saturating_sub(start)) {
            let t = k as f32 / SAMPLE_RATE as f32;
            let n = next_noise(&mut rng) * 0.25;
            out[start + k] += ((TAU * freq * t).sin() * 0.3 + n) * (-t * 65.0).exp() * 0.35;
        }
    }
    normalize(out, 0.85)
}

fn synth_knife() -> Vec<f32> {
    let mut out = silence(0.14);
    let mut rng = 0x5151_u32;
    let mut bp = 0.0_f32;
    for (i, s) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let w = next_noise(&mut rng);
        bp += (w - bp) * (0.12 + 0.35 * (t / 0.14));
        *s = (w - bp) * (t / 0.025).min(1.0) * (-t * 24.0).exp();
    }
    normalize(out, 0.38)
}

fn synth_reload() -> Vec<f32> {
    let mut out = silence(0.32);
    let mut rng = 0x4242_u32;
    for &(at, f) in &[(0.02_f32, 950.0_f32), (0.19, 1480.0)] {
        let start = (at * SAMPLE_RATE as f32) as usize;
        let len = (0.05 * SAMPLE_RATE as f32) as usize;
        for k in 0..len.min(out.len().saturating_sub(start)) {
            let t = k as f32 / SAMPLE_RATE as f32;
            let click = (TAU * f * t).sin() + next_noise(&mut rng) * 0.3;
            out[start + k] += click * (-t * 75.0).exp();
        }
    }
    normalize(out, 0.42)
}

/// A short impact crunch under the inharmonic ring of a struck helmet.
fn synth_headshot() -> Vec<f32> {
    let mut out = silence(0.23);
    let mut rng = 0x8888;
    let mut low = 0.0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let noise = (next_noise(&mut rng) - 1.0) * 0.5;
        low += (noise - low) * 0.18;
        let crunch = (low * 1.2 + (noise - low) * 0.45) * (-t * 105.0).exp();
        let ring = 0.7 * (TAU * 2260.0 * t).sin() * (-t * 29.0).exp()
            + 0.44 * (TAU * 3540.0 * t).sin() * (-t * 48.0).exp()
            + 0.25 * (TAU * 5190.0 * t).sin() * (-t * 82.0).exp();
        *sample = (crunch + ring) * (t / 0.0006).min(1.0);
    }
    normalize(trim_and_fade(out, 0.23, 0.02), 0.73)
}

fn synth_hit() -> Vec<f32> {
    let mut out = silence(0.12);
    let mut rng = 0x6262_u32;
    let mut lp = 0.0_f32;
    for (i, s) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let w = next_noise(&mut rng);
        lp += (w - lp) * 0.14;
        *s = (lp + (TAU * 130.0 * t).sin() * 0.4) * (-t * 34.0).exp();
    }
    normalize(out, 0.50)
}

fn synth_step(mut rng: u32, heel_hz: f32, toe_delay: f32) -> Vec<f32> {
    let mut out = silence(0.19);
    let mut low = 0.0;
    let mut grit = 0.0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let noise = (next_noise(&mut rng) - 1.0) * 0.5;
        low += (noise - low) * 0.045;
        grit += (noise - grit) * 0.32;
        let heel = (TAU * heel_hz * t).sin() * (-t * 49.0).exp() * 0.28 + low * (-t * 32.0).exp();
        let toe = (t - toe_delay).max(0.0);
        let scuff = (grit - low) * (toe / 0.009).min(1.0) * (-toe * 29.0).exp();
        let grains = (noise - grit) * 0.22 * (-t * 19.0).exp() * (TAU * 37.0 * t).sin().abs().powi(4);
        *sample = (heel + scuff * 0.68 + grains) * (t / 0.004).min(1.0);
    }
    normalize(trim_and_fade(out, 0.19, 0.025), 0.42)
}

fn synth_shell_clink() -> Vec<f32> {
    let mut out = silence(0.28);
    let mut rng = 0xB2A5;
    for (at, hz, gain) in [(0.092, 3450.0, 1.0), (0.151, 3840.0, 0.57), (0.187, 4140.0, 0.28)] {
        let start = (at * SAMPLE_RATE as f32) as usize;
        for (i, sample) in out[start..].iter_mut().enumerate() {
            let t = i as f32 / SAMPLE_RATE as f32;
            let ring = (TAU * hz * t).sin() + 0.34 * (TAU * hz * 1.57 * t).sin();
            let scrape = (next_noise(&mut rng) - 1.0) * 0.16 * (-t * 140.0).exp();
            *sample += gain * (ring * (-t * 125.0).exp() + scrape) * (t / 0.001).min(1.0);
        }
    }
    normalize(out, 0.42)
}

fn synth_buy() -> Vec<f32> {
    let mut out = silence(0.22);
    for (i, s) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let a = (TAU * 1240.0 * t).sin() * (-t * 30.0).exp();
        let b = if t > 0.06 {
            let t2 = t - 0.06;
            (TAU * 1860.0 * t2).sin() * (-t2 * 22.0).exp()
        } else {
            0.0
        };
        *s = a + b;
    }
    normalize(out, 0.38)
}

fn synth_c4_beep() -> Vec<f32> {
    let mut out = silence(0.12);
    for (i, s) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let env = (t / 0.004).min(1.0) * ((0.12 - t) / 0.015).clamp(0.0, 1.0);
        *s = ((TAU * 2940.0 * t).sin() + 0.25 * (TAU * 5880.0 * t).sin()) * env;
    }
    normalize(out, 0.48)
}

fn synth_explosion() -> Vec<f32> {
    let mut direct = silence(0.78);
    let mut rng = 0xDEAD;
    let mut rumble = 0.0;
    let mut debris = 0.0_f32;
    let mut phase = 0.0;
    for (i, sample) in direct.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let noise = (next_noise(&mut rng) - 1.0) * 0.5;
        rumble += (noise - rumble) * 0.064;
        phase += TAU * (35.0 + 70.0 * (-t * 23.0).exp()) / SAMPLE_RATE as f32;
        let shock = phase.sin() * (-t * 6.3).exp() + rumble * 2.0 * (-t * 6.0).exp();
        let crack = (noise - rumble) * 0.82 * (-t * 44.0).exp();
        if noise > 0.997 {
            debris = debris.max((-t * 4.2).exp());
        }
        debris *= 0.989;
        *sample = (shock + crack + noise * debris * 0.22) * (t / 0.003).min(1.0);
    }
    let direct = trim_and_fade(direct, 0.78, 0.10);
    let mut out = silence(1.42);
    mix_at(&mut out, &direct, 0.0, 1.0);
    let mut reflected = 0.0;
    let echo: Vec<f32> = direct
        .iter()
        .map(|&sample| {
            reflected += (sample - reflected) * 0.13;
            reflected
        })
        .collect();
    for (delay, gain) in [(0.13, 0.34), (0.27, 0.20), (0.44, 0.11), (0.61, 0.06)] {
        mix_at(&mut out, &echo, delay, gain);
    }
    normalize(out, 0.90)
}

fn synth_flashbang() -> Vec<f32> {
    let mut out = silence(1.15);
    let mut rng = 0xFACE;
    let mut low = 0.0;
    for (i, sample) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let noise = (next_noise(&mut rng) - 1.0) * 0.5;
        low += (noise - low) * 0.14;
        let crack = (noise - low) * (-t * 98.0).exp();
        let punch = ((TAU * 142.0 * t).sin() * 0.44 + low * 0.62) * (-t * 54.0).exp();
        let ring = ((TAU * 3900.0 * t).sin() + 0.16 * (TAU * 4330.0 * t).sin()) * 0.22 * (1.0 - (-t * 105.0).exp()) * (-t * 4.1).exp();
        *sample = (crack + punch) * (t / 0.0008).min(1.0) + ring;
    }
    normalize(trim_and_fade(out, 1.15, 0.16), 0.73)
}

fn synth_smoke() -> Vec<f32> {
    let mut out = silence(0.55);
    let mut rng = 0x5050_u32;
    let mut lp = 0.0_f32;
    for (i, s) in out.iter_mut().enumerate() {
        let t = i as f32 / SAMPLE_RATE as f32;
        let w = next_noise(&mut rng);
        lp += (w - lp) * 0.25;
        *s = (w - lp * 0.4) * (t / 0.05).min(1.0) * (-t * 4.0).exp();
    }
    normalize(out, 0.38)
}
