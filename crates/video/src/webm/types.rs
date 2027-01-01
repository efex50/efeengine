//! EBML/Matroska/WebM element ID constants and public metadata/packet types.

// ---------------------------------------------------------------------------
// EBML / Matroska / WebM Element IDs
// ---------------------------------------------------------------------------

pub(super) const ID_EBML: u32 = 0x1A45_DFA3;
pub(super) const ID_EBML_READ_VERSION: u32 = 0x42F7;
pub(super) const ID_EBML_MAX_ID_LENGTH: u32 = 0x42F2;
pub(super) const ID_EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
pub(super) const ID_DOC_TYPE: u32 = 0x4282;

pub(super) const ID_SEGMENT: u32 = 0x1853_8067;
pub(super) const ID_SEEK_HEAD: u32 = 0x114D_9B74;
pub(super) const ID_INFO: u32 = 0x1549_A966;
pub(super) const ID_TRACKS: u32 = 0x1654_AE6B;
pub(super) const ID_CUES: u32 = 0x1C53_BB6B;
pub(super) const ID_CLUSTER: u32 = 0x1F43_B675;
pub(super) const ID_TAGS: u32 = 0x1254_C367;
pub(super) const ID_CHAPTERS: u32 = 0x1043_A770;
pub(super) const ID_ATTACHMENTS: u32 = 0x1941_A469;
pub(super) const ID_VOID: u32 = 0xEC;
pub(super) const ID_CRC32: u32 = 0xBF;

// Info children
pub(super) const ID_TIMESTAMP_SCALE: u32 = 0x002A_D7B1;
pub(super) const ID_DURATION: u32 = 0x4489;

// Tracks children
pub(super) const ID_TRACK_ENTRY: u32 = 0xAE;
pub(super) const ID_TRACK_NUMBER: u32 = 0xD7;
pub(super) const ID_TRACK_TYPE: u32 = 0x83;
pub(super) const ID_CODEC_ID: u32 = 0x86;
pub(super) const ID_CODEC_PRIVATE: u32 = 0x63A2;
pub(super) const ID_DEFAULT_DURATION: u32 = 0x0023_E383;
pub(super) const ID_CODEC_DELAY: u32 = 0x56AA;
pub(super) const ID_SEEK_PREROLL: u32 = 0x56BB;
pub(super) const ID_VIDEO: u32 = 0xE0;
pub(super) const ID_PIXEL_WIDTH: u32 = 0xB0;
pub(super) const ID_PIXEL_HEIGHT: u32 = 0xBA;
pub(super) const ID_COLOUR: u32 = 0x55B0;
pub(super) const ID_MATRIX_COEFFICIENTS: u32 = 0x55B1;
pub(super) const ID_RANGE: u32 = 0x55B9;
pub(super) const ID_AUDIO: u32 = 0xE1;
pub(super) const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
pub(super) const ID_CHANNELS: u32 = 0x9F;

// Cues children
pub(super) const ID_CUE_POINT: u32 = 0xBB;
pub(super) const ID_CUE_TIME: u32 = 0xB3;
pub(super) const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
pub(super) const ID_CUE_TRACK: u32 = 0xF7;
pub(super) const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;

// Cluster children
pub(super) const ID_CLUSTER_TIMESTAMP: u32 = 0xE7;
pub(super) const ID_CLUSTER_POSITION: u32 = 0xA7;
pub(super) const ID_CLUSTER_PREV_SIZE: u32 = 0xAB;
pub(super) const ID_CLUSTER_SILENT_TRACKS: u32 = 0x5854;
pub(super) const ID_SIMPLE_BLOCK: u32 = 0xA3;
pub(super) const ID_BLOCK_GROUP: u32 = 0xA0;
pub(super) const ID_BLOCK: u32 = 0xA1;
pub(super) const ID_BLOCK_DURATION: u32 = 0x9B;
pub(super) const ID_REFERENCE_BLOCK: u32 = 0xFB;
pub(super) const ID_DISCARD_PADDING: u32 = 0x75A2;
pub(super) const ID_ENCRYPTED_BLOCK: u32 = 0xAF;

pub(super) const DEFAULT_TIMESTAMP_SCALE_NS: u64 = 1_000_000;
pub(super) const TRACK_TYPE_VIDEO: u64 = 1;
pub(super) const TRACK_TYPE_AUDIO: u64 = 2;

// ---------------------------------------------------------------------------
// Public Types
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebmError {
    #[error("unsupported webm: {0}")]
    Unsupported(String),
    #[error("malformed webm: {0}")]
    Malformed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AudioCodec {
    Opus,
    Vorbis,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorRange {
    Limited,
    Full,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt709,
    Bt601,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VideoTrackInfo {
    pub track_number: u64,
    pub width: u32,
    pub height: u32,
    pub default_duration_ns: Option<u64>,
    pub fps: f64,
    pub codec_private: Vec<u8>,
    pub codec_string: String,
    pub color_range: ColorRange,
    pub color_matrix: ColorMatrix,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioTrackInfo {
    pub track_number: u64,
    pub codec: AudioCodec,
    pub sample_rate: u32,
    pub channels: u16,
    pub codec_private: Vec<u8>,
    pub codec_delay_ns: u64,
    pub seek_preroll_ns: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct WebmInfo {
    pub width: u32,
    pub height: u32,
    pub duration_secs: Option<f64>,
    pub fps: f64,
    pub has_audio: bool,
    pub video_codec: String,
    pub audio_codec: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet {
    pub track: TrackKind,
    pub timestamp_ns: i64,
    pub duration_ns: Option<u64>,
    pub keyframe: bool,
    pub discard_padding_ns: i64,
    pub data: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CueEntry {
    pub time_ns: u64,
    pub cluster_offset: usize,
}
