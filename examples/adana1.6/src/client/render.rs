//! Scene synchronization for cameras, world meshes, the crosshair, and post-processing.

use std::collections::BTreeMap;

use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::{AnimationPlayer, BoneSocket, RenderLayer, ShadowCaster};
use efeengine_shaders::ShaderRegistry;

use super::effects::{EffectMeshes, EffectsState, Listener};
use super::{ClientState, Screen, SessionKind, find_local_entity};
use crate::assets::GameAssets;
use crate::assets::character::{CLIP_CROUCH, CLIP_IDLE, CLIP_RUN, RUN_REF_SPEED};
use crate::assets::shaders::PostFxShader;
use crate::protocol::{BOMB_DROPPED, BOMB_PLANTED, NetGrenade, NetMatch, NetPlayer, PlayerBody, TEAM_T};
use crate::weapons::WeaponId;

struct CrosshairBars {
    top: Entity,
    bottom: Entity,
    left: Entity,
    right: Entity,
    hit_a: Entity,
    hit_b: Entity,
}

#[derive(Clone, Copy)]
struct FrameMeshes {
    player_t: MeshHandle,
    player_ct: MeshHandle,
    soldier_r_hand_node: u32,
    viewmodels: [MeshHandle; 12],
    grenade_he: MeshHandle,
    grenade_flash: MeshHandle,
    grenade_smoke: MeshHandle,
    smoke_cloud: MeshHandle,
    oil_barrel: MeshHandle,
    effects: EffectMeshes,
}

/// Tracks client-only visual entities spawned to mirror replicated state.
pub struct VisualMirrors {
    pub cam_3d: Entity,
    pub viewmodel: Entity,
    pub muzzle: Entity,
    pub c4_prop: Entity,
    pub players: BTreeMap<Entity, (Entity, Entity, u8)>, // sim_entity -> (body_entity, weapon_entity, team)
    pub grenades: BTreeMap<Entity, (Entity, bool)>,      // sim_entity -> (mesh_entity, is_smoke)
    effects: EffectsState,
    crosshair: CrosshairBars,
}

pub fn install_scene_objects(engine: &mut Engine) {
    let (vm_mesh, muzzle_mesh, c4_mesh) = {
        let assets = engine.resources().get::<GameAssets>().expect("GameAssets");
        (assets.viewmodel_mesh(WeaponId::Ak47), assets.muzzle_flash, assets.c4_world)
    };

    let world = engine.world_mut();
    // 3D FPS Camera
    let mut cam = Camera::perspective_3d();
    cam.fov_y = 75.0_f32.to_radians();
    cam.near = 0.06;
    cam.far = 260.0;
    let cam_3d = world.spawn((cam, Transform3D::from_position(vec3(0.0, 8.0, 14.0))));

    // 2D Overlay Camera for crisp CS 1.6 crosshair & hitmarker
    world.spawn((Camera::new_2d(), Transform::default()));

    // First-person weapon viewmodel + muzzle flash on dedicated Viewmodel layer (zero wall clipping!)
    let viewmodel = world.spawn((
        vm_mesh,
        Transform3D::default(),
        RenderLayer::viewmodel(),
        Visibility::HIDDEN,
        ShadowCaster { enabled: 0 },
    ));
    let muzzle = world.spawn((
        muzzle_mesh,
        Transform3D::default(),
        RenderLayer::viewmodel(),
        Visibility::HIDDEN,
        ShadowCaster { enabled: 0 },
    ));
    let c4_prop = world.spawn((c4_mesh, Transform3D::default(), Visibility::HIDDEN, ShadowCaster { enabled: 1 }));

    // Classic CS 1.6 bright-green dynamic crosshair bars (4 bars + 2 hitmarker diagonals)
    let green = [0.22, 1.0, 0.25, 0.92];
    let white = [1.0, 0.95, 0.85, 0.95];
    let make_bar = |w: &mut World, color: [f32; 4], size: Vec2| {
        w.spawn((Transform::default(), Sprite { color, ..Sprite::default() }.with_size(size), Visibility::HIDDEN))
    };
    let crosshair = CrosshairBars {
        top: make_bar(world, green, vec2(2.0, 9.0)),
        bottom: make_bar(world, green, vec2(2.0, 9.0)),
        left: make_bar(world, green, vec2(9.0, 2.0)),
        right: make_bar(world, green, vec2(9.0, 2.0)),
        hit_a: make_bar(world, white, vec2(14.0, 2.0)),
        hit_b: make_bar(world, white, vec2(14.0, 2.0)),
    };

    engine.insert_resource(VisualMirrors {
        cam_3d,
        viewmodel,
        muzzle,
        c4_prop,
        players: BTreeMap::new(),
        grenades: BTreeMap::new(),
        effects: EffectsState::default(),
        crosshair,
    });
}

pub fn sync_render_and_audio(cx: &mut Ctx<'_>) {
    let dt = cx.time.delta();
    let now = cx.time.elapsed() as f32;
    let local_ent = find_local_entity(cx);

    let Some(mut st) = cx.resources.remove::<ClientState>() else { return };
    let Some(mut mirrors) = cx.resources.remove::<VisualMirrors>() else {
        cx.resources.insert(st);
        return;
    };

    let assets_meshes = cx.resources.get::<GameAssets>().map(|a| FrameMeshes {
        player_t: a.player_t,
        player_ct: a.player_ct,
        soldier_r_hand_node: a.soldier_r_hand_node,
        viewmodels: a.viewmodels,
        grenade_he: a.grenade_he,
        grenade_flash: a.grenade_flash,
        grenade_smoke: a.grenade_smoke,
        smoke_cloud: a.smoke_cloud,
        oil_barrel: a.oil_barrel,
        effects: EffectMeshes::from(&*a),
    });
    let Some(meshes) = assets_meshes else {
        cx.resources.insert(mirrors);
        cx.resources.insert(st);
        return;
    };

    if std::mem::take(&mut st.effects_reset_pending) {
        mirrors.effects.reset(cx);
    }

    // Decay transient visual timers
    st.recoil_kick = (st.recoil_kick - dt * 5.5).max(0.0);
    st.hurt_flash = (st.hurt_flash - dt * 2.4).max(0.0);
    st.hitmarker_timer = (st.hitmarker_timer - dt * 5.0).max(0.0);
    st.muzzle_timer = (st.muzzle_timer - dt * 22.0).max(0.0);
    for k in &mut st.killfeed {
        k.ttl -= dt;
    }
    st.killfeed.retain(|k| k.ttl > 0.0);

    // 1. Update Camera & First-Person Viewmodel
    let mut flash_alpha = 0.0_f32;
    let mut scoped = false;
    let mut low_hp = 0.0_f32;
    let mut smoke_density = 0.0_f32;
    let mut move_speed = 0.0_f32;
    let mut cam_pos = vec3(0.0, 9.0, 20.0);
    let mut cam_rot = Quat::IDENTITY;

    if st.session == SessionKind::None || local_ent.is_none() {
        // Cinematic slow orbit over the map while on Main Menu!
        let a = now * 0.14;
        let eye = vec3(a.sin() * 24.0, 12.5, a.cos() * 24.0);
        cam_pos = eye;
        let dir = (vec3(0.0, 2.0, 0.0) - eye).normalize_or_zero();
        let yaw = (-dir.x).atan2(-dir.z);
        let pitch = dir.y.asin();
        cam_rot = Quat::from_rotation_y(yaw) * Quat::from_rotation_x(pitch);
        if let Ok(mut ct) = cx.world.get::<&mut Transform3D>(mirrors.cam_3d) {
            ct.position = eye.into();
            ct.set_rotation(cam_rot);
        }
        if let Ok(mut c) = cx.world.get::<&mut Camera>(mirrors.cam_3d) {
            c.fov_y = 75.0_f32.to_radians();
        }
        set_visible(cx.world, mirrors.viewmodel, false);
        set_visible(cx.world, mirrors.muzzle, false);
    } else if let Some(le) = local_ent {
        let local_snap =
            cx.world.get::<&PlayerBody>(le).ok().zip(cx.world.get::<&NetPlayer>(le).ok()).map(|(b, p)| ((*b).clone(), (*p).clone()));

        if let Some((body, player)) = local_snap {
            let alive = player.alive != 0;
            let weapon = player.weapon_id();
            flash_alpha = player.flash_alpha as f32 / 255.0;
            scoped = alive && weapon == WeaponId::Awp && player.scope_level > 0;
            low_hp = if alive && player.hp < 30 { (1.0 - player.hp as f32 / 30.0) * (0.65 + 0.35 * (now * 6.0).sin().abs()) } else { 0.0 };
            move_speed = vec2(body.vx, body.vz).length();

            let local_muzzle_flash = mirrors.effects.sync_local(cx, &mut st, le, &body, &player);

            // Position 3D FPS camera
            let view_yaw = st.yaw;
            let view_pitch = (st.pitch + st.recoil_kick * 0.08).clamp(-1.52, 1.52);
            cam_rot = Quat::from_rotation_y(view_yaw) * Quat::from_rotation_x(view_pitch);
            let eye = if alive {
                body.eye_pos()
            } else {
                // Spectator death cam slightly above body
                body.pos() + vec3(0.0, 3.2, 2.0)
            };
            cam_pos = eye;

            if let Ok(mut ct) = cx.world.get::<&mut Transform3D>(mirrors.cam_3d) {
                ct.position = eye.into();
                ct.set_rotation(cam_rot);
            }
            if let Ok(mut c) = cx.world.get::<&mut Camera>(mirrors.cam_3d) {
                let fov_deg: f32 = match (alive && weapon == WeaponId::Awp, player.scope_level) {
                    (true, 1) => 36.0,
                    (true, 2) => 15.0,
                    _ => 76.0,
                };
                c.fov_y = fov_deg.to_radians();
            }

            // Position 3D First-Person Viewmodel on RenderLayer::viewmodel() with sway, recoil, reload & inspect
            let show_vm = alive && !scoped && flash_alpha < 0.88;
            set_visible(cx.world, mirrors.viewmodel, show_vm);
            let bob = if body.grounded != 0 && move_speed > 0.5 {
                (now * 10.5).sin() * 0.011 * (move_speed / 6.0).min(1.0)
            } else {
                0.0
            };
            let bob_x = if body.grounded != 0 && move_speed > 0.5 {
                (now * 5.25).cos() * 0.008 * (move_speed / 6.0).min(1.0)
            } else {
                0.0
            };
            let sway_x = st.look_sway.x.clamp(-0.06, 0.06);
            let sway_y = st.look_sway.y.clamp(-0.05, 0.05);
            let reload_dip = if player.reload_ticks > 0 { -0.15 } else { 0.0 };
            let reload_roll = if player.reload_ticks > 0 { 0.32 } else { 0.0 };
            let kick_z = st.recoil_kick * 0.085;

            let insp = st.inspect_timer.clamp(0.0, 3.0);
            let insp_env = if insp > 0.0 {
                let fade_in = (1.0 - (insp - 1.8).max(0.0)).clamp(0.0, 1.0);
                let fade_out = (insp * 1.4).clamp(0.0, 1.0);
                fade_in.min(fade_out)
            } else {
                0.0
            };
            let insp_yaw = insp_env * (insp * 2.2).sin() * 0.65;
            let insp_roll = insp_env * (0.42 + (insp * 2.2).cos() * 0.28);
            let insp_pitch = insp_env * 0.16;
            let insp_off = vec3(-0.045, 0.045, -0.025) * insp_env;

            let equip_off = match weapon {
                WeaponId::C4 => vec3(-0.03, -0.01, -0.06),
                WeaponId::HeGrenade | WeaponId::Flashbang | WeaponId::SmokeGrenade => vec3(0.0, 0.03, -0.02),
                _ => Vec3::ZERO,
            };
            let local_off = vec3(0.21 + bob_x + sway_x, -0.17 + bob + sway_y + reload_dip, -0.34 + kick_z)
                + equip_off
                + insp_off;
            let vm_rot = cam_rot
                * Quat::from_rotation_y(-sway_x * 1.35 + insp_yaw)
                * Quat::from_rotation_x(st.recoil_kick * 0.20 + sway_y * 1.15 + insp_pitch)
                * Quat::from_rotation_z(-sway_x * 1.8 + reload_roll + insp_roll);

            if show_vm {
                if let Ok(mut mh) = cx.world.get::<&mut MeshHandle>(mirrors.viewmodel) {
                    *mh = meshes.viewmodels[weapon as usize];
                }
                if let Ok(mut vt) = cx.world.get::<&mut Transform3D>(mirrors.viewmodel) {
                    vt.position = (eye + cam_rot * local_off).into();
                    vt.set_rotation(vm_rot);
                }
            }

            // Muzzle flash sprite-mesh + brief dynamic PointLight at barrel tip
            let muzzle_tip_local = match weapon {
                WeaponId::Awp => vec3(0.0, 0.03, -1.16),
                WeaponId::M4a1 => vec3(0.0, 0.02, -1.04),
                WeaponId::Ak47 => vec3(0.0, 0.02, -0.94),
                WeaponId::Mp5 => vec3(0.0, 0.02, -0.62),
                WeaponId::Deagle => vec3(0.0, 0.03, -0.44),
                WeaponId::Usp => vec3(0.0, 0.03, -0.54),
                _ => vec3(0.0, 0.03, -0.32),
            };
            let tip = eye + cam_rot * local_off + vm_rot * muzzle_tip_local;
            if local_muzzle_flash && alive {
                mirrors.effects.local_muzzle_light(cx.world, tip);
            }
            let show_muzzle = show_vm && st.muzzle_timer > 0.05 && weapon.is_gun();
            set_visible(cx.world, mirrors.muzzle, show_muzzle);
            if show_muzzle && let Ok(mut mt) = cx.world.get::<&mut Transform3D>(mirrors.muzzle) {
                mt.position = tip.into();
                mt.set_rotation(vm_rot * Quat::from_rotation_z(now * 47.0));
                mt.scale = Vec3::splat(0.75 + st.muzzle_timer * 0.45).into();
            }
        }
    }
    let listener = Listener { pos: cam_pos, right: (cam_rot * Vec3::X).normalize_or_zero() };

    // 2. Sync remote T & CT soldier 3D meshes
    let active_players: Vec<(Entity, PlayerBody, NetPlayer)> =
        cx.world.query::<(Entity, (&PlayerBody, &NetPlayer))>().iter().map(|(e, (b, p))| (e, b.clone(), p.clone())).collect();

    // Remove visual mirrors (body + BoneSocket weapon) for despawned players
    let stale_p: Vec<Entity> = mirrors.players.keys().copied().filter(|e| !active_players.iter().any(|(ae, _, _)| ae == e)).collect();
    for e in stale_p {
        if let Some((vis, wpn_vis, _)) = mirrors.players.remove(&e) {
            let _ = cx.world.despawn(wpn_vis);
            let _ = cx.world.despawn(vis);
        }
        mirrors.effects.forget_player(e);
    }

    for (ent, body, p) in &active_players {
        let is_local = Some(*ent) == local_ent;
        let want_mesh = if p.team == TEAM_T { meshes.player_t } else { meshes.player_ct };
        let wpn_mesh = meshes.viewmodels[p.weapon_id() as usize];
        let (vis_ent, wpn_ent) = match mirrors.players.get(ent).copied() {
            Some((ve, we, prev_team)) => {
                if prev_team != p.team {
                    if let Ok(mut mh) = cx.world.get::<&mut MeshHandle>(ve) {
                        *mh = want_mesh;
                    }
                    if let Ok(mut sock) = cx.world.get::<&mut BoneSocket>(we) {
                        sock.node = meshes.soldier_r_hand_node;
                    }
                    mirrors.players.insert(*ent, (ve, we, p.team));
                }
                (ve, we)
            }
            None => {
                let ve = cx.world.spawn((
                    want_mesh,
                    Transform3D::default(),
                    AnimationPlayer::default(),
                    Visibility::VISIBLE,
                    ShadowCaster { enabled: 1 },
                ));
                let mut socket = BoneSocket::new(ve, meshes.soldier_r_hand_node);
                socket.offset_position = [0.0, 0.02, -0.04];
                socket.offset_rotation = Quat::from_rotation_y(0.06).to_array();
                socket.offset_scale = [0.85, 0.85, 0.85];
                let we = cx.world.spawn((
                    wpn_mesh,
                    Transform3D::default(),
                    socket,
                    Visibility::VISIBLE,
                    ShadowCaster { enabled: 1 },
                ));
                mirrors.players.insert(*ent, (ve, we, p.team));
                (ve, we)
            }
        };

        let show = !is_local && p.alive != 0;
        set_visible(cx.world, vis_ent, show);
        set_visible(cx.world, wpn_ent, show);
        if show {
            if let Ok(mut mh) = cx.world.get::<&mut MeshHandle>(wpn_ent) {
                *mh = wpn_mesh;
            }
            if let Ok(mut t) = cx.world.get::<&mut Transform3D>(vis_ent) {
                t.position = body.pos().into();
                t.set_rotation(Quat::from_rotation_y(body.yaw));
                t.scale = Vec3::ONE.into();
            }
            if let Ok(mut anim) = cx.world.get::<&mut AnimationPlayer>(vis_ent) {
                let speed = vec2(body.vx, body.vz).length();
                let (target_clip, target_speed) = if body.crouched != 0 {
                    (CLIP_CROUCH, 1.0)
                } else if speed > 0.6 {
                    (CLIP_RUN, (speed / RUN_REF_SPEED).clamp(0.45, 1.45))
                } else {
                    (CLIP_IDLE, 1.0)
                };
                anim.crossfade_to(target_clip, 0.14, true);
                anim.speed = target_speed;
            }
        }

        if !is_local && st.session != SessionKind::None {
            mirrors.effects.sync_remote(cx, listener, meshes.effects, *ent, body, p);
        }
    }

    // Attach sculpted oil_barrel.glb mesh to any dynamic PhysicsBarrel entity missing a MeshHandle.
    if meshes.oil_barrel.id != 0 {
        let barrels_missing_mesh: Vec<Entity> = cx
            .world
            .query::<(Entity, &crate::map::PhysicsBarrel)>()
            .iter()
            .filter_map(|(e, _)| cx.world.get::<&MeshHandle>(e).is_err().then_some(e))
            .collect();
        for be in barrels_missing_mesh {
            let _ = cx.world.insert(be, (meshes.oil_barrel, ShadowCaster { enabled: 1 }));
        }
    }

    // 3. Sync active Grenades & Volumetric Smoke Clouds + compute smoke immersion
    let active_grens: Vec<(Entity, NetGrenade)> = cx.world.query::<(Entity, &NetGrenade)>().iter().map(|(e, g)| (e, g.clone())).collect();

    let stale_g: Vec<Entity> = mirrors.grenades.keys().copied().filter(|e| !active_grens.iter().any(|(ae, _)| ae == e)).collect();
    for e in stale_g {
        if let Some((vis, _)) = mirrors.grenades.remove(&e) {
            let _ = cx.world.despawn(vis);
        }
    }

    for (ent, g) in &active_grens {
        let is_smoke_cloud = g.kind == 2 && g.smoke_ticks > 0;
        let mesh = if is_smoke_cloud {
            meshes.smoke_cloud
        } else {
            match g.kind {
                0 => meshes.grenade_he,
                1 => meshes.grenade_flash,
                _ => meshes.grenade_smoke,
            }
        };
        let vis_ent = match mirrors.grenades.get(ent).copied() {
            Some((ve, was_smoke)) => {
                if was_smoke != is_smoke_cloud {
                    if let Ok(mut mh) = cx.world.get::<&mut MeshHandle>(ve) {
                        *mh = mesh;
                    }
                    mirrors.grenades.insert(*ent, (ve, is_smoke_cloud));
                }
                ve
            }
            None => {
                let ve = cx.world.spawn((
                    mesh,
                    Transform3D::default(),
                    Visibility::VISIBLE,
                    ShadowCaster { enabled: u32::from(!is_smoke_cloud) },
                ));
                mirrors.grenades.insert(*ent, (ve, is_smoke_cloud));
                ve
            }
        };
        let gpos = vec3(g.x, g.y, g.z);
        if let Ok(mut t) = cx.world.get::<&mut Transform3D>(vis_ent) {
            t.position = gpos.into();
            if is_smoke_cloud {
                let fade = (g.smoke_ticks as f32 / 90.0).clamp(0.15, 1.0);
                t.scale = Vec3::splat(fade).into();
            } else {
                t.scale = Vec3::splat(1.45).into();
            }
        }
        if is_smoke_cloud {
            let d = cam_pos.distance(gpos + vec3(0.0, 1.2, 0.0));
            if d < 4.2 {
                smoke_density = smoke_density.max(1.0 - d / 4.2);
            }
        }
    }

    // C4 world prop and replicated combat events
    let match_snap = cx.world.query::<&NetMatch>().iter().next().cloned();
    let c4 = match_snap.as_ref().filter(|m| matches!(m.bomb_state, BOMB_PLANTED | BOMB_DROPPED));
    set_visible(cx.world, mirrors.c4_prop, c4.is_some());
    if let Some(m) = c4
        && let Ok(mut t) = cx.world.get::<&mut Transform3D>(mirrors.c4_prop)
    {
        t.position = vec3(m.bomb_x, m.bomb_y, m.bomb_z).into();
    }

    if st.session != SessionKind::None {
        mirrors.effects.sync_radio(cx, match_snap.as_ref(), &active_grens);
        if let Some(m) = &match_snap {
            mirrors.effects.sync_match(cx, &mut st, m, &active_players, listener, meshes.effects);
        }
    }
    mirrors.effects.advance_visuals(cx.world, dt);

    // 5. Update dynamic 2D CS 1.6 Crosshair & Hitmarker
    let show_xhair = st.screen == Screen::Playing && !st.buy_menu_open && !scoped && st.session != SessionKind::None;
    let gap = 7.0 + move_speed * 1.4 + st.recoil_kick * 22.0;
    for (ent, pos) in [
        (mirrors.crosshair.top, vec2(0.0, gap)),
        (mirrors.crosshair.bottom, vec2(0.0, -gap)),
        (mirrors.crosshair.left, vec2(-gap, 0.0)),
        (mirrors.crosshair.right, vec2(gap, 0.0)),
    ] {
        set_visible(cx.world, ent, show_xhair);
        if let Ok(mut t) = cx.world.get::<&mut Transform>(ent) {
            t.position = pos;
        }
    }
    let show_hit = show_xhair && st.hitmarker_timer > 0.05;
    let hcol = if st.hitmarker_headshot { [1.0, 0.18, 0.12, st.hitmarker_timer] } else { [1.0, 0.96, 0.85, st.hitmarker_timer] };
    for (ent, rot) in [(mirrors.crosshair.hit_a, 0.785_f32), (mirrors.crosshair.hit_b, -0.785_f32)] {
        set_visible(cx.world, ent, show_hit);
        if let Ok(mut t) = cx.world.get::<&mut Transform>(ent) {
            t.rotation = rot;
        }
        if let Ok(mut s) = cx.world.get::<&mut Sprite>(ent) {
            s.color = hcol;
        }
    }

    // 6. Update Custom WGSL Fullscreen Post-FX + Custom Weapon Muzzle Material Shader
    let (w, h) = cx.window.size;
    let aspect = (w.max(1) as f32) / (h.max(1) as f32);
    let (fog_col, fog_dens) =
        cx.resources.get::<crate::map::ActiveMap>().map(|m| (m.fog_color, m.fog_density)).unwrap_or(([0.84, 0.75, 0.58], 0.008));
    let mut ready_muzzle_mat = None;
    if let Some(mut post_fx) = cx.resources.remove::<PostFxShader>() {
        if let Some(reg) = cx.resources.get::<ShaderRegistry>() {
            post_fx.update(
                &reg,
                flash_alpha,
                st.hurt_flash,
                scoped,
                aspect,
                smoke_density,
                low_hp,
                now,
                st.muzzle_timer,
                fog_col,
                fog_dens,
            );
            if !post_fx.muzzle_mat_applied
                && let Some(mid) = post_fx.muzzle_mat_id
                && let Some(mat_handle) = reg.material(mid)
            {
                post_fx.muzzle_mat_applied = true;
                ready_muzzle_mat = Some(mat_handle);
            }
        }
        cx.resources.insert(post_fx);
    }
    if let Some(mh) = ready_muzzle_mat {
        let _ = cx.world.insert_one(mirrors.muzzle, mh);
    }

    cx.resources.insert(mirrors);
    cx.resources.insert(st);
}

fn set_visible(world: &mut World, entity: Entity, visible: bool) {
    if let Ok(mut v) = world.get::<&mut Visibility>(entity) {
        *v = if visible { Visibility::VISIBLE } else { Visibility::HIDDEN };
    }
}
