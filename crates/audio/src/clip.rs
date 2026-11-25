//! The [`Clips`] resource: registering encoded or raw sounds with the mixer.

use std::{collections::HashMap, sync::Arc};

use crate::{
    backend::AudioError,
    commands::AudioCommand,
    decode::{ClipInfo, PcmClip, PcmDecoder, PreparedClip, builtin_decoders, decode_all},
    types::ClipHandle,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClipMode {
    /// Stay compressed in memory and decode while playing (music, voice).
    #[default]
    Stream,
    /// Decode fully when added and keep PCM (frequent short sound effects).
    Preload,
}

/// Resource. Shares the plugin's single command sender with [`Audio`](crate::Audio), so an
/// `AddClip` is always ahead of a `Play` of that clip.
pub struct Clips {
    tx: flume::Sender<AudioCommand>,
    custom: Vec<Arc<dyn PcmDecoder>>,
    builtin: Vec<Arc<dyn PcmDecoder>>,
    infos: HashMap<ClipHandle, ClipInfo>,
    next: u32,
    ready: Vec<ClipHandle>,
}

impl Clips {
    pub(crate) fn new(tx: flume::Sender<AudioCommand>) -> Self {
        Self { tx, custom: Vec::new(), builtin: builtin_decoders(), infos: HashMap::new(), next: 1, ready: Vec::new() }
    }

    /// [`ClipMode::Stream`].
    pub fn add_bytes(&mut self, bytes: impl Into<Arc<[u8]>>) -> Result<ClipHandle, AudioError> {
        self.add_bytes_with(bytes, ClipMode::Stream)
    }

    /// Probes the decoders and parses the headers and page index here, on the caller's thread,
    /// never on the mixer thread. The clip is playable at once; `AudioEvent::Ready` follows on
    /// the next frame. `ClipMode::Preload` decodes here, except for a clip whose decoder is
    /// asynchronous (Opus on the web): that returns at once, the mixer decodes in the background
    /// and emits `Ready` when the PCM is in place; until then a `Play` streams the encoded clip.
    pub fn add_bytes_with(&mut self, bytes: impl Into<Arc<[u8]>>, mode: ClipMode) -> Result<ClipHandle, AudioError> {
        let bytes: Arc<[u8]> = bytes.into();
        let decoder = self
            .custom
            .iter()
            .chain(self.builtin.iter())
            .find(|d| d.probe(&bytes))
            .ok_or(AudioError::UnknownFormat)?;
        let prepared = decoder.prepare(bytes)?;
        let (clip, info): (Arc<dyn PreparedClip>, ClipInfo) = match mode {
            ClipMode::Stream => (prepared.clone(), prepared.info()),
            ClipMode::Preload if prepared.decodes_async() => {
                let info = prepared.info();
                let handle = self.alloc(info);
                let _ = self.tx.send(AudioCommand::Preload { handle, clip: prepared });
                return Ok(handle);
            }
            ClipMode::Preload => {
                let mut stream = prepared.open()?;
                let info = stream.info();
                let samples = decode_all(&mut *stream)?;
                let clip = PcmClip::new(samples.into(), info.sample_rate, info.channels);
                let info = clip.info();
                (Arc::new(clip), info)
            }
        };
        Ok(self.register(clip, info))
    }

    /// Raw interleaved PCM (procedural sounds, tests).
    pub fn add_pcm(&mut self, samples: impl Into<Arc<[f32]>>, sample_rate: u32, channels: u16) -> ClipHandle {
        let clip = PcmClip::new(samples.into(), sample_rate, channels);
        let info = clip.info();
        self.register(Arc::new(clip), info)
    }

    /// Registers a codec, probed before the built-in ones (the latest added first).
    pub fn add_decoder(&mut self, decoder: Arc<dyn PcmDecoder>) {
        self.custom.insert(0, decoder);
    }

    pub fn info(&self, clip: ClipHandle) -> Option<ClipInfo> {
        self.infos.get(&clip).copied()
    }

    /// Voices already playing the clip keep their stream.
    pub fn remove(&mut self, clip: ClipHandle) -> bool {
        let existed = self.infos.remove(&clip).is_some();
        if existed {
            let _ = self.tx.send(AudioCommand::RemoveClip(clip));
        }
        existed
    }

    fn alloc(&mut self, info: ClipInfo) -> ClipHandle {
        let handle = ClipHandle(self.next);
        self.next += 1;
        self.infos.insert(handle, info);
        handle
    }

    fn register(&mut self, clip: Arc<dyn PreparedClip>, info: ClipInfo) -> ClipHandle {
        let handle = self.alloc(info);
        let _ = self.tx.send(AudioCommand::AddClip { handle, clip });
        self.ready.push(handle);
        handle
    }

    /// Clips added since the last call, for the plugin to announce as `AudioEvent::Ready`.
    pub(crate) fn take_ready(&mut self) -> Vec<ClipHandle> {
        std::mem::take(&mut self.ready)
    }
}
