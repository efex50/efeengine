//! Background AV1 decode worker thread, control protocol and numeric/error helpers.

use std::time::Duration;

use efeengine_audio::DecodeError;

use crate::av1::Av1Decoder;
use crate::backend::{ColorMatrix, ColorRange, VideoError, YuvFrame};
use crate::webm::WebmDemuxer;

pub(super) const DEFAULT_DECODE_THREADS: u32 = 2;
pub(super) const FRAME_QUEUE_CAPACITY: usize = 6;
const SEND_RETRY_TIMEOUT: Duration = Duration::from_millis(10);
pub(super) const FRAME_LEAD_EPSILON_SECS: f64 = 0.002;
const SEEK_PTS_EPSILON_SECS: f64 = 1e-4;
pub(super) const DEFAULT_FPS: f64 = 30.0;

// ---------------------------------------------------------------------------
// Worker Protocol
// ---------------------------------------------------------------------------

pub(super) enum WorkerCmd {
    Seek { secs: f64, epoch: u64 },
    SetLooping(bool),
    Stop,
}

pub(super) enum WorkerMsg {
    Frame { epoch: u64, frame: YuvFrame },
    Eof { epoch: u64 },
    Looped { epoch: u64 },
    Error { epoch: u64, err: VideoError },
}

pub(super) enum ReadyItem {
    Frame(YuvFrame),
    Loop,
}

enum PendingCtrl {
    None,
    Seek { secs: f64, epoch: u64 },
    Stop,
}

enum SendOutcome {
    Sent,
    Seek { secs: f64, epoch: u64 },
    Stop,
}

// ---------------------------------------------------------------------------
// Decode Worker
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub(super) fn decode_worker(
    mut demuxer: WebmDemuxer,
    decode_threads: u32,
    default_range: ColorRange,
    default_matrix: ColorMatrix,
    start_secs: f64,
    mut looping: bool,
    ctrl_rx: flume::Receiver<WorkerCmd>,
    frame_tx: flume::Sender<WorkerMsg>,
) {
    let mut av1 = match Av1Decoder::new(decode_threads, default_range, default_matrix) {
        Ok(dec) => dec,
        Err(err) => {
            let _ = send_msg_interruptible(WorkerMsg::Error { epoch: 0, err }, &ctrl_rx, &frame_tx, &mut looping);
            return;
        }
    };

    let mut cur_gen = 0u64;
    let mut seek_target_secs = if start_secs > 0.0 {
        if let Err(err) = demuxer.seek_ns(secs_to_ns(start_secs)) {
            let _ = send_msg_interruptible(WorkerMsg::Error { epoch: cur_gen, err: err.into() }, &ctrl_rx, &frame_tx, &mut looping);
            return;
        }
        Some(start_secs)
    } else {
        None
    };

    let mut last_pts_secs = start_secs;
    let mut frames_buf: Vec<YuvFrame> = Vec::with_capacity(2);

    loop {
        match drain_ctrl(&ctrl_rx, &mut looping) {
            PendingCtrl::Stop => return,
            PendingCtrl::Seek { secs, epoch } => {
                if !apply_worker_seek(
                    &mut demuxer,
                    &mut av1,
                    secs,
                    epoch,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }
                continue;
            }
            PendingCtrl::None => {}
        }

        match demuxer.next_packet() {
            Ok(Some(pkt)) => {
                let pts_secs = (pkt.timestamp_ns.max(0) as f64) / 1_000_000_000.0;
                last_pts_secs = pts_secs;
                frames_buf.clear();
                if let Err(err) = av1.decode_packet(&pkt.data, pts_secs, &mut frames_buf) {
                    if !wait_after_terminal(
                        WorkerMsg::Error { epoch: cur_gen, err },
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                        false,
                    ) {
                        return;
                    }
                    continue;
                }

                if !emit_decoded_frames(
                    &mut frames_buf,
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }
            }
            Ok(None) => {
                frames_buf.clear();
                if let Err(err) = av1.flush(last_pts_secs, &mut frames_buf) {
                    if !wait_after_terminal(
                        WorkerMsg::Error { epoch: cur_gen, err },
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                        false,
                    ) {
                        return;
                    }
                    continue;
                }

                if !emit_decoded_frames(
                    &mut frames_buf,
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                ) {
                    return;
                }

                if looping {
                    if !restart_loop(
                        &mut demuxer,
                        &mut av1,
                        &mut cur_gen,
                        &mut seek_target_secs,
                        &mut last_pts_secs,
                        &ctrl_rx,
                        &frame_tx,
                        &mut looping,
                    ) {
                        return;
                    }
                } else if !wait_after_terminal(
                    WorkerMsg::Eof { epoch: cur_gen },
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                    true,
                ) {
                    return;
                }
            }
            Err(err) => {
                if !wait_after_terminal(
                    WorkerMsg::Error { epoch: cur_gen, err: err.into() },
                    &mut demuxer,
                    &mut av1,
                    &mut cur_gen,
                    &mut seek_target_secs,
                    &mut last_pts_secs,
                    &ctrl_rx,
                    &frame_tx,
                    &mut looping,
                    false,
                ) {
                    return;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_decoded_frames(
    frames_buf: &mut Vec<YuvFrame>,
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    for frame in frames_buf.drain(..) {
        if let Some(target) = *seek_target_secs {
            if frame.pts_secs + SEEK_PTS_EPSILON_SECS < target {
                continue;
            }
            *seek_target_secs = None;
        }
        match send_msg_interruptible(WorkerMsg::Frame { epoch: *cur_gen, frame }, ctrl_rx, frame_tx, looping) {
            SendOutcome::Sent => {}
            SendOutcome::Seek { secs, epoch } => {
                return apply_worker_seek(demuxer, av1, secs, epoch, cur_gen, seek_target_secs, last_pts_secs, ctrl_rx, frame_tx, looping);
            }
            SendOutcome::Stop => return false,
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn restart_loop(
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    if let Err(err) = av1.reset() {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    if let Err(err) = demuxer.seek_ns(0) {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err: err.into() },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    *seek_target_secs = None;
    *last_pts_secs = 0.0;

    match send_msg_interruptible(WorkerMsg::Looped { epoch: *cur_gen }, ctrl_rx, frame_tx, looping) {
        SendOutcome::Sent => true,
        SendOutcome::Seek { secs, epoch } => {
            apply_worker_seek(demuxer, av1, secs, epoch, cur_gen, seek_target_secs, last_pts_secs, ctrl_rx, frame_tx, looping)
        }
        SendOutcome::Stop => false,
    }
}

#[allow(clippy::too_many_arguments)]
fn apply_worker_seek(
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    secs: f64,
    epoch: u64,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> bool {
    let target = sanitize_secs(secs);
    *cur_gen = epoch;
    *last_pts_secs = target;
    *seek_target_secs = if target > 0.0 { Some(target) } else { None };

    if let Err(err) = av1.reset() {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    if let Err(err) = demuxer.seek_ns(secs_to_ns(target)) {
        return wait_after_terminal(
            WorkerMsg::Error { epoch: *cur_gen, err: err.into() },
            demuxer,
            av1,
            cur_gen,
            seek_target_secs,
            last_pts_secs,
            ctrl_rx,
            frame_tx,
            looping,
            false,
        );
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn wait_after_terminal(
    msg: WorkerMsg,
    demuxer: &mut WebmDemuxer,
    av1: &mut Av1Decoder,
    cur_gen: &mut u64,
    seek_target_secs: &mut Option<f64>,
    last_pts_secs: &mut f64,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
    allow_loop_restart: bool,
) -> bool {
    match send_msg_interruptible(msg, ctrl_rx, frame_tx, looping) {
        SendOutcome::Sent => {}
        SendOutcome::Seek { secs, epoch } => {
            return apply_worker_seek(demuxer, av1, secs, epoch, cur_gen, seek_target_secs, last_pts_secs, ctrl_rx, frame_tx, looping);
        }
        SendOutcome::Stop => return false,
    }

    loop {
        match ctrl_rx.recv() {
            Ok(WorkerCmd::Stop) | Err(_) => return false,
            Ok(WorkerCmd::Seek { secs, epoch }) => {
                return apply_worker_seek(demuxer, av1, secs, epoch, cur_gen, seek_target_secs, last_pts_secs, ctrl_rx, frame_tx, looping);
            }
            Ok(WorkerCmd::SetLooping(b)) => {
                *looping = b;
                if allow_loop_restart && b {
                    return restart_loop(demuxer, av1, cur_gen, seek_target_secs, last_pts_secs, ctrl_rx, frame_tx, looping);
                }
            }
        }
    }
}

fn drain_ctrl(ctrl_rx: &flume::Receiver<WorkerCmd>, looping: &mut bool) -> PendingCtrl {
    let mut pending = PendingCtrl::None;
    loop {
        match ctrl_rx.try_recv() {
            Ok(WorkerCmd::Stop) => return PendingCtrl::Stop,
            Ok(WorkerCmd::SetLooping(b)) => *looping = b,
            Ok(WorkerCmd::Seek { secs, epoch }) => pending = PendingCtrl::Seek { secs, epoch },
            Err(flume::TryRecvError::Empty) => return pending,
            Err(flume::TryRecvError::Disconnected) => return PendingCtrl::Stop,
        }
    }
}

fn send_msg_interruptible(
    mut msg: WorkerMsg,
    ctrl_rx: &flume::Receiver<WorkerCmd>,
    frame_tx: &flume::Sender<WorkerMsg>,
    looping: &mut bool,
) -> SendOutcome {
    loop {
        match drain_ctrl(ctrl_rx, looping) {
            PendingCtrl::Stop => return SendOutcome::Stop,
            PendingCtrl::Seek { secs, epoch } => return SendOutcome::Seek { secs, epoch },
            PendingCtrl::None => {}
        }

        match frame_tx.send_timeout(msg, SEND_RETRY_TIMEOUT) {
            Ok(()) => return SendOutcome::Sent,
            Err(flume::SendTimeoutError::Timeout(returned)) => msg = returned,
            Err(flume::SendTimeoutError::Disconnected(_)) => return SendOutcome::Stop,
        }
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

pub(super) fn sanitize_secs(secs: f64) -> f64 {
    if secs.is_finite() && secs > 0.0 { secs } else { 0.0 }
}

pub(super) fn sanitize_volume(volume: f32) -> f32 {
    if volume.is_finite() && volume > 0.0 { volume } else { 0.0 }
}

fn secs_to_ns(secs: f64) -> u64 {
    let clean = sanitize_secs(secs);
    let ns = clean * 1_000_000_000.0;
    if ns >= u64::MAX as f64 { u64::MAX } else { ns as u64 }
}

pub(super) fn decode_err_to_video(err: DecodeError) -> VideoError {
    match err {
        DecodeError::Unsupported(s) => VideoError::Unsupported(s),
        DecodeError::Malformed(s) => VideoError::Malformed(s),
        DecodeError::Codec(s) => VideoError::Decode(s),
    }
}
