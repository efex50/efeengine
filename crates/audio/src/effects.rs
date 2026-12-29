//! Per-bus effects (A.9): a low-pass filter and a simple reverb.
//!
//! Every bus has one optional effect slot, applied to the bus's mix before the bus volume. The
//! game thread builds an [`EffectState`] (all delay lines allocated, sized for the mixer's sample
//! rate) and ships it boxed inside [`AudioCommand::SetBusEffect`](crate::AudioCommand); the mixer
//! never allocates while rendering. An effect that is replaced or removed is parked in the
//! mixer's `retired` list and freed from `apply` / `poll_preloads`, never inside `render`.
//!
//! # DSP
//!
//! * **Low-pass**: a two-pole RBJ biquad (transposed direct form II), one state per channel,
//!   cutoff in Hz and Q (0.707 = Butterworth, higher = resonant peak).
//! * **Reverb**: Freeverb. Eight parallel damped feedback comb filters then four series allpasses
//!   per channel, the left and right banks 23 samples (at 44.1 kHz) apart for stereo width. The
//!   input is the mono sum of the bus. `room_size` sets the comb feedback (`0.7 + 0.28 * room`),
//!   `damping` the one-pole low-pass inside the feedback (`0.4 * damping`).
//!
//! # Smoothing
//!
//! Parameter changes go through the same linear [`Ramp`] type as the other mixer gains (50 ms,
//! [`PARAM_RAMP_FRAMES`]); cutoff, Q, room size and damping are re-evaluated every
//! [`SUB_FRAMES`] frames, so a change never steps. `mix` (0 = dry, 1 = fully wet,
//! `out = dry + (wet - dry) * mix`) is ramped per frame. Setting an effect crossfades its wet
//! amount in over [`FX_FADE_FRAMES`] (the state keeps running meanwhile, so it is primed when it
//! becomes audible) and removing one fades it out the same way before it is dropped. Replacing an
//! effect by one of another kind runs the old one out while the new one fades in.
//!
//! Buses with an effect keep running without input until the tail has died away
//! ([`EffectState::tail_frames`]), then are skipped again. Feedback paths flush denormals and the
//! block guard resets a state that went non-finite.

use crate::ramp::Ramp;

/// Frames between coefficient updates.
pub const SUB_FRAMES: usize = 32;
/// Frames (50 ms at 48 kHz) a parameter change takes.
pub const PARAM_RAMP_FRAMES: u32 = 2400;
/// Frames (50 ms at 48 kHz) an effect takes to fade in or out.
pub const FX_FADE_FRAMES: u32 = 2400;

const MIN_CUTOFF_HZ: f32 = 20.0;
const MAX_CUTOFF_HZ: f32 = 20_000.0;
const OCCLUSION_MIN_CUTOFF_HZ: f32 = 400.0;
const MIN_Q: f32 = 0.1;
const MAX_Q: f32 = 20.0;

/// A low-pass filter. See [`BusEffect::LowPass`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct LowPass {
    /// -3 dB point in Hz (20 to 20000, and at most 45% of the mixer's sample rate).
    pub cutoff_hz: f32,
    /// Resonance (0.1 to 20). 0.707 is flat (Butterworth).
    pub q: f32,
    /// Wet amount 0..=1 (1 = fully filtered).
    pub mix: f32,
}

impl LowPass {
    pub fn new(cutoff_hz: f32) -> Self {
        Self { cutoff_hz, q: 0.707, mix: 1.0 }
    }
    pub fn q(mut self, q: f32) -> Self {
        self.q = q;
        self
    }
    pub fn mix(mut self, mix: f32) -> Self {
        self.mix = mix;
        self
    }
}

impl Default for LowPass {
    fn default() -> Self {
        Self::new(1000.0)
    }
}

/// A Freeverb-style reverb. See [`BusEffect::Reverb`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Reverb {
    /// 0..=1: small room to a long hall.
    pub room_size: f32,
    /// 0..=1: how fast the tail loses high frequencies.
    pub damping: f32,
    /// Wet amount 0..=1 (`out = dry + (wet - dry) * mix`).
    pub mix: f32,
}

impl Reverb {
    pub fn new() -> Self {
        Self { room_size: 0.5, damping: 0.5, mix: 0.3 }
    }
    pub fn room_size(mut self, v: f32) -> Self {
        self.room_size = v;
        self
    }
    pub fn damping(mut self, v: f32) -> Self {
        self.damping = v;
        self
    }
    pub fn mix(mut self, v: f32) -> Self {
        self.mix = v;
        self
    }
}

impl Default for Reverb {
    fn default() -> Self {
        Self::new()
    }
}

/// The effect of a bus: what it is and its parameters.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BusEffect {
    LowPass(LowPass),
    Reverb(Reverb),
}

/// Which effect (without parameters).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EffectKind {
    LowPass,
    Reverb,
}

impl From<LowPass> for BusEffect {
    fn from(v: LowPass) -> Self {
        BusEffect::LowPass(v)
    }
}

impl From<Reverb> for BusEffect {
    fn from(v: Reverb) -> Self {
        BusEffect::Reverb(v)
    }
}

impl BusEffect {
    pub fn kind(&self) -> EffectKind {
        match self {
            BusEffect::LowPass(_) => EffectKind::LowPass,
            BusEffect::Reverb(_) => EffectKind::Reverb,
        }
    }

    /// False when any parameter is NaN or infinite (the mixer ignores such an effect).
    pub fn is_finite(&self) -> bool {
        match self {
            BusEffect::LowPass(p) => p.cutoff_hz.is_finite() && p.q.is_finite() && p.mix.is_finite(),
            BusEffect::Reverb(p) => p.room_size.is_finite() && p.damping.is_finite() && p.mix.is_finite(),
        }
    }

    /// The parameters clamped to their ranges for a mixer at `sample_rate`. Non-finite values
    /// become the defaults.
    pub fn clamped(&self, sample_rate: u32) -> BusEffect {
        let f = |v: f32, d: f32| if v.is_finite() { v } else { d };
        match *self {
            BusEffect::LowPass(p) => {
                let max = MAX_CUTOFF_HZ.min(sample_rate as f32 * 0.45).max(MIN_CUTOFF_HZ);
                BusEffect::LowPass(LowPass {
                    cutoff_hz: f(p.cutoff_hz, 1000.0).clamp(MIN_CUTOFF_HZ, max),
                    q: f(p.q, 0.707).clamp(MIN_Q, MAX_Q),
                    mix: f(p.mix, 1.0).clamp(0.0, 1.0),
                })
            }
            BusEffect::Reverb(p) => BusEffect::Reverb(Reverb {
                room_size: f(p.room_size, 0.5).clamp(0.0, 1.0),
                damping: f(p.damping, 0.5).clamp(0.0, 1.0),
                mix: f(p.mix, 0.3).clamp(0.0, 1.0),
            }),
        }
    }
}

/// An effect's running state: delay lines, filter memory and smoothed parameters. Build it on the
/// game thread ([`EffectState::new`] allocates) and ship it in `AudioCommand::SetBusEffect`.
pub struct EffectState {
    sample_rate: u32,
    mix: Ramp,
    dsp: Dsp,
}

enum Dsp {
    LowPass(LowPassDsp),
    Reverb(Box<ReverbDsp>),
}

impl std::fmt::Debug for EffectState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("EffectState").field("kind", &self.kind()).field("sample_rate", &self.sample_rate).finish_non_exhaustive()
    }
}

impl EffectState {
    /// Builds the state for a mixer running at `sample_rate` (parameters are clamped; this
    /// allocates the reverb's delay lines, about 120 KB at 48 kHz).
    pub fn new(effect: &BusEffect, sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        match effect.clamped(sample_rate) {
            BusEffect::LowPass(p) => Self { sample_rate, mix: Ramp::at(p.mix), dsp: Dsp::LowPass(LowPassDsp::new(p, sample_rate)) },
            BusEffect::Reverb(p) => Self { sample_rate, mix: Ramp::at(p.mix), dsp: Dsp::Reverb(Box::new(ReverbDsp::new(p, sample_rate))) },
        }
    }

    pub fn kind(&self) -> EffectKind {
        match self.dsp {
            Dsp::LowPass(_) => EffectKind::LowPass,
            Dsp::Reverb(_) => EffectKind::Reverb,
        }
    }

    /// The sample rate the delay lines were sized for (the mixer refuses a different one).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }

    /// Frames of silent input after which the effect has no audible output left.
    pub fn tail_frames(&self) -> usize {
        let secs = match self.dsp {
            Dsp::LowPass(_) => 0.25,
            Dsp::Reverb(_) => 20.0,
        };
        (secs * self.sample_rate as f64) as usize
    }

    /// Moves the smoothed parameters to `effect`'s; false (nothing changed) when it is another kind
    /// or not finite. Does not allocate.
    pub fn set_params(&mut self, effect: &BusEffect) -> bool {
        if !effect.is_finite() {
            return false;
        }
        match (&mut self.dsp, effect.clamped(self.sample_rate)) {
            (Dsp::LowPass(d), BusEffect::LowPass(p)) => {
                d.cutoff.to(p.cutoff_hz, PARAM_RAMP_FRAMES);
                d.q.to(p.q, PARAM_RAMP_FRAMES);
                self.mix.to(p.mix, PARAM_RAMP_FRAMES);
                true
            }
            (Dsp::Reverb(d), BusEffect::Reverb(p)) => {
                d.room.to(p.room_size, PARAM_RAMP_FRAMES);
                d.damp.to(p.damping, PARAM_RAMP_FRAMES);
                self.mix.to(p.mix, PARAM_RAMP_FRAMES);
                true
            }
            _ => false,
        }
    }

    /// Takes the parameters of `other` (same kind), leaving its state to be dropped.
    pub(crate) fn adopt_params(&mut self, other: &EffectState) -> bool {
        let target = match &other.dsp {
            Dsp::LowPass(d) => BusEffect::LowPass(LowPass { cutoff_hz: d.cutoff.target, q: d.q.target, mix: other.mix.target }),
            Dsp::Reverb(d) => BusEffect::Reverb(Reverb { room_size: d.room.target, damping: d.damp.target, mix: other.mix.target }),
        };
        self.set_params(&target)
    }
}

/// An effect in a bus slot: its state and the fade in / out ramp.
pub(crate) struct EffectSlot {
    pub(crate) fx: Box<EffectState>,
    /// 0 = bypassed, 1 = active.
    pub(crate) enable: Ramp,
}

impl EffectSlot {
    /// A slot that fades in from bypass.
    pub(crate) fn new(fx: Box<EffectState>) -> Self {
        let mut enable = Ramp::at(0.0);
        enable.to(1.0, FX_FADE_FRAMES);
        Self { fx, enable }
    }

    pub(crate) fn fade_out(&mut self) {
        self.enable.to(0.0, FX_FADE_FRAMES);
    }

    pub(crate) fn fade_in(&mut self) {
        self.enable.to(1.0, FX_FADE_FRAMES);
    }

    /// Bypassed and finished fading out: can be dropped.
    pub(crate) fn finished(&self) -> bool {
        self.enable.left == 0 && self.enable.cur == 0.0
    }

    /// Processes interleaved stereo `buf` in place.
    pub(crate) fn process(&mut self, buf: &mut [f32]) {
        let total = buf.len() / 2;
        let mut off = 0;
        while off < total {
            let k = SUB_FRAMES.min(total - off);
            let (e0, e1) = self.enable.advance(k as u32);
            let (m0, m1) = self.fx.mix.advance(k as u32);
            let chunk = &mut buf[off * 2..(off + k) * 2];
            match &mut self.fx.dsp {
                Dsp::LowPass(d) => d.run(chunk, e0 * m0, e1 * m1),
                Dsp::Reverb(d) => d.run(chunk, e0 * m0, e1 * m1),
            }
            off += k;
        }
    }
}

/// Flushes denormals (they make feedback loops slow).
#[inline]
fn flush(x: f32) -> f32 {
    if x.abs() < 1e-20 { 0.0 } else { x }
}

struct LowPassDsp {
    sample_rate: f32,
    cutoff: Ramp,
    q: Ramp,
    /// `[b0, b1, a1, a2]` (b2 = b0), a0 normalised to 1.
    coef: [f32; 4],
    /// Transposed DF-II memory per channel.
    z: [[f32; 2]; 2],
}

impl LowPassDsp {
    fn new(p: LowPass, sample_rate: u32) -> Self {
        let mut d = Self {
            sample_rate: sample_rate as f32,
            cutoff: Ramp::at(p.cutoff_hz),
            q: Ramp::at(p.q),
            coef: [1.0, 0.0, 0.0, 0.0],
            z: [[0.0; 2]; 2],
        };
        d.coef = d.coefficients(p.cutoff_hz, p.q);
        d
    }

    fn coefficients(&self, cutoff: f32, q: f32) -> [f32; 4] {
        let w0 = 2.0 * std::f32::consts::PI * cutoff / self.sample_rate;
        let (sin, cos) = w0.sin_cos();
        let alpha = sin / (2.0 * q);
        let a0 = 1.0 + alpha;
        let b0 = (1.0 - cos) * 0.5 / a0;
        [b0, (1.0 - cos) / a0, -2.0 * cos / a0, (1.0 - alpha) / a0]
    }

    fn run(&mut self, chunk: &mut [f32], g0: f32, g1: f32) {
        let n = chunk.len() / 2;
        // Cutoff and Q move linearly; the end value of the span sets the coefficients.
        let (_, cutoff) = self.cutoff.advance(n as u32);
        let (_, q) = self.q.advance(n as u32);
        self.coef = self.coefficients(cutoff, q);
        let [b0, b1, a1, a2] = self.coef;
        let step = (g1 - g0) / n as f32;
        for i in 0..n {
            let g = g0 + step * (i + 1) as f32;
            for ch in 0..2 {
                let x = chunk[i * 2 + ch];
                let z = &mut self.z[ch];
                let y = b0 * x + z[0];
                z[0] = b1 * x - a1 * y + z[1];
                z[1] = b0 * x - a2 * y;
                chunk[i * 2 + ch] = x + (y - x) * g;
            }
        }
        for z in self.z.iter_mut().flatten() {
            *z = flush(*z);
            if !z.is_finite() {
                *z = 0.0;
            }
        }
    }
}

/// Low-pass cutoff frequency in Hz for occlusion in `0..=1` (20 kHz down to 400 Hz, log-scaled).
pub(crate) fn occlusion_cutoff_hz(occlusion: f32) -> f32 {
    let o = if occlusion.is_finite() { occlusion.clamp(0.0, 1.0) } else { 0.0 };
    MAX_CUTOFF_HZ * (OCCLUSION_MIN_CUTOFF_HZ / MAX_CUTOFF_HZ).powf(o)
}

/// Per-voice occlusion low-pass filter reusing [`LowPassDsp`]. Completely bypassed when `wet` is
/// silent (`occlusion == 0`). Ramps occlusion log-frequency and updates coefficients every
/// [`SUB_FRAMES`] frames with linear interpolation so toggling occlusion never clicks.
pub(crate) struct VoiceLowPass {
    dsp: LowPassDsp,
    max_cutoff: f32,
    occ: Ramp,
    wet: Ramp,
    wet_cur: f32,
    wet_step: f32,
    coef_step: [f32; 4],
    coef_target: [f32; 4],
    sub_left: usize,
    block_left: usize,
}

impl VoiceLowPass {
    pub(crate) fn new(occlusion: f32, sample_rate: u32) -> Self {
        let sample_rate = sample_rate.max(1);
        let max_cutoff = MAX_CUTOFF_HZ.min(sample_rate as f32 * 0.45).max(MIN_CUTOFF_HZ);
        let o = if occlusion.is_finite() { occlusion.clamp(0.0, 1.0) } else { 0.0 };
        let active = o > 0.0;
        let cutoff = if active { occlusion_cutoff_hz(o).clamp(MIN_CUTOFF_HZ, max_cutoff) } else { max_cutoff };
        let wet = if active { 1.0 } else { 0.0 };
        let dsp = LowPassDsp::new(LowPass::new(cutoff), sample_rate);
        let coef_target = dsp.coef;
        Self {
            dsp,
            max_cutoff,
            occ: Ramp::at(o),
            wet: Ramp::at(wet),
            wet_cur: wet,
            wet_step: 0.0,
            coef_step: [0.0; 4],
            coef_target,
            sub_left: 0,
            block_left: 0,
        }
    }

    pub(crate) fn set(&mut self, occlusion: f32, ramp_frames: u32) {
        let o = if occlusion.is_finite() { occlusion.clamp(0.0, 1.0) } else { 0.0 };
        if o <= 0.0 {
            self.wet.to(0.0, ramp_frames);
            self.occ.to(0.0, ramp_frames);
            return;
        }
        if self.wet.silent() {
            self.dsp.z = [[0.0; 2]; 2];
            self.occ = Ramp::at(0.0);
            self.dsp.coef = self.dsp.coefficients(self.max_cutoff, 0.707);
            self.coef_target = self.dsp.coef;
            self.sub_left = 0;
        }
        self.occ.to(o, ramp_frames);
        self.wet.to(1.0, ramp_frames);
    }

    pub(crate) fn begin_block(&mut self, n: usize) -> bool {
        if self.wet.silent() || n == 0 {
            return false;
        }
        self.sub_left = 0;
        self.block_left = n;
        true
    }

    fn advance_sub(&mut self) {
        let k = SUB_FRAMES.min(self.block_left.max(1));
        self.dsp.coef = self.coef_target;
        let (w0, w1) = self.wet.advance(k as u32);
        let (_, o1) = self.occ.advance(k as u32);
        let cutoff = occlusion_cutoff_hz(o1).clamp(MIN_CUTOFF_HZ, self.max_cutoff);
        self.coef_target = self.dsp.coefficients(cutoff, 0.707);
        let inv = 1.0 / k as f32;
        self.wet_cur = w0;
        self.wet_step = (w1 - w0) * inv;
        for (s, (c, t)) in self.coef_step.iter_mut().zip(self.dsp.coef.iter().zip(self.coef_target.iter())) {
            *s = (t - c) * inv;
        }
        self.sub_left = k;
        self.block_left = self.block_left.saturating_sub(k);
    }

    #[inline]
    pub(crate) fn tick(&mut self, l: f32, r: f32) -> (f32, f32) {
        if self.sub_left == 0 {
            self.advance_sub();
        }
        self.sub_left -= 1;
        self.wet_cur += self.wet_step;
        for (c, s) in self.dsp.coef.iter_mut().zip(self.coef_step.iter()) {
            *c += s;
        }
        let g = self.wet_cur;
        let [b0, b1, a1, a2] = self.dsp.coef;
        let mut out = [l, r];
        for (x, z) in out.iter_mut().zip(&mut self.dsp.z) {
            let y = b0 * *x + z[0];
            z[0] = b1 * *x - a1 * y + z[1];
            z[1] = b0 * *x - a2 * y;
            *x += (y - *x) * g;
        }
        (out[0], out[1])
    }

    pub(crate) fn flush(&mut self) {
        for z in self.dsp.z.iter_mut().flatten() {
            *z = flush(*z);
            if !z.is_finite() {
                *z = 0.0;
            }
        }
    }
}

/// Freeverb tunings at 44.1 kHz.
const COMB_TUNING: [usize; 8] = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617];
const ALLPASS_TUNING: [usize; 4] = [556, 441, 341, 225];
const STEREO_SPREAD: usize = 23;
const FIXED_GAIN: f32 = 0.015;
const WET_GAIN: f32 = 3.0;
const ALLPASS_FEEDBACK: f32 = 0.5;

struct Comb {
    buf: Box<[f32]>,
    idx: usize,
    store: f32,
}

impl Comb {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)].into(), idx: 0, store: 0.0 }
    }

    #[inline]
    fn tick(&mut self, input: f32, damp: f32, feedback: f32) -> f32 {
        let out = self.buf[self.idx];
        self.store = flush(out * (1.0 - damp) + self.store * damp);
        self.buf[self.idx] = input + self.store * feedback;
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        out
    }
}

struct Allpass {
    buf: Box<[f32]>,
    idx: usize,
}

impl Allpass {
    fn new(len: usize) -> Self {
        Self { buf: vec![0.0; len.max(1)].into(), idx: 0 }
    }

    #[inline]
    fn tick(&mut self, input: f32) -> f32 {
        let delayed = self.buf[self.idx];
        self.buf[self.idx] = flush(input + delayed * ALLPASS_FEEDBACK);
        self.idx += 1;
        if self.idx == self.buf.len() {
            self.idx = 0;
        }
        delayed - input
    }
}

struct ReverbDsp {
    room: Ramp,
    damp: Ramp,
    /// 8 left, then 8 right.
    combs: Vec<Comb>,
    /// 4 left, then 4 right.
    allpasses: Vec<Allpass>,
}

impl ReverbDsp {
    fn new(p: Reverb, sample_rate: u32) -> Self {
        let scale = |n: usize| ((n as f64 * sample_rate as f64 / 44_100.0).round() as usize).max(1);
        let mut combs = Vec::with_capacity(16);
        let mut allpasses = Vec::with_capacity(8);
        for spread in [0, STEREO_SPREAD] {
            for t in COMB_TUNING {
                combs.push(Comb::new(scale(t + spread)));
            }
        }
        for spread in [0, STEREO_SPREAD] {
            for t in ALLPASS_TUNING {
                allpasses.push(Allpass::new(scale(t + spread)));
            }
        }
        Self { room: Ramp::at(p.room_size), damp: Ramp::at(p.damping), combs, allpasses }
    }

    fn reset(&mut self) {
        for c in &mut self.combs {
            c.buf.fill(0.0);
            c.store = 0.0;
        }
        for a in &mut self.allpasses {
            a.buf.fill(0.0);
        }
    }

    fn run(&mut self, chunk: &mut [f32], g0: f32, g1: f32) {
        let n = chunk.len() / 2;
        let (_, room) = self.room.advance(n as u32);
        let (_, damping) = self.damp.advance(n as u32);
        let feedback = 0.7 + 0.28 * room;
        let damp = 0.4 * damping;
        let step = (g1 - g0) / n as f32;
        let (combs_l, combs_r) = self.combs.split_at_mut(8);
        let (ap_l, ap_r) = self.allpasses.split_at_mut(4);
        let mut last = 0.0;
        for i in 0..n {
            let g = g0 + step * (i + 1) as f32;
            let (l, r) = (chunk[i * 2], chunk[i * 2 + 1]);
            let input = (l + r) * FIXED_GAIN;
            let mut wl = 0.0;
            let mut wr = 0.0;
            for c in combs_l.iter_mut() {
                wl += c.tick(input, damp, feedback);
            }
            for c in combs_r.iter_mut() {
                wr += c.tick(input, damp, feedback);
            }
            for a in ap_l.iter_mut() {
                wl = a.tick(wl);
            }
            for a in ap_r.iter_mut() {
                wr = a.tick(wr);
            }
            let (wl, wr) = (wl * WET_GAIN, wr * WET_GAIN);
            last = wl + wr;
            chunk[i * 2] = l + (wl - l) * g;
            chunk[i * 2 + 1] = r + (wr - r) * g;
        }
        if !last.is_finite() {
            self.reset();
            chunk.fill(0.0);
        }
    }
}
