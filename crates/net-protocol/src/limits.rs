//! Limits on untrusted traffic (design section 4). All are configurable.

use std::time::Duration;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Limits {
    /// Largest UDP datagram.
    pub max_datagram: usize,
    /// Largest TCP / WebSocket message.
    pub max_message: usize,
    /// Largest reassembled message (a full snapshot).
    pub max_reassembled: usize,
    /// Concurrent reassemblies per peer and channel.
    pub max_reassemblies: usize,
    pub reassembly_timeout: Duration,
    /// How many ticks late an input is still accepted.
    pub input_late: u32,
    /// How many ticks ahead of the server an input is accepted.
    pub input_ahead: u32,
    pub max_messages_per_second: u32,
    pub max_bytes_per_second: u32,
    /// Queued outbound bytes per peer.
    pub max_queued_outbound: usize,
    pub handshake_timeout: Duration,
    /// Entities in one snapshot (also the despawn list).
    pub max_entities: usize,
    /// Components (and removals) per entity.
    pub max_components: usize,
    /// Encoded bytes of one component.
    pub max_component_len: usize,
    /// Encoded bytes of one input.
    pub max_input_len: usize,
    /// Inputs carried by one input message (redundancy).
    pub max_inputs: usize,
    /// Bytes of a scene name.
    pub max_scene_name: usize,
    /// Bytes of a room kind.
    pub max_room_kind: usize,
    /// Content hashes in the handshake.
    pub max_content_hashes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_datagram: 1200,
            max_message: 64 * 1024,
            max_reassembled: 2 * 1024 * 1024,
            max_reassemblies: 2,
            reassembly_timeout: Duration::from_secs(5),
            input_late: 8,
            input_ahead: 4,
            max_messages_per_second: 120,
            max_bytes_per_second: 128 * 1024,
            max_queued_outbound: 256 * 1024,
            handshake_timeout: Duration::from_secs(5),
            max_entities: 4096,
            max_components: 32,
            max_component_len: 1024,
            max_input_len: 256,
            max_inputs: 16,
            max_scene_name: 240,
            max_room_kind: 64,
            max_content_hashes: 64,
        }
    }
}
