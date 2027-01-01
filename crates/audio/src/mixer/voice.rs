//! Mixer constants, configuration, lock-free voice positions, voices and block resampling.

use std::sync::atomic::{AtomicU64, Ordering, fence};

use crate::{
    decode::{PcmStream, ReadStatus},
    effects::VoiceLowPass,
    host::BLOCK_FRAMES,
    ramp::Ramp,
    types::{BackgroundAction, BackgroundPolicy, ClipHandle, Tags, VoiceId},
};

pub(super) const BLOCK: u32 = BLOCK_FRAMES as u32;
/// Frames pulled from a stream per read, at most.
pub(super) const SCRATCH_FRAMES: usize = 4096;
pub(super) const SCRATCH_CHANNELS: usize = 8;
pub(super) const MAX_VOLUME: f32 = 16.0;
pub(super) const MIN_SPEED: f32 = 1.0 / 64.0;
pub(super) const MAX_SPEED: f32 = 16.0;
/// Source channel counts above this are rejected (Ogg allows up to 255).
pub(super) const MAX_SOURCE_CHANNELS: usize = 255;
/// Bounds the memory used to report each bus overflow once.
pub(super) const MAX_REPORTED_BUS_OVERFLOWS: usize = 256;
/// Frames (100 ms) a background change (duck, mute, un-duck) takes: longer than the one-block
/// ramp of the user commands so it is not abrupt. Pause and Stop use their normal ramps.
pub const BACKGROUND_RAMP_FRAMES: u32 = 4800;
/// Tags with a policy or a volume the mixer keeps track of.
pub const MAX_TAGS: usize = 64;
/// Frames (20 ms at 48 kHz) a positional pan / gain update takes.
pub const SPATIAL_RAMP_FRAMES: u32 = 960;

#[derive(Clone, Copy, Debug)]
pub struct MixerConfig {
    pub sample_rate: u32,
    pub max_voices: usize,
    pub max_buses: usize,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self { sample_rate: 48_000, max_voices: 64, max_buses: 32 }
    }
}

/// Voice positions for the game thread: `(voice id, source position in seconds)` slots, written by
/// the mixer once per block. An id of 0 marks an empty slot. Every voice owns one slot from its
/// start until it is removed, so a live voice never moves between slots. A slot is zeroed before it
/// is rewritten for another voice and readers re-check the id (a seqlock), so a position is never
/// paired with the wrong voice.
pub struct VoicePositions {
    ids: Box<[AtomicU64]>,
    secs: Box<[AtomicU64]>,
}

impl VoicePositions {
    pub(super) fn new(slots: usize) -> Self {
        Self { ids: (0..slots).map(|_| AtomicU64::new(0)).collect(), secs: (0..slots).map(|_| AtomicU64::new(0)).collect() }
    }

    /// Source position in seconds of a playing voice, `None` once it has finished.
    pub fn get(&self, v: VoiceId) -> Option<f64> {
        if v.0 == 0 {
            return None;
        }
        for (id, secs) in self.ids.iter().zip(self.secs.iter()) {
            if id.load(Ordering::Acquire) == v.0 {
                let bits = secs.load(Ordering::Relaxed);
                fence(Ordering::Acquire);
                if id.load(Ordering::Relaxed) == v.0 {
                    return Some(f64::from_bits(bits));
                }
            }
        }
        None
    }

    pub(super) fn publish(&self, voices: &[Voice]) {
        for v in voices {
            let (id, secs) = (&self.ids[v.slot], &self.secs[v.slot]);
            let bits = v.position_secs().to_bits();
            if id.load(Ordering::Relaxed) == v.id.0 {
                secs.store(bits, Ordering::Relaxed);
            } else {
                id.store(0, Ordering::Relaxed);
                fence(Ordering::Release);
                secs.store(bits, Ordering::Relaxed);
                id.store(v.id.0, Ordering::Release);
            }
        }
    }

    /// Empties a slot as soon as its voice is gone.
    pub(super) fn clear(&self, slot: usize) {
        self.ids[slot].store(0, Ordering::Release);
    }
}

/// Unity at the centre and never above 1; hard pan silences the far side.
fn pan_gains(pan: f32) -> (f32, f32) {
    ((1.0 - pan.max(0.0)).sqrt(), (1.0 + pan.min(0.0)).sqrt())
}

/// One source frame folded to stereo: mono is duplicated, extra channels are dropped.
type Frame = [f32; 2];

enum Fetch {
    Frame(Frame),
    Pending,
    End,
    /// A looping stream produced nothing after `seek(0)`.
    Empty,
}

enum Step {
    Ready,
    Pending,
    Done,
}

pub(super) enum Status {
    Alive,
    Done,
    Failed(String),
}

/// Frames read from the stream into the shared scratch, consumed within one block.
#[derive(Default)]
struct Feed {
    len: usize,
    idx: usize,
}

pub(super) struct Voice {
    pub(super) id: VoiceId,
    pub(super) clip: Option<ClipHandle>,
    pub(super) stream: Box<dyn PcmStream>,
    pub(super) src_rate: u32,
    pub(super) src_channels: usize,
    pub(super) bus: usize,
    pub(super) priority: u8,
    pub(super) looping: bool,
    pub(super) speed: f32,
    /// Source frames advanced per output frame, Q32.
    pub(super) step: u64,
    pub(super) vol: Ramp,
    pub(super) pan: Ramp,
    /// Positional pan (added to `pan`) and gain (multiplies `vol`); set by `SetSpatial`.
    pub(super) sp_pan: Ramp,
    pub(super) sp_gain: Ramp,
    pub(super) occlusion: VoiceLowPass,
    /// Pause / stop gain: 1 running, 0 paused or stopping.
    pub(super) run: Ramp,
    /// Paused by the user (`Pause`, `PauseTag`).
    pub(super) paused: bool,
    /// Held by the background policy; independent of `paused`.
    pub(super) bg_paused: bool,
    /// Background gain (duck / mute) and the action it was last set from.
    pub(super) bg: Ramp,
    pub(super) bg_action: BackgroundAction,
    pub(super) bg_override: Option<BackgroundPolicy>,
    pub(super) tags: Tags,
    /// Product of the volumes of the voice's tags.
    pub(super) tag_gain: Ramp,
    pub(super) stopping: bool,
    pub(super) finish_at_fade_end: bool,
    /// Interpolation endpoints, `filled` of them valid (0..=2).
    pub(super) s0: Frame,
    pub(super) s1: Frame,
    pub(super) filled: u8,
    /// The stream ended: `s1` is a repeat of the last frame.
    pub(super) ended: bool,
    /// Looped at `End` and no frame has arrived since (guards an async stream that is empty).
    pub(super) looped_empty: bool,
    /// This voice's `VoicePositions` slot.
    pub(super) slot: usize,
    /// Q32 position between `s0` and `s1`.
    pub(super) frac: u64,
    /// Source frames to advance before the next output frame.
    pub(super) owed: u64,
    /// Index of the next frame to read from the stream.
    pub(super) src_pos: u64,
    /// Source frames this block still has to pull (sizes the reads exactly).
    pub(super) budget: u64,
}

pub(super) fn step_q32(src_rate: u32, speed: f32, out_rate: u32) -> u64 {
    let step = src_rate as f64 / out_rate as f64 * speed as f64;
    (step * 4_294_967_296.0).round().clamp(1.0, 256.0 * 4_294_967_296.0) as u64
}

/// The background gain of an action; `Pause` leaves the gain as it is, `Stop` never gets here.
pub(super) fn action_gain(a: BackgroundAction) -> Option<f32> {
    match a {
        BackgroundAction::Keep => Some(1.0),
        BackgroundAction::Duck(g) => Some(g.clamp(0.0, 1.0)),
        BackgroundAction::Mute => Some(0.0),
        BackgroundAction::Pause | BackgroundAction::Stop => None,
    }
}

impl Voice {
    /// Points the run ramp at what the pause flags ask for (a stopping voice keeps ramping out).
    pub(super) fn sync_run(&mut self) {
        if !self.stopping {
            let target = if self.paused || self.bg_paused { 0.0 } else { 1.0 };
            // Same target: keep the ramp that is already running (do not stretch it).
            if target != self.run.target {
                self.run.to(target, BLOCK);
            }
        }
    }

    fn position_secs(&self) -> f64 {
        self.src_pos.saturating_sub(self.filled as u64) as f64 / self.src_rate as f64
    }

    pub(super) fn reset_resampler(&mut self, frame: u64) {
        self.filled = 0;
        self.ended = false;
        self.looped_empty = false;
        self.frac = 0;
        self.owed = 0;
        self.src_pos = frame;
    }

    fn read(&mut self, scratch: &mut [f32], frames: usize) -> Result<ReadStatus, String> {
        let status = self.stream.read(&mut scratch[..frames * self.src_channels]).map_err(|e| e.to_string())?;
        match status {
            ReadStatus::Frames(0) => Err("stream returned an empty read".to_string()),
            ReadStatus::Frames(k) => Ok(ReadStatus::Frames(k.min(frames))),
            other => Ok(other),
        }
    }

    /// The next source frame, reading a chunk through `scratch` when the feed is used up.
    fn fetch(&mut self, feed: &mut Feed, scratch: &mut [f32]) -> Result<Fetch, String> {
        if feed.idx >= feed.len {
            let ch = self.src_channels;
            let want = (self.budget as usize).clamp(1, scratch.len() / ch);
            let mut status = self.read(scratch, want)?;
            if status == ReadStatus::End && self.looping {
                if self.looped_empty {
                    return Ok(Fetch::Empty);
                }
                self.stream.seek(0).map_err(|e| e.to_string())?;
                self.src_pos = 0;
                self.looped_empty = true;
                status = self.read(scratch, want)?;
                if status == ReadStatus::End {
                    return Ok(Fetch::Empty);
                }
            }
            match status {
                ReadStatus::Frames(k) => {
                    self.looped_empty = false;
                    feed.len = k;
                    feed.idx = 0;
                }
                ReadStatus::Pending => return Ok(Fetch::Pending),
                ReadStatus::End => return Ok(Fetch::End),
            }
        }
        let base = feed.idx * self.src_channels;
        feed.idx += 1;
        self.src_pos += 1;
        self.budget = self.budget.saturating_sub(1);
        // Clamped so interpolation and gain sums can never overflow to infinity (and then NaN).
        let clean = |x: f32| if x.is_finite() { x.clamp(-1e6, 1e6) } else { 0.0 };
        let l = clean(scratch[base]);
        let r = if self.src_channels >= 2 { clean(scratch[base + 1]) } else { l };
        Ok(Fetch::Frame([l, r]))
    }

    /// Brings one more source frame into the interpolation pair.
    fn step(&mut self, feed: &mut Feed, scratch: &mut [f32]) -> Result<Step, String> {
        Ok(match self.fetch(feed, scratch)? {
            Fetch::Frame(f) => {
                match self.filled {
                    0 => {
                        self.s0 = f;
                        self.filled = 1;
                    }
                    1 => {
                        self.s1 = f;
                        self.filled = 2;
                    }
                    _ => {
                        self.s0 = self.s1;
                        self.s1 = f;
                    }
                }
                self.ended = false;
                Step::Ready
            }
            Fetch::Pending => Step::Pending,
            Fetch::Empty => Step::Done,
            Fetch::End if self.ended || self.filled == 0 => Step::Done,
            Fetch::End => {
                // Hold the last frame so it is output once; the next advance finishes the voice.
                self.ended = true;
                if self.filled == 1 {
                    self.s1 = self.s0;
                    self.filled = 2;
                } else {
                    self.s0 = self.s1;
                }
                Step::Ready
            }
        })
    }

    /// Makes `s0`/`s1` valid for the next output frame.
    fn prepare_output(&mut self, feed: &mut Feed, scratch: &mut [f32]) -> Result<Step, String> {
        while self.filled < 2 {
            match self.step(feed, scratch)? {
                Step::Ready => {}
                other => return Ok(other),
            }
        }
        while self.owed > 0 {
            match self.step(feed, scratch)? {
                Step::Ready => self.owed -= 1,
                other => return Ok(other),
            }
        }
        Ok(Step::Ready)
    }
}

/// Mixes one voice into `acc` (stereo, `n` frames).
pub(super) fn process_voice(v: &mut Voice, n: usize, scratch: &mut [f32], acc: &mut [f32]) -> Status {
    let nf = n as u32;
    let (run0, run1) = v.run.advance(nf);
    // A held (paused and fully ramped out) voice freezes its fades too.
    let held = (v.paused || v.bg_paused) && run0 == 0.0 && run1 == 0.0;
    if !held {
        let (vol0, vol1) = v.vol.advance(nf);
        let (pan0, pan1) = v.pan.advance(nf);
        let (bg0, bg1) = v.bg.advance(nf);
        let (tg0, tg1) = v.tag_gain.advance(nf);
        let (sp0, sp1) = v.sp_pan.advance(nf);
        let (sg0, sg1) = v.sp_gain.advance(nf);
        let (vol0, vol1) = (vol0 * bg0 * tg0 * sg0, vol1 * bg1 * tg1 * sg1);
        let (pl0, pr0) = pan_gains((pan0 + sp0).clamp(-1.0, 1.0));
        let (pl1, pr1) = pan_gains((pan1 + sp1).clamp(-1.0, 1.0));
        let (gl0, gr0) = (vol0 * run0 * pl0, vol0 * run0 * pr0);
        let (gl1, gr1) = (vol1 * run1 * pl1, vol1 * run1 * pr1);
        let inv = 1.0 / n as f32;
        let (dl, dr) = ((gl1 - gl0) * inv, (gr1 - gr0) * inv);
        v.budget = (2 - v.filled as u64) + v.owed + ((v.frac + (n as u64 - 1) * v.step) >> 32);
        let mut feed = Feed::default();
        let occ_on = v.occlusion.begin_block(n);
        for i in 0..n {
            match v.prepare_output(&mut feed, scratch) {
                Ok(Step::Ready) => {}
                Ok(Step::Pending) => break,
                Ok(Step::Done) => return Status::Done,
                Err(msg) => return Status::Failed(msg),
            }
            let (l, r) = if v.frac == 0 {
                (v.s0[0], v.s0[1])
            } else {
                // 24 bits fit an f32 mantissa exactly.
                let w = (v.frac >> 8) as f32 * (1.0 / 16_777_216.0);
                (v.s0[0] + (v.s1[0] - v.s0[0]) * w, v.s0[1] + (v.s1[1] - v.s0[1]) * w)
            };
            let (l, r) = if occ_on { v.occlusion.tick(l, r) } else { (l, r) };
            let k = (i + 1) as f32;
            acc[i * 2] += l * (gl0 + dl * k);
            acc[i * 2 + 1] += r * (gr0 + dr * k);
            let t = v.frac + v.step;
            v.owed += t >> 32;
            v.frac = t & 0xFFFF_FFFF;
        }
        if occ_on {
            v.occlusion.flush();
        }
        if v.finish_at_fade_end && v.vol.left == 0 {
            if v.vol.cur == 0.0 {
                return Status::Done;
            }
            // Faded to a non-zero level: ramp out over one block instead of cutting.
            v.finish_at_fade_end = false;
            v.stopping = true;
            v.run.to(0.0, BLOCK);
        }
    }
    if v.stopping && v.run.silent() {
        return Status::Done;
    }
    Status::Alive
}

/// The last line of defence for the output: finite and within [-1, 1].
pub(super) fn limit(y: f32) -> f32 {
    if y.is_finite() { y.clamp(-1.0, 1.0) } else { 0.0 }
}
