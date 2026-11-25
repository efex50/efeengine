//! The mixer: voices, buses, resampling, ramps. Pure and single-threaded; a host drives it.
//!
//! Design in short:
//! - Output is stereo at `MixerConfig::sample_rate`, rendered in blocks of [`BLOCK_FRAMES`].
//! - Every gain (voice volume, fade, pause/stop, pan, bus, master) is a [`Ramp`]: its value at the
//!   start and at the end of a block are known, and the block interpolates linearly between them,
//!   so any change reaches its target over one block without a click.
//! - Each voice resamples with linear interpolation between two consecutive source frames (`s0`,
//!   `s1`) and a Q32 fixed-point phase. Integer phase makes the number of source frames a block
//!   needs exactly predictable, so frames are pulled through one shared scratch buffer, with no
//!   leftover between blocks and no per-voice buffers. At step 1.0 the phase stays 0 and the output
//!   is bit-exact. The previous frame is kept across loop seams and render calls.

use std::{
    collections::HashMap,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering, fence},
    },
};

use efeengine_core::ecs::WindowActivity;

use crate::{
    commands::AudioCommand,
    decode::{ClipInfo, PcmClip, PcmStream, PreparedClip, ReadStatus},
    effects::{EffectSlot, EffectState},
    host::BLOCK_FRAMES,
    types::{AudioEvent, BackgroundAction, BackgroundPolicy, Bus, ClipHandle, PlayParams, Tag, Tags, VoiceId},
};

const BLOCK: u32 = BLOCK_FRAMES as u32;
/// Frames pulled from a stream per read, at most.
const SCRATCH_FRAMES: usize = 4096;
const SCRATCH_CHANNELS: usize = 8;
const MAX_VOLUME: f32 = 16.0;
const MIN_SPEED: f32 = 1.0 / 64.0;
const MAX_SPEED: f32 = 16.0;
/// Source channel counts above this are rejected (Ogg allows up to 255).
const MAX_SOURCE_CHANNELS: usize = 255;
/// Bounds the memory used to report each bus overflow once.
const MAX_REPORTED_BUS_OVERFLOWS: usize = 256;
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
    fn new(slots: usize) -> Self {
        Self {
            ids: (0..slots).map(|_| AtomicU64::new(0)).collect(),
            secs: (0..slots).map(|_| AtomicU64::new(0)).collect(),
        }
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

    fn publish(&self, voices: &[Voice]) {
        for v in voices {
            let (id, secs) = (&self.ids[v.slot], &self.secs[v.slot]);
            let bits = v.position_secs().to_bits();
            if id.load(Ordering::Relaxed) != v.id.0 {
                id.store(0, Ordering::Relaxed);
                fence(Ordering::Release);
                secs.store(bits, Ordering::Relaxed);
                id.store(v.id.0, Ordering::Release);
            } else {
                secs.store(bits, Ordering::Relaxed);
            }
        }
    }

    /// Empties a slot as soon as its voice is gone.
    fn clear(&self, slot: usize) {
        self.ids[slot].store(0, Ordering::Release);
    }
}

/// A gain that moves linearly to `target` over `left` frames.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Ramp {
    pub(crate) cur: f32,
    pub(crate) target: f32,
    pub(crate) left: u32,
}

impl Ramp {
    pub(crate) fn at(v: f32) -> Self {
        Self { cur: v, target: v, left: 0 }
    }

    pub(crate) fn to(&mut self, target: f32, frames: u32) {
        self.target = target;
        self.left = if target == self.cur { 0 } else { frames.max(1) };
        if self.left == 0 {
            self.cur = target;
        }
    }

    /// Moves `n` frames ahead and returns the values at the start and at the end of that span.
    pub(crate) fn advance(&mut self, n: u32) -> (f32, f32) {
        let start = self.cur;
        if self.left <= n {
            self.cur = self.target;
            self.left = 0;
        } else {
            self.cur += (self.target - self.cur) * (n as f32 / self.left as f32);
            self.left -= n;
        }
        (start, self.cur)
    }

    fn silent(&self) -> bool {
        self.left == 0 && self.cur == 0.0
    }
}

/// Unity at the centre and never above 1; hard pan silences the far side.
fn pan_gains(pan: f32) -> (f32, f32) {
    ((1.0 - pan.max(0.0)).sqrt(), (1.0 + pan.min(0.0)).sqrt())
}

struct BusState {
    id: Bus,
    volume: f32,
    muted: bool,
    gain: Ramp,
    acc: Box<[f32]>,
    used: bool,
    policy: BackgroundPolicy,
    /// The effect (see `effects.rs`) and the one it replaced, still fading out.
    fx: Option<EffectSlot>,
    fx_out: Option<EffectSlot>,
    /// Frames since the bus last had input (decides when an effect tail is over).
    idle: usize,
}

impl BusState {
    fn new(id: Bus) -> Self {
        Self { id, volume: 1.0, muted: false, gain: Ramp::at(1.0), acc: vec![0.0; BLOCK_FRAMES * 2].into(),
            used: false,
            policy: if id == Bus::NOTIFY { BackgroundPolicy::KEEP } else { BackgroundPolicy::DEFAULT },
            fx: None,
            fx_out: None,
            idle: 0,
        }
    }

    fn target_gain(&self) -> f32 {
        if self.muted { 0.0 } else { self.volume }
    }

    /// Runs the effects over the first `n` frames of `acc` (`input` = the bus had input this
    /// block). Returns false when there is nothing to process and the block can be skipped.
    /// Effects that finished fading out go to `retired` (or are dropped when it is full).
    fn run_effects(&mut self, n: usize, input: bool, retired: &mut Vec<EffectState>) -> bool {
        if self.fx.is_none() && self.fx_out.is_none() {
            return false;
        }
        self.idle = if input { 0 } else { self.idle.saturating_add(n) };
        let tail = self.fx.iter().chain(self.fx_out.iter()).map(|s| s.fx.tail_frames()).max().unwrap_or(0);
        if !input && self.idle > tail {
            return false;
        }
        let buf = &mut self.acc[..n * 2];
        if let Some(s) = &mut self.fx_out {
            s.process(buf);
        }
        if self.fx_out.as_ref().is_some_and(|s| s.finished())
            && let Some(s) = self.fx_out.take()
        {
            retire(retired, *s.fx);
        }
        if let Some(s) = &mut self.fx {
            s.process(buf);
        }
        true
    }
}

/// Parks a finished effect for `Mixer::free_retired` (never freed inside `render`; if the list is
/// full, which needs more than `4 * max_buses` pending frees, it is dropped here).
fn retire(retired: &mut Vec<EffectState>, fx: EffectState) {
    if retired.len() < retired.capacity() {
        retired.push(fx);
    }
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

enum Status {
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

struct Voice {
    id: VoiceId,
    clip: Option<ClipHandle>,
    stream: Box<dyn PcmStream>,
    src_rate: u32,
    src_channels: usize,
    bus: usize,
    priority: u8,
    looping: bool,
    speed: f32,
    /// Source frames advanced per output frame, Q32.
    step: u64,
    vol: Ramp,
    pan: Ramp,
    /// Positional pan (added to `pan`) and gain (multiplies `vol`); set by `SetSpatial`.
    sp_pan: Ramp,
    sp_gain: Ramp,
    /// Pause / stop gain: 1 running, 0 paused or stopping.
    run: Ramp,
    /// Paused by the user (`Pause`, `PauseTag`).
    paused: bool,
    /// Held by the background policy; independent of `paused`.
    bg_paused: bool,
    /// Background gain (duck / mute) and the action it was last set from.
    bg: Ramp,
    bg_action: BackgroundAction,
    bg_override: Option<BackgroundPolicy>,
    tags: Tags,
    /// Product of the volumes of the voice's tags.
    tag_gain: Ramp,
    stopping: bool,
    finish_at_fade_end: bool,
    /// Interpolation endpoints, `filled` of them valid (0..=2).
    s0: Frame,
    s1: Frame,
    filled: u8,
    /// The stream ended: `s1` is a repeat of the last frame.
    ended: bool,
    /// Looped at `End` and no frame has arrived since (guards an async stream that is empty).
    looped_empty: bool,
    /// This voice's `VoicePositions` slot.
    slot: usize,
    /// Q32 position between `s0` and `s1`.
    frac: u64,
    /// Source frames to advance before the next output frame.
    owed: u64,
    /// Index of the next frame to read from the stream.
    src_pos: u64,
    /// Source frames this block still has to pull (sizes the reads exactly).
    budget: u64,
}

fn step_q32(src_rate: u32, speed: f32, out_rate: u32) -> u64 {
    let step = src_rate as f64 / out_rate as f64 * speed as f64;
    (step * 4_294_967_296.0).round().clamp(1.0, 256.0 * 4_294_967_296.0) as u64
}

/// The background gain of an action; `Pause` leaves the gain as it is, `Stop` never gets here.
fn action_gain(a: BackgroundAction) -> Option<f32> {
    match a {
        BackgroundAction::Keep => Some(1.0),
        BackgroundAction::Duck(g) => Some(g.clamp(0.0, 1.0)),
        BackgroundAction::Mute => Some(0.0),
        BackgroundAction::Pause | BackgroundAction::Stop => None,
    }
}

impl Voice {
    /// Points the run ramp at what the pause flags ask for (a stopping voice keeps ramping out).
    fn sync_run(&mut self) {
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

    fn reset_resampler(&mut self, frame: u64) {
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
fn process_voice(v: &mut Voice, n: usize, scratch: &mut [f32], acc: &mut [f32]) -> Status {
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
            let k = (i + 1) as f32;
            acc[i * 2] += l * (gl0 + dl * k);
            acc[i * 2 + 1] += r * (gr0 + dr * k);
            let t = v.frac + v.step;
            v.owed += t >> 32;
            v.frac = t & 0xFFFF_FFFF;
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
fn limit(y: f32) -> f32 {
    if y.is_finite() { y.clamp(-1.0, 1.0) } else { 0.0 }
}

pub struct Mixer {
    cfg: MixerConfig,
    events: flume::Sender<AudioEvent>,
    clips: HashMap<ClipHandle, Arc<dyn PreparedClip>>,
    /// In creation order, so "oldest" is the lowest index.
    voices: Vec<Voice>,
    /// `buses[0]` is MASTER.
    buses: Vec<BusState>,
    bus_overflow: Vec<u32>,
    scratch: Vec<f32>,
    positions: Arc<VoicePositions>,
    /// Unused `VoicePositions` slots; there is one per voice that can exist.
    free_slots: Vec<usize>,
    activity: WindowActivity,
    /// Per-tag policy and volume, at most [`MAX_TAGS`].
    tag_table: Vec<TagState>,
    tag_overflow: Vec<u32>,
    /// Running async preloads (see [`Mixer::poll_preloads`]).
    preloads: Vec<PreloadJob>,
    /// Effect states waiting to be freed outside `render`.
    retired: Vec<EffectState>,
}

/// An async clip being decoded to PCM in the background.
struct PreloadJob {
    handle: ClipHandle,
    stream: Box<dyn PcmStream>,
    info: ClipInfo,
    samples: Vec<f32>,
}

/// Most frames one preload job reads per [`Mixer::poll_preloads`] call (about one second at 48 kHz).
const PRELOAD_BUDGET_FRAMES: usize = 48_000;

struct TagState {
    tag: Tag,
    policy: Option<BackgroundPolicy>,
    volume: f32,
}

impl Mixer {
    /// `events` must be an unbounded channel: the mixer never blocks on it and drops an event when
    /// it is full.
    pub fn new(cfg: MixerConfig, events: flume::Sender<AudioEvent>) -> Self {
        let cfg = MixerConfig {
            sample_rate: cfg.sample_rate.max(1),
            max_voices: cfg.max_voices.max(1),
            max_buses: cfg.max_buses.max(1),
        };
        let mut buses = Vec::with_capacity(cfg.max_buses);
        buses.push(BusState::new(Bus::MASTER));
        Self {
            cfg,
            events,
            clips: HashMap::new(),
            // Room for ramping-out voices on top of the active ones.
            voices: Vec::with_capacity(cfg.max_voices * 2),
            buses,
            bus_overflow: Vec::with_capacity(16),
            scratch: vec![0.0; SCRATCH_FRAMES * SCRATCH_CHANNELS],
            positions: Arc::new(VoicePositions::new(cfg.max_voices * 2)),
            free_slots: (0..cfg.max_voices * 2).rev().collect(),
            activity: WindowActivity::Focused,
            tag_table: Vec::with_capacity(MAX_TAGS),
            tag_overflow: Vec::with_capacity(16),
            preloads: Vec::new(),
            retired: Vec::with_capacity(cfg.max_buses * 4),
        }
    }

    /// Frees the effects that finished fading out (not done in `render`, which must not touch the allocator).
    fn free_retired(&mut self) {
        self.retired.clear();
    }

    /// Advances the async preloads (`AudioCommand::Preload`): reads each job for at most about one
    /// second of frames, and leaves it for the next call as soon as it returns `Pending`, so an
    /// event loop can run the decoder's callbacks in between. A finished job replaces the encoded
    /// clip by PCM and emits `Ready`; a failed one emits `Error` and keeps the encoded clip.
    pub fn poll_preloads(&mut self) {
        self.free_retired();
        if self.preloads.is_empty() {
            return;
        }
        let mut jobs = std::mem::take(&mut self.preloads);
        jobs.retain_mut(|job| !self.poll_job(job));
        // `poll_job` cannot add jobs, so nothing was pushed meanwhile.
        self.preloads = jobs;
    }

    /// True when the job is over (done or failed).
    fn poll_job(&mut self, job: &mut PreloadJob) -> bool {
        let ch = job.info.channels.max(1) as usize;
        let mut buf = vec![0.0; 4096 * ch];
        let mut budget = PRELOAD_BUDGET_FRAMES;
        while budget > 0 {
            match job.stream.read(&mut buf) {
                Ok(ReadStatus::Frames(0)) => {
                    self.emit(AudioEvent::Error(Some(job.handle), "decoder returned an empty read".into()));
                    return true;
                }
                Ok(ReadStatus::Frames(n)) => {
                    let n = n.min(4096);
                    job.samples.extend_from_slice(&buf[..n * ch]);
                    budget = budget.saturating_sub(n);
                }
                Ok(ReadStatus::Pending) => return false,
                Ok(ReadStatus::End) => {
                    let samples = std::mem::take(&mut job.samples);
                    let clip = PcmClip::new(samples.into(), job.info.sample_rate, job.info.channels);
                    self.clips.insert(job.handle, Arc::new(clip));
                    self.emit(AudioEvent::Ready(job.handle));
                    return true;
                }
                Err(e) => {
                    self.emit(AudioEvent::Error(Some(job.handle), format!("preload failed: {e}")));
                    return true;
                }
            }
        }
        false
    }

    pub fn config(&self) -> &MixerConfig {
        &self.cfg
    }

    /// The activity the mixer is following.
    pub fn activity(&self) -> WindowActivity {
        self.activity
    }

    /// Voices not yet finished, including ones ramping out.
    pub fn voice_count(&self) -> usize {
        self.voices.len()
    }

    /// Shared lock-free table of voice positions, readable from the game thread.
    pub fn positions(&self) -> Arc<VoicePositions> {
        self.positions.clone()
    }

    fn emit(&self, e: AudioEvent) {
        let _ = self.events.try_send(e);
    }

    fn voice_index(&self, id: VoiceId) -> Option<usize> {
        self.voices.iter().position(|v| v.id == id)
    }

    /// The index of `bus`, created on first use; `None` (reported once) when there is no room.
    /// The flag is true when the bus was just created.
    fn bus_index(&mut self, bus: Bus) -> Option<(usize, bool)> {
        if let Some(i) = self.buses.iter().position(|b| b.id == bus) {
            return Some((i, false));
        }
        if self.buses.len() < self.cfg.max_buses {
            self.buses.push(BusState::new(bus));
            return Some((self.buses.len() - 1, true));
        }
        if !self.bus_overflow.contains(&bus.0) && self.bus_overflow.len() < MAX_REPORTED_BUS_OVERFLOWS {
            self.bus_overflow.push(bus.0);
            self.emit(AudioEvent::Error(None, format!("too many buses (max {}); bus {:#010x} ignored", self.cfg.max_buses, bus.0)));
        }
        None
    }

    pub fn apply(&mut self, cmd: AudioCommand) {
        self.free_retired();
        match cmd {
            AudioCommand::AddClip { handle, clip } => {
                self.preloads.retain(|j| j.handle != handle);
                self.clips.insert(handle, clip);
            }
            AudioCommand::Preload { handle, clip } => {
                self.preloads.retain(|j| j.handle != handle);
                self.clips.insert(handle, clip.clone());
                match clip.open() {
                    Ok(stream) => {
                        let info = stream.info();
                        let ch = info.channels.max(1) as usize;
                        // The length is only a hint: never allocate more than 16M samples up front.
                        let hint = info.len_frames.and_then(|n| usize::try_from(n).ok()).and_then(|n| n.checked_mul(ch));
                        let samples = Vec::with_capacity(hint.map_or(0, |c| c.min(16 * 1024 * 1024)));
                        self.preloads.push(PreloadJob { handle, stream, info, samples });
                    }
                    Err(e) => self.emit(AudioEvent::Error(Some(handle), format!("preload failed: {e}"))),
                }
            }
            AudioCommand::RemoveClip(handle) => {
                self.preloads.retain(|j| j.handle != handle);
                self.clips.remove(&handle);
            }
            AudioCommand::Play { voice, clip, params } => {
                // Nothing existing is touched until the new voice is known to start.
                let Some(victim) = self.check(voice, Some(clip), &params) else {
                    return;
                };
                let Some(prepared) = self.clips.get(&clip).cloned() else {
                    self.reject(voice, Some(clip), format!("unknown clip {}", clip.0));
                    return;
                };
                match prepared.open() {
                    Ok(stream) => self.start(voice, Some(clip), stream, params, victim),
                    Err(e) => self.reject(voice, Some(clip), e.to_string()),
                }
            }
            AudioCommand::PlayStream { voice, stream, params } => {
                if let Some(victim) = self.check(voice, None, &params) {
                    self.start(voice, None, stream, params, victim);
                }
            }
            AudioCommand::Stop(id) => {
                if let Some(i) = self.voice_index(id) {
                    self.begin_stop(i);
                }
            }
            AudioCommand::StopAll => {
                let mut i = 0;
                while i < self.voices.len() {
                    let before = self.voices.len();
                    self.begin_stop(i);
                    if self.voices.len() == before {
                        i += 1;
                    }
                }
            }
            AudioCommand::Pause(id) => {
                if let Some(v) = self.voice_mut(id) {
                    v.paused = true;
                    v.sync_run();
                }
            }
            AudioCommand::Resume(id) => {
                if let Some(v) = self.voice_mut(id).filter(|v| !v.stopping) {
                    v.paused = false;
                    v.sync_run();
                }
            }
            AudioCommand::SetVolume { voice, volume } => {
                if volume.is_finite()
                    && let Some(v) = self.voice_mut(voice) {
                        v.vol.to(volume.clamp(0.0, MAX_VOLUME), BLOCK);
                        v.finish_at_fade_end = false;
                    }
            }
            AudioCommand::SetPan { voice, pan } => {
                if pan.is_finite()
                    && let Some(v) = self.voice_mut(voice) {
                        v.pan.to(pan.clamp(-1.0, 1.0), BLOCK);
                    }
            }
            AudioCommand::SetSpeed { voice, speed } => {
                let out_rate = self.cfg.sample_rate;
                if speed.is_finite()
                    && let Some(v) = self.voice_mut(voice) {
                        v.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
                        v.step = step_q32(v.src_rate, v.speed, out_rate);
                    }
            }
            AudioCommand::Seek { voice, secs } => {
                if secs.is_finite()
                    && let Some(i) = self.voice_index(voice) {
                        let v = &mut self.voices[i];
                        let frame = (secs.max(0.0) * v.src_rate as f64).round() as u64;
                        match v.stream.seek(frame) {
                            Ok(()) => v.reset_resampler(frame),
                            Err(e) => self.fail(i, e.to_string()),
                        }
                    }
            }
            AudioCommand::FadeTo { voice, volume, secs, stop_at_end } => {
                if volume.is_finite() && secs.is_finite() {
                    let rate = self.cfg.sample_rate as f64;
                    if let Some(v) = self.voice_mut(voice) {
                        let frames = if secs > 0.0 { (secs as f64 * rate).round().min(u32::MAX as f64) as u32 } else { BLOCK };
                        v.vol.to(volume.clamp(0.0, MAX_VOLUME), frames);
                        if stop_at_end && secs > 0.0 && v.vol.left == 0 {
                            // Already at the target: still last `secs` before stopping.
                            v.vol.left = frames.max(1);
                        }
                        v.finish_at_fade_end = stop_at_end;
                    }
                }
            }
            AudioCommand::SetLooping { voice, looping } => {
                if let Some(v) = self.voice_mut(voice) {
                    v.looping = looping;
                }
            }
            AudioCommand::SetBusVolume { bus, volume } => {
                if volume.is_finite()
                    && let Some((i, new)) = self.bus_index(bus) {
                        let b = &mut self.buses[i];
                        b.volume = volume.clamp(0.0, MAX_VOLUME);
                        b.gain.to(b.target_gain(), BLOCK);
                        if new {
                            b.gain = Ramp::at(b.target_gain());
                        }
                    }
            }
            AudioCommand::SetBusMute { bus, muted } => {
                if let Some((i, new)) = self.bus_index(bus) {
                    let b = &mut self.buses[i];
                    b.muted = muted;
                    b.gain.to(b.target_gain(), BLOCK);
                    if new {
                        b.gain = Ramp::at(b.target_gain());
                    }
                }
            }
            AudioCommand::SetActivity(a) => {
                if a != self.activity {
                    self.activity = a;
                    self.refresh_background(|_| true);
                }
            }
            AudioCommand::SetBusBackground { bus, policy } => {
                if policy.is_finite()
                    && let Some((i, _)) = self.bus_index(bus) {
                        self.buses[i].policy = policy;
                        self.refresh_background(|v| v.bus == i);
                    }
            }
            AudioCommand::SetTagBackground { tag, policy } => {
                if policy.is_finite()
                    && let Some(i) = self.tag_index(tag) {
                        self.tag_table[i].policy = Some(policy);
                        self.refresh_background(|v| v.tags.contains(tag));
                    }
            }
            AudioCommand::StopTag(tag) => {
                let mut i = 0;
                while i < self.voices.len() {
                    let before = self.voices.len();
                    if self.voices[i].tags.contains(tag) {
                        self.begin_stop(i);
                    }
                    if self.voices.len() == before {
                        i += 1;
                    }
                }
            }
            AudioCommand::PauseTag(tag) => {
                for v in self.voices.iter_mut().filter(|v| v.tags.contains(tag)) {
                    v.paused = true;
                    v.sync_run();
                }
            }
            AudioCommand::ResumeTag(tag) => {
                for v in self.voices.iter_mut().filter(|v| v.tags.contains(tag) && !v.stopping) {
                    v.paused = false;
                    v.sync_run();
                }
            }
            AudioCommand::SetBusEffect { bus, effect } => self.set_bus_effect(bus, effect),
            AudioCommand::SetBusEffectParams { bus, params } => {
                if let Some(i) = self.buses.iter().position(|b| b.id == bus)
                    && let Some(slot) = &mut self.buses[i].fx
                {
                    slot.fx.set_params(&params);
                }
            }
            AudioCommand::SetSpatial { voice, pan, gain } => {
                if pan.is_finite()
                    && gain.is_finite()
                    && let Some(v) = self.voice_mut(voice)
                {
                    v.sp_pan.to(pan.clamp(-1.0, 1.0), SPATIAL_RAMP_FRAMES);
                    v.sp_gain.to(gain.clamp(0.0, 1.0), SPATIAL_RAMP_FRAMES);
                }
            }
            AudioCommand::SetTagVolume { tag, volume } => {
                if volume.is_finite()
                    && let Some(i) = self.tag_index(tag) {
                        self.tag_table[i].volume = volume.clamp(0.0, MAX_VOLUME);
                        for j in 0..self.voices.len() {
                            if self.voices[j].tags.contains(tag) {
                                let g = self.tags_gain(&self.voices[j].tags);
                                self.voices[j].tag_gain.to(g, BLOCK);
                            }
                        }
                    }
            }
        }
    }

    fn set_bus_effect(&mut self, bus: Bus, effect: Option<Box<EffectState>>) {
        if let Some(fx) = &effect
            && fx.sample_rate() != self.cfg.sample_rate
        {
            self.emit(AudioEvent::Error(
                None,
                format!("bus effect built for {} Hz, mixer runs at {} Hz: ignored", fx.sample_rate(), self.cfg.sample_rate),
            ));
            return;
        }
        let i = if effect.is_some() { self.bus_index(bus).map(|(i, _)| i) } else { self.buses.iter().position(|b| b.id == bus) };
        let Some(i) = i else { return };
        let b = &mut self.buses[i];
        match effect {
            None => {
                if let Some(mut old) = b.fx.take() {
                    old.fade_out();
                    if let Some(older) = b.fx_out.replace(old) {
                        retire(&mut self.retired, *older.fx);
                    }
                }
            }
            Some(new) => {
                if let Some(cur) = &mut b.fx
                    && cur.fx.kind() == new.kind()
                {
                    // Same kind: keep the running state, glide to the new parameters.
                    cur.fx.adopt_params(&new);
                    cur.fade_in();
                    retire(&mut self.retired, *new);
                    return;
                }
                if let Some(mut old) = b.fx.take() {
                    old.fade_out();
                    if let Some(older) = b.fx_out.replace(old) {
                        retire(&mut self.retired, *older.fx);
                    }
                }
                b.fx = Some(EffectSlot::new(new));
            }
        }
    }

    /// The index of `tag` in the table, added on first use; `None` (reported once per tag) when full.
    fn tag_index(&mut self, tag: Tag) -> Option<usize> {
        if let Some(i) = self.tag_table.iter().position(|t| t.tag == tag) {
            return Some(i);
        }
        if self.tag_table.len() < MAX_TAGS {
            self.tag_table.push(TagState { tag, policy: None, volume: 1.0 });
            return Some(self.tag_table.len() - 1);
        }
        if !self.tag_overflow.contains(&tag.0) && self.tag_overflow.len() < MAX_REPORTED_BUS_OVERFLOWS {
            self.tag_overflow.push(tag.0);
            self.emit(AudioEvent::Error(None, format!("too many tags (max {MAX_TAGS}); tag {:#010x} ignored", tag.0)));
        }
        None
    }

    /// Product of the volumes of `tags` (1 for tags the table does not know).
    fn tags_gain(&self, tags: &Tags) -> f32 {
        tags.iter().map(|t| self.tag_table.iter().find(|s| s.tag == t).map_or(1.0, |s| s.volume)).product()
    }

    /// The background action of a voice now: its own override, else the most permissive of its
    /// tags' policies, else its bus's policy. Focused is always `Keep`.
    fn resolve(&self, bus: usize, over: Option<BackgroundPolicy>, tags: &Tags) -> BackgroundAction {
        if self.activity == WindowActivity::Focused {
            return BackgroundAction::Keep;
        }
        let a = self.activity;
        if let Some(p) = over {
            return p.action(a);
        }
        let mut best: Option<BackgroundAction> = None;
        for t in tags.iter() {
            if let Some(p) = self.tag_table.iter().find(|s| s.tag == t).and_then(|s| s.policy) {
                let act = p.action(a);
                best = Some(best.map_or(act, |b| b.most_permissive(act)));
            }
        }
        best.unwrap_or_else(|| self.buses[bus].policy.action(a))
    }

    /// Re-resolves the voices `pick` selects and ramps them to their new action.
    fn refresh_background(&mut self, pick: impl Fn(&Voice) -> bool) {
        let mut i = 0;
        while i < self.voices.len() {
            let before = self.voices.len();
            let v = &self.voices[i];
            if !v.stopping && pick(v) {
                let action = self.resolve(v.bus, v.bg_override, &v.tags);
                if action != v.bg_action {
                    self.apply_action(i, action);
                }
            }
            if self.voices.len() == before {
                i += 1;
            }
        }
    }

    /// Moves a live voice to `action` (ramped). `Stop` is final.
    fn apply_action(&mut self, i: usize, action: BackgroundAction) {
        if matches!(action, BackgroundAction::Stop) {
            self.begin_stop(i);
            return;
        }
        let v = &mut self.voices[i];
        v.bg_action = action;
        v.bg_paused = matches!(action, BackgroundAction::Pause);
        if let Some(g) = action_gain(action) {
            if v.run.cur == 0.0 && v.run.target == 0.0 {
                // Silent or held right now: nobody hears a ramp, and a held voice's gains do not
                // advance, so jump to the target (it fades in with `run` when un-held).
                v.bg = Ramp::at(g);
            } else if g != v.bg.target {
                v.bg.to(g, BACKGROUND_RAMP_FRAMES);
            }
        }
        v.sync_run();
    }

    fn voice_mut(&mut self, id: VoiceId) -> Option<&mut Voice> {
        self.voices.iter_mut().find(|v| v.id == id)
    }

    /// A new voice that cannot start: an error, then its (only) `Finished`.
    fn reject(&self, voice: VoiceId, clip: Option<ClipHandle>, msg: String) {
        self.emit(AudioEvent::Error(clip, msg));
        self.emit(AudioEvent::Finished(voice));
    }

    /// Takes a voice out and frees its position slot at once.
    fn remove_voice(&mut self, index: usize) -> Voice {
        let v = self.voices.remove(index);
        self.positions.clear(v.slot);
        self.free_slots.push(v.slot);
        v
    }

    /// Ends a live voice with an error.
    fn fail(&mut self, index: usize, msg: String) {
        let v = self.remove_voice(index);
        self.emit(AudioEvent::Error(v.clip, msg));
        self.emit(AudioEvent::Finished(v.id));
    }

    /// Ramps a voice out and finishes it afterwards (at once if it is already silent).
    fn begin_stop(&mut self, index: usize) {
        if self.voices[index].stopping {
            return;
        }
        // `cur == 0` even with a ramp up pending (just un-held): nothing audible to ramp out.
        if self.voices[index].run.cur == 0.0 {
            let v = self.remove_voice(index);
            self.emit(AudioEvent::Finished(v.id));
        } else {
            let v = &mut self.voices[index];
            v.stopping = true;
            v.run.to(0.0, BLOCK);
        }
    }

    /// Read-only validation of a new voice. `None`: not started (events are sent). `Some(victim)`:
    /// it may start, after stopping `victim` if the voice limit needs one.
    fn check(&self, voice: VoiceId, clip: Option<ClipHandle>, p: &PlayParams) -> Option<Option<VoiceId>> {
        if voice.0 == 0 {
            return None;
        }
        if self.voice_index(voice).is_some() {
            self.emit(AudioEvent::Error(clip, format!("voice id {} is already playing", voice.0)));
            return None;
        }
        if ![p.volume, p.pan, p.speed, p.fade_in_secs, p.spatial_pan, p.spatial_gain].iter().all(|x| x.is_finite()) || !p.start_secs.is_finite() {
            self.reject(voice, clip, "non-finite play parameter".to_string());
            return None;
        }
        if p.background.is_some_and(|b| !b.is_finite()) {
            self.reject(voice, clip, "non-finite play parameter".to_string());
            return None;
        }
        let active = self.voices.iter().filter(|v| !v.stopping).count();
        if active < self.cfg.max_voices {
            return Some(None);
        }
        // Lowest priority, oldest first (`min_by_key` keeps the first minimum).
        match self.voices.iter().filter(|v| !v.stopping).min_by_key(|v| v.priority) {
            Some(v) if v.priority <= p.priority => Some(Some(v.id)),
            _ => {
                self.emit(AudioEvent::Finished(voice));
                None
            }
        }
    }

    fn start(&mut self, voice: VoiceId, clip: Option<ClipHandle>, mut stream: Box<dyn PcmStream>, p: PlayParams, victim: Option<VoiceId>) {
        let info = stream.info();
        let ch = info.channels as usize;
        if info.sample_rate == 0 || ch == 0 || ch > MAX_SOURCE_CHANNELS {
            self.reject(voice, clip, format!("unsupported stream format ({} Hz, {} channels)", info.sample_rate, ch));
            return;
        }
        let start_frame = (p.start_secs.max(0.0) * info.sample_rate as f64).round() as u64;
        if start_frame > 0
            && let Err(e) = stream.seek(start_frame) {
                self.reject(voice, clip, e.to_string());
                return;
            }
        // A voice that starts in the background gets its action at once.
        let bus = self.bus_index(p.bus).map_or(0, |(i, _)| i);
        let action = self.resolve(bus, p.background, &p.tags);
        if matches!(action, BackgroundAction::Stop) {
            self.emit(AudioEvent::Finished(voice));
            return;
        }
        // The voice will start: only now make room for it.
        if let Some(i) = victim.and_then(|id| self.voice_index(id)) {
            self.begin_stop(i);
        }
        // Hard cap, so a burst of plays cannot grow the voice list or outrun the position slots.
        while self.voices.len() >= self.cfg.max_voices * 2 {
            let Some(i) = self.voices.iter().position(|v| v.stopping) else { break };
            let old = self.remove_voice(i);
            self.emit(AudioEvent::Finished(old.id));
        }
        let Some(slot) = self.free_slots.pop() else {
            self.reject(voice, clip, "no free voice slot".to_string());
            return;
        };
        let bg_paused = matches!(action, BackgroundAction::Pause);
        let tag_gain = self.tags_gain(&p.tags);
        let volume = p.volume.clamp(0.0, MAX_VOLUME);
        let speed = p.speed.clamp(MIN_SPEED, MAX_SPEED);
        let mut vol = Ramp::at(volume);
        if p.fade_in_secs > 0.0 {
            vol = Ramp::at(0.0);
            vol.to(volume, (p.fade_in_secs as f64 * self.cfg.sample_rate as f64).round().min(u32::MAX as f64) as u32);
        }
        self.voices.push(Voice {
            id: voice,
            clip,
            stream,
            src_rate: info.sample_rate,
            src_channels: ch,
            bus,
            priority: p.priority,
            looping: p.looping,
            speed,
            step: step_q32(info.sample_rate, speed, self.cfg.sample_rate),
            vol,
            pan: Ramp::at(p.pan.clamp(-1.0, 1.0)),
            sp_pan: Ramp::at(p.spatial_pan.clamp(-1.0, 1.0)),
            sp_gain: Ramp::at(p.spatial_gain.clamp(0.0, 1.0)),
            run: Ramp::at(if bg_paused { 0.0 } else { 1.0 }),
            paused: false,
            bg_paused,
            bg: Ramp::at(action_gain(action).unwrap_or(1.0)),
            bg_action: action,
            bg_override: p.background,
            tags: p.tags,
            tag_gain: Ramp::at(tag_gain),
            stopping: false,
            finish_at_fade_end: false,
            s0: [0.0; 2],
            s1: [0.0; 2],
            filled: 0,
            ended: false,
            looped_empty: false,
            slot,
            frac: 0,
            owed: 0,
            src_pos: start_frame,
            budget: 0,
        });
    }

    /// Mixes into `out` (interleaved stereo, any length), overwriting it.
    pub fn render(&mut self, out: &mut [f32]) {
        for chunk in out.chunks_mut(BLOCK_FRAMES * 2) {
            if chunk.len() < 2 {
                chunk.fill(0.0);
                continue;
            }
            self.render_block(chunk);
        }
    }

    fn render_block(&mut self, out: &mut [f32]) {
        let n = out.len() / 2;
        let events = &self.events;
        let positions = &self.positions;
        let free_slots = &mut self.free_slots;
        let buses = &mut self.buses;
        let scratch = &mut self.scratch;
        self.voices.retain_mut(|v| {
            let bus = &mut buses[v.bus];
            bus.used = true;
            let status = process_voice(v, n, scratch, &mut bus.acc[..n * 2]);
            match status {
                Status::Alive => true,
                Status::Done => {
                    let _ = events.try_send(AudioEvent::Finished(v.id));
                    positions.clear(v.slot);
                    free_slots.push(v.slot);
                    false
                }
                Status::Failed(msg) => {
                    let _ = events.try_send(AudioEvent::Error(v.clip, msg));
                    let _ = events.try_send(AudioEvent::Finished(v.id));
                    positions.clear(v.slot);
                    free_slots.push(v.slot);
                    false
                }
            }
        });

        let retired = &mut self.retired;
        let (master, others) = buses.split_at_mut(1);
        let master = &mut master[0];
        for b in others {
            let (g0, g1) = b.gain.advance(n as u32);
            // An effect tail keeps a bus alive after its last voice.
            let input = b.used;
            if !b.run_effects(n, input, retired) && !input {
                continue;
            }
            b.used = false;
            let dg = (g1 - g0) / n as f32;
            for i in 0..n {
                let g = g0 + dg * (i + 1) as f32;
                master.acc[i * 2] += b.acc[i * 2] * g;
                master.acc[i * 2 + 1] += b.acc[i * 2 + 1] * g;
            }
            b.acc[..n * 2].fill(0.0);
        }
        master.run_effects(n, true, retired);
        let (g0, g1) = master.gain.advance(n as u32);
        let dg = (g1 - g0) / n as f32;
        for i in 0..n {
            let g = g0 + dg * (i + 1) as f32;
            out[i * 2] = limit(master.acc[i * 2] * g);
            out[i * 2 + 1] = limit(master.acc[i * 2 + 1] * g);
        }
        if out.len() % 2 == 1 {
            out[n * 2] = 0.0;
        }
        master.acc[..n * 2].fill(0.0);
        master.used = false;
        self.positions.publish(&self.voices);
    }
}
