//! Command handling (`Mixer::apply`) and stereo block rendering (`Mixer::render`).

use super::state::{Mixer, PreloadJob};
use super::voice::{BLOCK, MAX_SPEED, MAX_VOLUME, MIN_SPEED, SPATIAL_RAMP_FRAMES, Status, limit, process_voice, step_q32};
use crate::{commands::AudioCommand, host::BLOCK_FRAMES, ramp::Ramp, types::AudioEvent};

impl Mixer {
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
                    && let Some(v) = self.voice_mut(voice)
                {
                    v.vol.to(volume.clamp(0.0, MAX_VOLUME), BLOCK);
                    v.finish_at_fade_end = false;
                }
            }
            AudioCommand::SetPan { voice, pan } => {
                if pan.is_finite()
                    && let Some(v) = self.voice_mut(voice)
                {
                    v.pan.to(pan.clamp(-1.0, 1.0), BLOCK);
                }
            }
            AudioCommand::SetSpeed { voice, speed } => {
                let out_rate = self.cfg.sample_rate;
                if speed.is_finite()
                    && let Some(v) = self.voice_mut(voice)
                {
                    v.speed = speed.clamp(MIN_SPEED, MAX_SPEED);
                    v.step = step_q32(v.src_rate, v.speed, out_rate);
                }
            }
            AudioCommand::Seek { voice, secs } => {
                if secs.is_finite()
                    && let Some(i) = self.voice_index(voice)
                {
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
                    && let Some((i, new)) = self.bus_index(bus)
                {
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
                    && let Some((i, _)) = self.bus_index(bus)
                {
                    self.buses[i].policy = policy;
                    self.refresh_background(|v| v.bus == i);
                }
            }
            AudioCommand::SetTagBackground { tag, policy } => {
                if policy.is_finite()
                    && let Some(i) = self.tag_index(tag)
                {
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
            AudioCommand::SetSpatialOcclusion { voice, occlusion } => {
                if occlusion.is_finite()
                    && let Some(v) = self.voice_mut(voice)
                {
                    v.occlusion.set(occlusion, SPATIAL_RAMP_FRAMES);
                }
            }
            AudioCommand::SetTagVolume { tag, volume } => {
                if volume.is_finite()
                    && let Some(i) = self.tag_index(tag)
                {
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
