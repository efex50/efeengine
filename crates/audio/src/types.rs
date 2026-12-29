//! Small shared value types of the audio API.

use efeengine_core::ecs::WindowActivity;

/// One playing instance. 0 is never a valid voice.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct VoiceId(pub u64);

/// An encoded clip registered with the mixer.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ClipHandle(pub u32);

/// A mix bus, identified by the FNV-1a 32-bit hash of its name, so no registry is needed and
/// `Bus::new("ambience")` is the same value everywhere (scripts, game code, the mixer thread).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Bus(pub u32);

impl Bus {
    pub const fn new(name: &str) -> Bus {
        let bytes = name.as_bytes();
        let mut hash = 0x811c_9dc5_u32;
        let mut i = 0;
        while i < bytes.len() {
            hash ^= bytes[i] as u32;
            hash = hash.wrapping_mul(0x0100_0193);
            i += 1;
        }
        Bus(hash)
    }

    pub const MASTER: Bus = Bus::new("master");
    pub const MUSIC: Bus = Bus::new("music");
    pub const SFX: Bus = Bus::new("sfx");
    pub const VOICE: Bus = Bus::new("voice");
    pub const UI: Bus = Bus::new("ui");
    /// Alerts that must be heard even when the game is in the background ("match found"):
    /// its background policy is [`BackgroundPolicy::KEEP`] while every other bus has
    /// [`BackgroundPolicy::DEFAULT`].
    pub const NOTIFY: Bus = Bus::new("notify");
}

/// What a voice does while the game is not in front.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum BackgroundAction {
    Keep,
    /// Play on at this gain (0..=1).
    Duck(f32),
    /// Play on silently: the position keeps advancing, so it is in sync when the game comes back.
    Mute,
    /// Hold the position; resume where it was.
    Pause,
    /// Stop (ramp out, `Finished`); it does not come back.
    Stop,
}

impl BackgroundAction {
    /// Orders actions from the most to the least permissive (higher = more audible).
    pub(crate) fn rank(self) -> (u8, f32) {
        match self {
            Self::Keep => (4, 0.0),
            Self::Duck(g) => (3, g),
            Self::Mute => (2, 0.0),
            Self::Pause => (1, 0.0),
            Self::Stop => (0, 0.0),
        }
    }

    /// The more permissive of two actions.
    pub(crate) fn most_permissive(self, other: Self) -> Self {
        if other.rank() > self.rank() { other } else { self }
    }
}

/// A [`BackgroundAction`] for each way the game can be out of front. Focused is always `Keep`.
/// This is separate from `PlayParams::priority`, which only decides voice stealing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct BackgroundPolicy {
    /// Visible but behind another window (alt-tabbed).
    pub unfocused: BackgroundAction,
    /// Minimized, hidden or a hidden browser tab.
    pub hidden: BackgroundAction,
}

impl BackgroundPolicy {
    /// Keep playing unchanged in every state.
    pub const KEEP: Self = Self::new(BackgroundAction::Keep, BackgroundAction::Keep);
    /// Go silent (but keep advancing) whenever the game is not focused: unfocused and hidden both
    /// `Mute`. Every bus except [`Bus::NOTIFY`] starts with this.
    pub const DEFAULT: Self = Self::new(BackgroundAction::Mute, BackgroundAction::Mute);

    pub const fn new(unfocused: BackgroundAction, hidden: BackgroundAction) -> Self {
        Self { unfocused, hidden }
    }

    pub fn action(&self, activity: WindowActivity) -> BackgroundAction {
        match activity {
            WindowActivity::Focused => BackgroundAction::Keep,
            WindowActivity::Unfocused => self.unfocused,
            WindowActivity::Hidden => self.hidden,
        }
    }

    /// False when a `Duck` gain is not finite (such a policy is ignored by the mixer).
    pub fn is_finite(&self) -> bool {
        [self.unfocused, self.hidden].iter().all(|a| !matches!(a, BackgroundAction::Duck(g) if !g.is_finite()))
    }
}

impl Default for BackgroundPolicy {
    fn default() -> Self {
        Self::DEFAULT
    }
}

/// A voice label, identified like [`Bus`] by the FNV-1a hash of its name. Tags group voices from
/// different buses: stop, pause or scale them together, or give them a background policy.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Tag(pub u32);

impl Tag {
    pub const fn new(name: &str) -> Tag {
        Tag(Bus::new(name).0)
    }
}

impl From<&str> for Tag {
    fn from(name: &str) -> Tag {
        Tag::new(name)
    }
}

/// The most tags one voice can carry.
pub const MAX_VOICE_TAGS: usize = 4;

/// A small `Copy` set of up to [`MAX_VOICE_TAGS`] tags (a fifth is ignored).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Tags {
    ids: [u32; MAX_VOICE_TAGS],
    len: u8,
}

impl Tags {
    pub const fn new() -> Self {
        Self { ids: [0; MAX_VOICE_TAGS], len: 0 }
    }

    /// Adds a tag; duplicates and anything past the fourth tag are ignored.
    pub fn push(&mut self, tag: Tag) {
        if (self.len as usize) < MAX_VOICE_TAGS && !self.contains(tag) {
            self.ids[self.len as usize] = tag.0;
            self.len += 1;
        }
    }

    pub fn contains(&self, tag: Tag) -> bool {
        self.ids[..self.len as usize].contains(&tag.0)
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn iter(&self) -> impl Iterator<Item = Tag> + '_ {
        self.ids[..self.len as usize].iter().map(|&i| Tag(i))
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PlayParams {
    pub volume: f32,
    pub pan: f32,
    pub speed: f32,
    pub bus: Bus,
    pub looping: bool,
    pub start_secs: f64,
    pub fade_in_secs: f32,
    /// Only decides which voice is stolen when the voice limit is reached; it has nothing to do
    /// with the background policy. A few fixed levels (`u8`); default 0, the lowest.
    pub priority: u8,
    /// Overrides the tag and bus policies for this voice.
    pub background: Option<BackgroundPolicy>,
    /// Up to four tags (a fifth `tag()` call is ignored).
    pub tags: Tags,
    /// Positional pan added to `pan` (-1..=1) from the start; see [`PlayParams::spatial_mix`].
    pub spatial_pan: f32,
    /// Positional gain factor (0..=1) from the start.
    pub spatial_gain: f32,
    /// Initial occlusion amount (0..=1) for the per-voice low-pass filter; see
    /// [`PlayParams::spatial_occlusion`].
    pub spatial_occlusion: f32,
}

impl PlayParams {
    pub fn new() -> Self {
        Self {
            volume: 1.0,
            pan: 0.0,
            speed: 1.0,
            bus: Bus::SFX,
            looping: false,
            start_secs: 0.0,
            fade_in_secs: 0.0,
            priority: 0,
            background: None,
            tags: Tags::new(),
            spatial_pan: 0.0,
            spatial_gain: 1.0,
            spatial_occlusion: 0.0,
        }
    }
    pub fn volume(mut self, v: f32) -> Self {
        self.volume = v;
        self
    }
    pub fn pan(mut self, p: f32) -> Self {
        self.pan = p;
        self
    }
    pub fn speed(mut self, s: f32) -> Self {
        self.speed = s;
        self
    }
    pub fn bus(mut self, b: Bus) -> Self {
        self.bus = b;
        self
    }
    pub fn looping(mut self, l: bool) -> Self {
        self.looping = l;
        self
    }
    pub fn start(mut self, secs: f64) -> Self {
        self.start_secs = secs;
        self
    }
    pub fn fade_in(mut self, secs: f32) -> Self {
        self.fade_in_secs = secs;
        self
    }
    /// Voice-stealing priority only (the lowest, oldest voice goes first when the limit is hit, and
    /// a new voice steals only if its priority is at least the victim's); default 0, the lowest.
    /// It does not affect what happens when the game loses focus, see [`PlayParams::background`].
    pub fn priority(mut self, p: u8) -> Self {
        self.priority = p;
        self
    }
    /// What this voice does when the game is unfocused or hidden, overriding its tags and bus.
    pub fn background(mut self, policy: BackgroundPolicy) -> Self {
        self.background = Some(policy);
        self
    }
    /// The positional mix the voice starts with (no ramp from the unattenuated level);
    /// [`Audio::play_at`](crate::Audio::play_at) sets it from the listener.
    pub fn spatial_mix(mut self, pan: f32, gain: f32) -> Self {
        self.spatial_pan = pan;
        self.spatial_gain = gain;
        self
    }
    /// The occlusion amount (0..=1) the voice's per-voice low-pass filter starts with (0 disables
    /// the filter); [`Audio::play_at_3d`](crate::Audio::play_at_3d) sets it from `Spatial3D`.
    pub fn spatial_occlusion(mut self, occlusion: f32) -> Self {
        self.spatial_occlusion = occlusion;
        self
    }
    /// Adds a tag; may be called several times, the fifth and later tags are ignored.
    pub fn tag(mut self, tag: impl Into<Tag>) -> Self {
        self.tags.push(tag.into());
        self
    }
}

impl Default for PlayParams {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum AudioEvent {
    Ready(ClipHandle),
    /// A voice ended for any reason (end of clip, stop, fade-out, stolen, error). Sent exactly once per voice.
    Finished(VoiceId),
    Error(Option<ClipHandle>, String),
    /// Underruns counted since the last event.
    Underrun(u64),
}
