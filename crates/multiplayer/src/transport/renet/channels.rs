//! Symmetric renet channel mapping and priority ordering.

use std::time::Duration;

use renet::{ChannelConfig, ConnectionConfig, SendType};

use crate::transport::Channel;

/// Upstream renet slice size (`renet::packet::SLICE_SIZE`, private in `renet` 2.0.1).
pub(crate) const SLICE_SIZE: usize = 1200;

pub(crate) const CONTROL_CHANNEL: u8 = 0;
pub(crate) const STATE_CHANNEL: u8 = 1;
pub(crate) const INPUT_CHANNEL: u8 = 2;

/// Receive polling order so control traffic goes first, then inputs, then state deltas.
pub(crate) const POLL_ORDER: [(u8, Channel); 3] =
    [(CONTROL_CHANNEL, Channel::Control), (INPUT_CHANNEL, Channel::Input), (STATE_CHANNEL, Channel::State)];

pub(crate) const fn channel_id(channel: Channel) -> u8 {
    match channel {
        Channel::Control => CONTROL_CHANNEL,
        Channel::State => STATE_CHANNEL,
        Channel::Input => INPUT_CHANNEL,
    }
}

/// Minimum memory limit required so a sliced message of `max_message` bytes can be reassembled.
/// Upstream `ReceiveChannelReliable::process_slice` reserves `num_slices * SLICE_SIZE`.
pub(crate) const fn min_channel_memory(max_message: usize) -> usize {
    max_message.div_ceil(SLICE_SIZE).saturating_mul(SLICE_SIZE)
}

/// Build symmetric send/receive channel configurations prioritized Control -> Input -> State.
pub(crate) fn connection_config(channel_memory: usize, available_bytes_per_tick: u64, control_resend: Duration) -> ConnectionConfig {
    let channels = || {
        vec![
            ChannelConfig {
                channel_id: CONTROL_CHANNEL,
                max_memory_usage_bytes: channel_memory,
                send_type: SendType::ReliableOrdered { resend_time: control_resend },
            },
            ChannelConfig { channel_id: INPUT_CHANNEL, max_memory_usage_bytes: channel_memory, send_type: SendType::Unreliable },
            ChannelConfig { channel_id: STATE_CHANNEL, max_memory_usage_bytes: channel_memory, send_type: SendType::Unreliable },
        ]
    };
    ConnectionConfig { available_bytes_per_tick, server_channels_config: channels(), client_channels_config: channels() }
}
