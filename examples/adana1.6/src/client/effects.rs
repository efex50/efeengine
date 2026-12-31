//! Transient combat visuals and client audio driven by replicated gameplay events.

use std::collections::{BTreeMap, BTreeSet, VecDeque};

use efeengine_audio::{Audio, Bus, ClipHandle, Clips, PlayParams};
use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::{
    BillboardMode, BlendMode, Decal, MaterialHandle, ParticleEmitter, PointLight, ShadowCaster,
};

use super::{ClientState, KillFeedEntry};
use crate::assets::audio::{RADIO_TAG, SfxBank};
use crate::assets::{GameAssets, align_up_to_normal};
use crate::map::ActiveMap;
use crate::protocol::{
    BOMB_DEFUSED, BOMB_PLANTED, NetGrenade, NetMatch, NetPlayer, PHASE_FREEZE, PHASE_LIVE, PHASE_MATCH_END, PHASE_ROUND_END, PlayerBody,
    TEAM_CT,
};
use crate::weapons::WeaponId;

const MAX_BULLET_DECALS: usize = 48;

#[derive(Clone, Copy)]
pub(super) struct EffectMeshes {
    muzzle_flash: MeshHandle,
    tracer: MeshHandle,
    impact_spark: MeshHandle,
    explosion_fireball: MeshHandle,
    blast_ring: MeshHandle,
    bullet_hole_mat_id: u32,
    spark_mat: MaterialHandle,
}

impl From<&GameAssets> for EffectMeshes {
    fn from(assets: &GameAssets) -> Self {
        Self {
            muzzle_flash: assets.muzzle_flash,
            tracer: assets.tracer,
            impact_spark: assets.impact_spark,
            explosion_fireball: assets.explosion_fireball,
            blast_ring: assets.blast_ring,
            bullet_hole_mat_id: assets.bullet_hole_decal_mat.id,
            spark_mat: assets.spark_particle_mat,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) struct Listener {
    pub pos: Vec3,
    pub right: Vec3,
}

impl Listener {
    fn pan(self, source: Vec3) -> f32 {
        (source - self.pos).normalize_or_zero().dot(self.right).clamp(-0.95, 0.95)
    }

    fn spatial(self, source: Vec3, max_dist: f32, base_vol: f32) -> Option<(f32, f32)> {
        let dist = self.pos.distance(source);
        let volume = (1.0 - dist / max_dist).max(0.0).powi(2) * base_vol;
        (volume > 0.004).then(|| (volume, if dist > 0.05 { self.pan(source) } else { 0.0 }))
    }
}

#[derive(Default)]
struct Footsteps {
    last_pos: Option<Vec3>,
    distance: f32,
    index: usize,
}

impl Footsteps {
    fn sample(&mut self, body: &PlayerBody, running: bool, stride: f32) -> Option<usize> {
        let last = self.last_pos.replace(body.pos())?;
        let traveled = vec2(body.x - last.x, body.z - last.z).length();
        if !running || traveled >= 3.0 {
            self.distance = 0.0;
            return None;
        }
        self.distance += traveled;
        if self.distance < stride {
            return None;
        }
        self.distance -= stride;
        let index = self.index;
        self.index = (self.index + 1) % 3;
        Some(index)
    }
}

struct RemoteFx {
    shoot_seq: u32,
    reload_seq: u32,
    steps: Footsteps,
}

struct TracerBeam {
    entity: Entity,
    ttl: f32,
}

struct VfxBurst {
    entity: Option<Entity>,
    light: Option<Entity>,
    light_peak: f32,
    ttl: f32,
    max_ttl: f32,
    start_scale: f32,
    end_scale: f32,
    spin_speed: f32,
    spin_axis: Vec3,
    base_rot: Quat,
}

#[derive(Default)]
pub(super) struct EffectsState {
    local_events: Option<(Entity, [u32; 5])>,
    local_steps: Footsteps,
    remote: BTreeMap<Entity, RemoteFx>,
    last_match_events: Option<[u32; 3]>,
    bomb_beep_timer: f32,
    last_phase: Option<u8>,
    last_bomb_state: Option<u8>,
    seen_grenades: BTreeSet<Entity>,
    radio_fire_cooldown: f32,
    radio_remaining: f32,
    radio_queue: VecDeque<ClipHandle>,
    tracers: Vec<TracerBeam>,
    bursts: Vec<VfxBurst>,
    decals: VecDeque<Entity>,
    particle_seed: u64,
}

impl EffectsState {
    pub(super) fn reset(&mut self, cx: &mut Ctx<'_>) {
        if let Some(audio) = cx.resources.get::<Audio>() {
            audio.stop_tag(RADIO_TAG);
        }
        for tracer in &self.tracers {
            let _ = cx.world.despawn(tracer.entity);
        }
        for burst in &self.bursts {
            for entity in [burst.entity, burst.light].into_iter().flatten() {
                let _ = cx.world.despawn(entity);
            }
        }
        for decal in self.decals.drain(..) {
            let _ = cx.world.despawn(decal);
        }
        *self = Self::default();
    }

    pub(super) fn sync_local(&mut self, cx: &Ctx<'_>, st: &mut ClientState, entity: Entity, body: &PlayerBody, player: &NetPlayer) -> bool {
        let seqs = (entity, [player.shoot_seq, player.hit_seq, player.hurt_seq, player.reload_seq, player.buy_seq]);
        let prev = self.local_events.replace(seqs).filter(|&(previous, _)| previous == entity);
        let Some((_, [shoot, hit, hurt, reload, buy])) = prev else {
            self.local_steps = Footsteps { last_pos: Some(body.pos()), ..Default::default() };
            return false;
        };

        let fired = player.shoot_seq != shoot;
        let weapon = player.weapon_id();
        let muzzle = fired && weapon.is_gun();
        if fired {
            st.recoil_kick = (st.recoil_kick + weapon.spec().recoil_pitch * 5.2 + 0.14).min(1.0);
        }
        if muzzle {
            st.muzzle_timer = 1.0;
        }
        if player.hit_seq != hit {
            st.hitmarker_timer = 1.0;
            st.hitmarker_headshot = false;
        }
        if player.hurt_seq != hurt {
            st.hurt_flash = 1.0;
        }

        let running = player.alive != 0 && body.grounded != 0 && vec2(body.vx, body.vz).length() > 3.6;
        let step = self.local_steps.sample(body, running, 2.2);
        if let (Some(audio), Some(sfx)) = (cx.resources.get::<Audio>(), cx.resources.get::<SfxBank>()) {
            if fired {
                sfx.play_weapon(&audio, weapon, 0.72);
            }
            if muzzle {
                audio.play(sfx.shell_clink, PlayParams::new().bus(Bus::SFX).volume(0.19).pan(0.22));
            }
            if player.hit_seq != hit {
                audio.play(sfx.hit, PlayParams::new().bus(Bus::SFX).volume(0.55));
            }
            if player.hurt_seq != hurt {
                audio.play(sfx.hit, PlayParams::new().bus(Bus::SFX).volume(0.65));
            }
            if player.reload_seq != reload {
                audio.play(sfx.reload, PlayParams::new().bus(Bus::SFX).volume(0.55));
            }
            if player.buy_seq != buy {
                audio.play(sfx.buy, PlayParams::new().bus(Bus::UI).volume(0.55));
            }
            if let Some(index) = step {
                sfx.play_step_panned(&audio, index, 0.28, 0.0);
            }
        }
        muzzle
    }

    pub(super) fn local_muzzle_light(&mut self, world: &mut World, tip: Vec3) {
        spawn_vfx_light(world, &mut self.bursts, tip, [1.0, 0.74, 0.30], 24.0, 10.0, 0.07);
    }

    pub(super) fn forget_player(&mut self, entity: Entity) {
        self.remote.remove(&entity);
    }

    pub(super) fn sync_remote(
        &mut self,
        cx: &mut Ctx<'_>,
        listener: Listener,
        mesh: EffectMeshes,
        entity: Entity,
        body: &PlayerBody,
        player: &NetPlayer,
    ) {
        let remote = self.remote.entry(entity).or_insert_with(|| RemoteFx {
            shoot_seq: player.shoot_seq,
            reload_seq: player.reload_seq,
            steps: Footsteps::default(),
        });
        let fired = std::mem::replace(&mut remote.shoot_seq, player.shoot_seq) != player.shoot_seq;
        let reloaded = std::mem::replace(&mut remote.reload_seq, player.reload_seq) != player.reload_seq;
        let alive = player.alive != 0;
        let running = alive && body.grounded != 0 && vec2(body.vx, body.vz).length() > 3.0;
        let step = remote.steps.sample(body, running, 2.0);
        if !alive {
            return;
        }

        let aim = Quat::from_rotation_y(body.yaw);
        let tip = body.eye_pos() + body.forward_dir() * 0.95 + aim * Vec3::X * 0.10 - Vec3::Y * 0.14;
        if let (Some(audio), Some(sfx)) = (cx.resources.get::<Audio>(), cx.resources.get::<SfxBank>()) {
            if fired && let Some((vol, pan)) = listener.spatial(tip, 60.0, 0.72) {
                sfx.play_weapon_panned(&audio, player.weapon_id(), vol, pan);
            }
            if reloaded && let Some((vol, pan)) = listener.spatial(body.pos(), 18.0, 0.48) {
                audio.play(sfx.reload, PlayParams::new().bus(Bus::SFX).volume(vol).pan(pan));
            }
            if let Some(index) = step
                && let Some((vol, pan)) = listener.spatial(body.pos(), 24.0, 0.38)
            {
                sfx.play_step_panned(&audio, index, vol, pan);
            }
        }
        if fired && player.weapon_id().is_gun() {
            let light = (listener.pos.distance(tip) < 28.0).then_some(([1.0, 0.70, 0.28], 26.0, 11.0));
            let rot = aim * Quat::from_rotation_x(body.pitch) * Quat::from_rotation_z(cx.time.elapsed() as f32 * 37.0);
            spawn_vfx_burst(cx.world, &mut self.bursts, mesh.muzzle_flash, tip, rot, 0.75, 1.45, 18.0, Vec3::Z, 0.07, light);
        }
    }

    pub(super) fn sync_radio(&mut self, cx: &Ctx<'_>, match_state: Option<&NetMatch>, grenades: &[(Entity, NetGrenade)]) {
        let dt = cx.time.delta();
        self.radio_fire_cooldown = (self.radio_fire_cooldown - dt).max(0.0);
        self.radio_remaining = (self.radio_remaining - dt).max(0.0);
        let (Some(audio), Some(sfx), Some(clips)) =
            (cx.resources.get::<Audio>(), cx.resources.get::<SfxBank>(), cx.resources.get::<Clips>())
        else {
            return;
        };

        if let Some(m) = match_state {
            let last_bomb_state = self.last_bomb_state.replace(m.bomb_state);
            if last_bomb_state.is_some_and(|prev| prev != m.bomb_state) {
                match m.bomb_state {
                    BOMB_PLANTED => self.radio_queue.push_back(sfx.radio_bomb_planted),
                    BOMB_DEFUSED => self.radio_queue.push_back(sfx.radio_bomb_defused),
                    _ => {}
                }
            }
            let last_phase = self.last_phase.replace(m.phase);
            if let Some(prev) = last_phase.filter(|&prev| prev != m.phase) {
                match m.phase {
                    PHASE_LIVE if prev == PHASE_FREEZE => self.radio_queue.push_back(sfx.radio_go),
                    PHASE_ROUND_END | PHASE_MATCH_END => {
                        self.radio_queue.push_back(if m.winner_team == TEAM_CT { sfx.radio_ct_win } else { sfx.radio_t_win })
                    }
                    _ => {}
                }
            }
        }

        self.seen_grenades.retain(|entity| cx.world.get::<&NetGrenade>(*entity).is_ok());
        for (entity, grenade) in grenades {
            if grenade.fuse_ticks > 0
                && self.seen_grenades.insert(*entity)
                && self.radio_fire_cooldown == 0.0
                && !self.radio_queue.contains(&sfx.radio_fire_in_hole)
            {
                self.radio_queue.push_back(sfx.radio_fire_in_hole);
            }
        }

        // Defuse and victory often arrive in one snapshot. Let each clip finish before the next.
        if self.radio_remaining == 0.0
            && let Some(clip) = self.radio_queue.pop_front()
        {
            sfx.play_radio(&audio, clip);
            self.radio_remaining =
                clips.info(clip).and_then(|info| Some(info.len_frames? as f32 / info.sample_rate as f32)).unwrap_or_default();
            if clip == sfx.radio_fire_in_hole {
                self.radio_fire_cooldown = 2.5;
            }
        }
    }

    pub(super) fn sync_match(
        &mut self,
        cx: &mut Ctx<'_>,
        st: &mut ClientState,
        m: &NetMatch,
        players: &[(Entity, PlayerBody, NetPlayer)],
        listener: Listener,
        meshes: EffectMeshes,
    ) {
        let now = cx.time.elapsed() as f32;
        let audio = cx.resources.get::<Audio>().zip(cx.resources.get::<SfxBank>());
        if m.bomb_state == BOMB_PLANTED {
            self.bomb_beep_timer -= cx.time.delta();
            if self.bomb_beep_timer <= 0.0 {
                self.bomb_beep_timer = (m.bomb_ticks as f32 / 60.0 / 40.0 * 0.85 + 0.14).clamp(0.14, 1.0);
                if let Some((audio, sfx)) = &audio {
                    let pos = vec3(m.bomb_x, m.bomb_y, m.bomb_z);
                    let vol = (1.0 - listener.pos.distance(pos) / 45.0).clamp(0.12, 0.65);
                    audio.play(sfx.c4_beep, PlayParams::new().bus(Bus::SFX).volume(vol).pan(listener.pan(pos)));
                }
            }
        } else {
            self.bomb_beep_timer = 0.0;
        }

        let seqs = [m.kill_seq, m.blast_seq, m.tracer_seq];
        let Some([kill, blast, tracer]) = self.last_match_events.replace(seqs) else {
            return;
        };
        if m.kill_seq != kill {
            let name_of = |slot| {
                players.iter().find(|(_, _, p)| p.slot == slot).map(|(_, _, p)| p.display_name()).unwrap_or_else(|| format!("P{slot}"))
            };
            let attacker = name_of(m.kill_attacker_slot);
            let victim = name_of(m.kill_victim_slot);
            let weapon = WeaponId::from_u8(m.kill_weapon).spec().short_name;
            let hs = if m.kill_headshot != 0 { " [HS]" } else { "" };
            st.killfeed.push(KillFeedEntry { text: format!("{attacker} [{weapon}]{hs} {victim}"), ttl: 6.0 });
            if st.killfeed.len() > 5 {
                st.killfeed.remove(0);
            }
            if m.kill_headshot != 0 {
                st.hitmarker_headshot = true;
                if let Some((audio, sfx)) = &audio {
                    audio.play(sfx.headshot, PlayParams::new().bus(Bus::SFX).volume(0.60));
                }
            }
        }
        if m.blast_seq != blast {
            let pos = vec3(m.blast_x, m.blast_y, m.blast_z);
            if let Some((audio, sfx)) = &audio {
                let max_dist = if m.blast_kind == 3 { 90.0 } else { 55.0 };
                let vol = (1.0 - listener.pos.distance(pos) / max_dist).clamp(0.15, 0.90);
                let clip = match m.blast_kind {
                    0 | 3 => sfx.explosion,
                    1 => sfx.flashbang,
                    _ => sfx.smoke,
                };
                audio.play(clip, PlayParams::new().bus(Bus::SFX).volume(vol).pan(listener.pan(pos)));
            }
            self.blast_visual(cx.world, m, meshes, pos, now);
        }
        if m.tracer_seq != tracer {
            let active_map = cx.resources.get::<ActiveMap>();
            self.tracer_visual(cx.world, m, meshes, now, active_map.as_deref());
        }
    }

    fn blast_visual(&mut self, world: &mut World, m: &NetMatch, meshes: EffectMeshes, blast_pos: Vec3, now: f32) {
        match m.blast_kind {
            0 => {
                spawn_vfx_burst(
                    world,
                    &mut self.bursts,
                    meshes.explosion_fireball,
                    blast_pos + Vec3::Y * 0.25,
                    Quat::from_rotation_y(now * 5.0),
                    0.6,
                    4.0,
                    2.2,
                    Vec3::Y,
                    0.55,
                    Some(([1.0, 0.52, 0.14], 120.0, 24.0)),
                );
                spawn_vfx_burst(
                    world,
                    &mut self.bursts,
                    meshes.blast_ring,
                    blast_pos + Vec3::Y * 0.12,
                    Quat::IDENTITY,
                    0.6,
                    4.5,
                    1.5,
                    Vec3::Y,
                    0.55,
                    None,
                );
                self.spawn_spark_emitter(
                    world,
                    meshes.spark_mat,
                    blast_pos + Vec3::Y * 0.25,
                    Vec3::Y,
                    42,
                    [4.5, 13.0],
                    1.45,
                    [0.35, 0.95],
                    0.26,
                    0.04,
                    [1.0, 0.78, 0.28, 1.0],
                    [1.0, 0.22, 0.04, 0.0],
                );
            }
            3 => {
                spawn_vfx_burst(
                    world,
                    &mut self.bursts,
                    meshes.explosion_fireball,
                    blast_pos + Vec3::Y * 0.5,
                    Quat::from_rotation_y(now * 3.0),
                    1.5,
                    11.5,
                    1.2,
                    Vec3::Y,
                    1.4,
                    Some(([1.0, 0.45, 0.10], 320.0, 48.0)),
                );
                spawn_vfx_burst(
                    world,
                    &mut self.bursts,
                    meshes.blast_ring,
                    blast_pos + Vec3::Y * 0.25,
                    Quat::IDENTITY,
                    1.5,
                    13.0,
                    0.9,
                    Vec3::Y,
                    1.4,
                    None,
                );
                self.spawn_spark_emitter(
                    world,
                    meshes.spark_mat,
                    blast_pos + Vec3::Y * 0.6,
                    Vec3::Y,
                    90,
                    [6.0, 22.0],
                    1.65,
                    [0.5, 1.55],
                    0.42,
                    0.06,
                    [1.0, 0.86, 0.36, 1.0],
                    [1.0, 0.18, 0.02, 0.0],
                );
            }
            1 => {
                spawn_vfx_burst(
                    world,
                    &mut self.bursts,
                    meshes.impact_spark,
                    blast_pos + Vec3::Y * 0.2,
                    Quat::from_rotation_z(now * 17.0),
                    0.8,
                    4.5,
                    10.0,
                    Vec3::Z,
                    0.28,
                    Some(([1.0, 1.0, 1.0], 240.0, 34.0)),
                );
            }
            _ => {}
        }
    }

    fn tracer_visual(
        &mut self,
        world: &mut World,
        m: &NetMatch,
        meshes: EffectMeshes,
        now: f32,
        map: Option<&ActiveMap>,
    ) {
        let a = vec3(m.tracer_ax, m.tracer_ay, m.tracer_az);
        let b = vec3(m.tracer_bx, m.tracer_by, m.tracer_bz);
        let delta = b - a;
        let len = delta.length();
        let mut hit_normal = Vec3::Y;
        let mut hit_point = None;
        if len > 0.8 {
            let mid = (a + b) * 0.5;
            let dir = delta / len;
            let yaw = (-dir.x).atan2(-dir.z);
            let pitch = dir.y.clamp(-1.0, 1.0).asin();
            let mut tr = Transform3D::from_position(mid);
            tr.set_rotation(Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch));
            tr.scale = vec3(1.5, 1.5, len.min(75.0)).into();
            let te = world.spawn((meshes.tracer, tr, ShadowCaster { enabled: 0 }));
            self.tracers.push(TracerBeam { entity: te, ttl: 0.085 });

            if let Some(map) = map
                && let Some(hit) = map.raycast(a, dir, len + 0.6)
                && (hit.point - b).length() < 0.45
            {
                hit_normal = hit.normal;
                hit_point = Some(hit.point);
            }
        }
        spawn_vfx_burst(
            world,
            &mut self.bursts,
            meshes.impact_spark,
            b,
            Quat::from_rotation_z(now * 29.0),
            0.4,
            1.6,
            14.0,
            Vec3::Z,
            0.15,
            None,
        );

        if let Some(hp) = hit_point {
            if meshes.bullet_hole_mat_id != 0 {
                let mut tr = Transform3D::from_position(hp + hit_normal * 0.01);
                tr.set_rotation(align_up_to_normal(hit_normal, now * 13.7));
                tr.scale = vec3(0.24, 0.16, 0.24).into();
                let decal_ent = world.spawn((
                    tr,
                    Decal {
                        material: meshes.bullet_hole_mat_id,
                        layer: 1,
                        normal_fade: 0.35,
                        opacity: 0.92,
                        enabled: 1,
                    },
                ));
                if self.decals.len() >= MAX_BULLET_DECALS
                    && let Some(old) = self.decals.pop_front()
                {
                    let _ = world.despawn(old);
                }
                self.decals.push_back(decal_ent);
            }
            self.spawn_spark_emitter(
                world,
                meshes.spark_mat,
                hp + hit_normal * 0.03,
                hit_normal,
                12,
                [2.2, 6.5],
                0.85,
                [0.12, 0.32],
                0.09,
                0.01,
                [1.0, 0.85, 0.42, 1.0],
                [1.0, 0.32, 0.05, 0.0],
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_spark_emitter(
        &mut self,
        world: &mut World,
        material: MaterialHandle,
        pos: Vec3,
        normal: Vec3,
        count: u32,
        speed: [f32; 2],
        spread_angle: f32,
        lifetime: [f32; 2],
        size_start: f32,
        size_end: f32,
        color_start: [f32; 4],
        color_end: [f32; 4],
    ) {
        self.particle_seed = self.particle_seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut emitter = ParticleEmitter::default();
        emitter.material = material;
        emitter.blend = BlendMode::Additive;
        emitter.billboard = BillboardMode::Spherical;
        emitter.max_particles = count;
        emitter.rate = 0.0;
        emitter.lifetime = lifetime;
        emitter.speed = speed;
        emitter.spread_angle = spread_angle;
        emitter.gravity = [0.0, -14.0, 0.0];
        emitter.size_start = size_start;
        emitter.size_end = size_end;
        emitter.color_start = color_start;
        emitter.color_end = color_end;
        emitter.world_space = true;
        emitter.enabled = true;
        emitter.seed = self.particle_seed;
        emitter.burst(count);
        let mut tr = Transform3D::from_position(pos);
        let base_rot = align_up_to_normal(normal, 0.0);
        tr.set_rotation(base_rot);
        let entity = world.spawn((tr, emitter));
        let ttl = lifetime[1] + 0.12;
        self.bursts.push(VfxBurst {
            entity: Some(entity),
            light: None,
            light_peak: 0.0,
            ttl,
            max_ttl: ttl,
            start_scale: 1.0,
            end_scale: 1.0,
            spin_speed: 0.0,
            spin_axis: Vec3::Y,
            base_rot,
        });
    }

    pub(super) fn advance_visuals(&mut self, world: &mut World, dt: f32) {
        // Expire bullet tracers
        let mut i = 0;
        while i < self.tracers.len() {
            self.tracers[i].ttl -= dt;
            if self.tracers[i].ttl <= 0.0 {
                let te = self.tracers.swap_remove(i).entity;
                let _ = world.despawn(te);
            } else {
                i += 1;
            }
        }

        // Animate & expire combat VFX bursts and transient point lights
        let mut bi = 0;
        while bi < self.bursts.len() {
            self.bursts[bi].ttl -= dt;
            if self.bursts[bi].ttl <= 0.0 {
                let done = self.bursts.swap_remove(bi);
                if let Some(e) = done.entity {
                    let _ = world.despawn(e);
                }
                if let Some(le) = done.light {
                    let _ = world.despawn(le);
                }
                continue;
            }
            let b = &self.bursts[bi];
            let progress = (1.0 - b.ttl / b.max_ttl).clamp(0.0, 1.0);
            let ease = 1.0 - (1.0 - progress) * (1.0 - progress);
            let rem = 1.0 - progress;
            if let Some(e) = b.entity
                && let Ok(mut t) = world.get::<&mut Transform3D>(e)
            {
                let s = b.start_scale + (b.end_scale - b.start_scale) * ease;
                t.scale = Vec3::splat(s).into();
                if b.spin_speed != 0.0 {
                    let elapsed = b.max_ttl - b.ttl;
                    t.set_rotation(b.base_rot * Quat::from_axis_angle(b.spin_axis, elapsed * b.spin_speed));
                }
            }
            if let Some(le) = b.light
                && let Ok(mut pl) = world.get::<&mut PointLight>(le)
            {
                pl.intensity = b.light_peak * rem * rem;
            }
            bi += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn spawn_vfx_burst(
    world: &mut World,
    bursts: &mut Vec<VfxBurst>,
    mesh: MeshHandle,
    pos: Vec3,
    base_rot: Quat,
    start_scale: f32,
    end_scale: f32,
    spin_speed: f32,
    spin_axis: Vec3,
    ttl: f32,
    light_spec: Option<([f32; 3], f32, f32)>,
) {
    let mut tr = Transform3D::from_position(pos);
    tr.set_rotation(base_rot);
    tr.scale = Vec3::splat(start_scale).into();
    let entity = world.spawn((mesh, tr, ShadowCaster { enabled: 0 }));
    let (light, light_peak) = match light_spec {
        Some((color, intensity, range)) => {
            let le = world.spawn((PointLight { color, intensity, range, enabled: 1 }, Transform3D::from_position(pos)));
            (Some(le), intensity)
        }
        None => (None, 0.0),
    };
    bursts.push(VfxBurst {
        entity: Some(entity),
        light,
        light_peak,
        ttl,
        max_ttl: ttl,
        start_scale,
        end_scale,
        spin_speed,
        spin_axis,
        base_rot,
    });
}

fn spawn_vfx_light(world: &mut World, bursts: &mut Vec<VfxBurst>, pos: Vec3, color: [f32; 3], intensity: f32, range: f32, ttl: f32) {
    let le = world.spawn((PointLight { color, intensity, range, enabled: 1 }, Transform3D::from_position(pos)));
    bursts.push(VfxBurst {
        entity: None,
        light: Some(le),
        light_peak: intensity,
        ttl,
        max_ttl: ttl,
        start_scale: 1.0,
        end_scale: 1.0,
        spin_speed: 0.0,
        spin_axis: Vec3::Y,
        base_rot: Quat::IDENTITY,
    });
}
