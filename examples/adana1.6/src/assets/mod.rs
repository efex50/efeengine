//! Client-side visual & audio assets: Sculta GLB weapons/equipment/architecture/props,
//! rigged soldiers, decals, particles, map point lights, custom WGSL shaders, and synthesized SFX.

pub mod audio;
pub mod character;
pub mod models;
pub mod shaders;

use std::f32::consts::PI;

use efeengine_core::ecs::Resources;
use efeengine_core::glam::Quat;
use efeengine_core::prelude::*;
use efeengine_render3d::contract::{Sampler, TextureRef, Wrap};
use efeengine_render3d::{
    Assets3D, BlendMode, Decal, DirectionalLight, EnvironmentLight, MaterialAsset, MaterialHandle,
    PointLight, Render3DSettings, ShadowCaster, ShadowLight, Sky, ViewmodelDepth,
};

use crate::map::{ActiveMap, MapMat};
use crate::protocol::MAP_ASSAULT;
use crate::weapons::WeaponId;

// Sculpted Sculta GLBs (glTF Y-up, -Z forward, watertight).
const GLB_WPN_KNIFE: &[u8] = include_bytes!("../../assets/models/weapons/knife.glb");
const GLB_WPN_GLOCK18: &[u8] = include_bytes!("../../assets/models/weapons/glock18.glb");
const GLB_WPN_USP: &[u8] = include_bytes!("../../assets/models/weapons/usp.glb");
const GLB_WPN_DEAGLE: &[u8] = include_bytes!("../../assets/models/weapons/deagle.glb");
const GLB_WPN_MP5: &[u8] = include_bytes!("../../assets/models/weapons/mp5.glb");
const GLB_WPN_AK47: &[u8] = include_bytes!("../../assets/models/weapons/ak47.glb");
const GLB_WPN_M4A1: &[u8] = include_bytes!("../../assets/models/weapons/m4a1.glb");
const GLB_WPN_AWP: &[u8] = include_bytes!("../../assets/models/weapons/awp.glb");

const GLB_C4: &[u8] = include_bytes!("../../assets/models/props/c4.glb");
const GLB_GRENADE_HE: &[u8] = include_bytes!("../../assets/models/props/grenade_he.glb");
const GLB_GRENADE_FLASH: &[u8] = include_bytes!("../../assets/models/props/grenade_flash.glb");
const GLB_GRENADE_SMOKE: &[u8] = include_bytes!("../../assets/models/props/grenade_smoke.glb");
const GLB_SMOKE_CLOUD: &[u8] = include_bytes!("../../assets/models/props/smoke_cloud.glb");
const GLB_MUZZLE_FLASH: &[u8] = include_bytes!("../../assets/models/props/muzzle_flash.glb");

const GLB_DUST2_CAR: &[u8] = include_bytes!("../../assets/models/props/dust2_car.glb");
const GLB_ASSAULT_APC: &[u8] = include_bytes!("../../assets/models/props/assault_apc.glb");
const GLB_CRATE_WOOD: &[u8] = include_bytes!("../../assets/models/props/crate_wood.glb");
const GLB_OIL_BARREL: &[u8] = include_bytes!("../../assets/models/props/oil_barrel.glb");
const GLB_HANGING_LAMP: &[u8] = include_bytes!("../../assets/models/props/hanging_lamp.glb");

const GLB_DUST2_ARCH: &[u8] = include_bytes!("../../assets/models/maps/dust2_arch.glb");
const GLB_ASSAULT_ARCH: &[u8] = include_bytes!("../../assets/models/maps/assault_arch.glb");

pub struct GameAssets {
    pub map_entity: Option<Entity>,
    pub sun_entity: Option<Entity>,
    pub map_lights: Vec<Entity>,
    pub map_prop_entities: Vec<Entity>,
    pub loaded_map_id: Option<u8>,
    pub map_mesh: MeshHandle,
    pub player_t: MeshHandle,
    pub player_ct: MeshHandle,
    pub soldier_r_hand_node: u32,
    pub viewmodels: [MeshHandle; 12],
    pub c4_world: MeshHandle,
    pub grenade_he: MeshHandle,
    pub grenade_flash: MeshHandle,
    pub grenade_smoke: MeshHandle,
    pub smoke_cloud: MeshHandle,
    pub tracer: MeshHandle,
    pub muzzle_flash: MeshHandle,
    pub impact_spark: MeshHandle,
    pub explosion_fireball: MeshHandle,
    pub blast_ring: MeshHandle,
    pub dust2_car: MeshHandle,
    pub assault_apc: MeshHandle,
    pub crate_wood: MeshHandle,
    pub oil_barrel: MeshHandle,
    pub hanging_lamp: MeshHandle,
    pub dust2_arch: MeshHandle,
    pub assault_arch: MeshHandle,
    pub bullet_hole_decal_mat: MaterialHandle,
    pub grunge_decal_mat: MaterialHandle,
    pub spark_particle_mat: MaterialHandle,
}

/// Orient a `Decal` or wall-normal `ParticleEmitter` so its local `+Y` axis points along `normal`.
pub fn align_up_to_normal(normal: Vec3, spin: f32) -> Quat {
    let n = normal.normalize_or_zero();
    let align = if n.y < -0.999 {
        Quat::from_rotation_x(PI)
    } else if n.length_squared() < 1e-6 {
        Quat::IDENTITY
    } else {
        Quat::from_rotation_arc(Vec3::Y, n)
    };
    align * Quat::from_rotation_y(spin)
}

impl GameAssets {
    pub fn install(engine: &mut Engine, map: &ActiveMap) -> Self {
        let clamp_sampler = Sampler { wrap_u: Wrap::Clamp, wrap_v: Wrap::Clamp, ..Sampler::default() };
        let (
            player_t,
            player_ct,
            soldier_r_hand_node,
            viewmodels,
            c4_world,
            grenade_he,
            grenade_flash,
            grenade_smoke,
            smoke_cloud,
            tracer,
            muzzle_flash,
            impact_spark,
            explosion_fireball,
            blast_ring,
            dust2_car,
            assault_apc,
            crate_wood,
            oil_barrel,
            hanging_lamp,
            dust2_arch,
            assault_arch,
            bullet_hole_decal_mat,
            grunge_decal_mat,
            spark_particle_mat,
        ) = {
            let a = engine.resources_mut().get_mut::<Assets3D>().expect("Assets3D");
            let add_glb = |a: &mut Assets3D, name: &str, bytes: &[u8]| -> MeshHandle {
                a.add_glb(bytes).unwrap_or_else(|e| {
                    global_error(&format!("[adana1.6] glb {name}: {e}"));
                    MeshHandle { id: 0 }
                })
            };
            let add_model = |a: &mut Assets3D, name: &str, model: efeengine_render3d::ModelAsset| -> MeshHandle {
                a.add_model(model).unwrap_or_else(|e| {
                    global_error(&format!("[adana1.6] model {name}: {e}"));
                    MeshHandle { id: 0 }
                })
            };

            let player_t = add_model(a, "player_t", character::soldier_model(true));
            let player_ct = add_model(a, "player_ct", character::soldier_model(false));
            let soldier_r_hand_node = a.find_node(player_t, "r_hand").unwrap_or(7);

            let c4_world = add_glb(a, "c4", GLB_C4);
            let grenade_he = add_glb(a, "grenade_he", GLB_GRENADE_HE);
            let grenade_flash = add_glb(a, "grenade_flash", GLB_GRENADE_FLASH);
            let grenade_smoke = add_glb(a, "grenade_smoke", GLB_GRENADE_SMOKE);
            let viewmodels = [
                add_glb(a, "vm_knife", GLB_WPN_KNIFE),
                add_glb(a, "vm_glock18", GLB_WPN_GLOCK18),
                add_glb(a, "vm_usp", GLB_WPN_USP),
                add_glb(a, "vm_deagle", GLB_WPN_DEAGLE),
                add_glb(a, "vm_mp5", GLB_WPN_MP5),
                add_glb(a, "vm_ak47", GLB_WPN_AK47),
                add_glb(a, "vm_m4a1", GLB_WPN_M4A1),
                add_glb(a, "vm_awp", GLB_WPN_AWP),
                grenade_he,
                grenade_flash,
                grenade_smoke,
                c4_world,
            ];

            let smoke_cloud = add_glb(a, "smoke_cloud", GLB_SMOKE_CLOUD);
            let muzzle_flash = add_glb(a, "muzzle_flash", GLB_MUZZLE_FLASH);
            let dust2_car = add_glb(a, "dust2_car", GLB_DUST2_CAR);
            let assault_apc = add_glb(a, "assault_apc", GLB_ASSAULT_APC);
            let crate_wood = add_glb(a, "crate_wood", GLB_CRATE_WOOD);
            let oil_barrel = add_glb(a, "oil_barrel", GLB_OIL_BARREL);
            let hanging_lamp = add_glb(a, "hanging_lamp", GLB_HANGING_LAMP);
            let dust2_arch = add_glb(a, "dust2_arch", GLB_DUST2_ARCH);
            let assault_arch = add_glb(a, "assault_arch", GLB_ASSAULT_ARCH);

            let tracer = add_model(a, "tracer", models::tracer_model());
            let impact_spark = add_model(a, "impact_spark", models::impact_spark_model());
            let explosion_fireball = add_model(a, "explosion_fireball", models::explosion_fireball_model());
            let blast_ring = add_model(a, "blast_ring", models::blast_ring_model());

            let decal_mat = MaterialAsset {
                base_color: [1.0, 1.0, 1.0, 1.0],
                metallic: 0.0,
                roughness: 0.96,
                base_image: Some(TextureRef { image: 0, sampler: clamp_sampler }),
                blend: BlendMode::Alpha,
                ..MaterialAsset::default()
            };
            let bullet_hole_decal_mat = a
                .add_material_with_images(decal_mat, vec![models::bullet_hole_decal_image()])
                .unwrap_or_else(|e| {
                    global_error(&format!("[adana1.6] bullet decal mat: {e}"));
                    MaterialHandle { id: 0 }
                });
            let grunge_mat = MaterialAsset {
                base_color: [1.0, 1.0, 1.0, 1.0],
                metallic: 0.0,
                roughness: 0.98,
                base_image: Some(TextureRef { image: 0, sampler: clamp_sampler }),
                blend: BlendMode::Alpha,
                ..MaterialAsset::default()
            };
            let grunge_decal_mat = a
                .add_material_with_images(grunge_mat, vec![models::grunge_stain_decal_image()])
                .unwrap_or_else(|e| {
                    global_error(&format!("[adana1.6] grunge decal mat: {e}"));
                    MaterialHandle { id: 0 }
                });
            let spark_mat = MaterialAsset {
                base_color: [1.0, 1.0, 1.0, 1.0],
                unlit: true,
                base_image: Some(TextureRef { image: 0, sampler: clamp_sampler }),
                blend: BlendMode::Additive,
                ..MaterialAsset::default()
            };
            let spark_particle_mat = a
                .add_material_with_images(spark_mat, vec![models::spark_particle_image()])
                .unwrap_or_else(|e| {
                    global_error(&format!("[adana1.6] spark particle mat: {e}"));
                    MaterialHandle { id: 0 }
                });

            (
                player_t,
                player_ct,
                soldier_r_hand_node,
                viewmodels,
                c4_world,
                grenade_he,
                grenade_flash,
                grenade_smoke,
                smoke_cloud,
                tracer,
                muzzle_flash,
                impact_spark,
                explosion_fireball,
                blast_ring,
                dust2_car,
                assault_apc,
                crate_wood,
                oil_barrel,
                hanging_lamp,
                dust2_arch,
                assault_arch,
                bullet_hole_decal_mat,
                grunge_decal_mat,
                spark_particle_mat,
            )
        };

        let mut assets = Self {
            map_entity: None,
            sun_entity: None,
            map_lights: Vec::new(),
            map_prop_entities: Vec::new(),
            loaded_map_id: None,
            map_mesh: MeshHandle { id: 0 },
            player_t,
            player_ct,
            soldier_r_hand_node,
            viewmodels,
            c4_world,
            grenade_he,
            grenade_flash,
            grenade_smoke,
            smoke_cloud,
            tracer,
            muzzle_flash,
            impact_spark,
            explosion_fireball,
            blast_ring,
            dust2_car,
            assault_apc,
            crate_wood,
            oil_barrel,
            hanging_lamp,
            dust2_arch,
            assault_arch,
            bullet_hole_decal_mat,
            grunge_decal_mat,
            spark_particle_mat,
        };
        assets.load_map_with_engine(engine, map);
        assets
    }

    pub fn load_map_with_engine(&mut self, engine: &mut Engine, map: &ActiveMap) {
        if self.loaded_map_id == Some(map.id) {
            return;
        }
        self.clear_map_entities(engine.world_mut());
        if self.map_mesh.id != 0
            && let Some(a3d) = engine.resources_mut().get_mut::<Assets3D>()
        {
            a3d.remove(self.map_mesh);
            self.map_mesh = MeshHandle { id: 0 };
        }
        let handle = engine
            .resources_mut()
            .get_mut::<Assets3D>()
            .and_then(|a| a.add_model(models::map_model(map)).ok())
            .unwrap_or(MeshHandle { id: 0 });
        self.spawn_map_scene(engine.world_mut(), handle, map);
        if let Some(settings) = engine.resources_mut().get_mut::<Render3DSettings>() {
            apply_render_settings(settings, map);
        }
        self.loaded_map_id = Some(map.id);
    }

    pub fn ensure_map_loaded(&mut self, world: &mut World, resources: &mut Resources, map: &ActiveMap) {
        if self.loaded_map_id == Some(map.id) {
            return;
        }
        self.clear_map_entities(world);
        if self.map_mesh.id != 0
            && let Some(a3d) = resources.get_mut::<Assets3D>()
        {
            a3d.remove(self.map_mesh);
            self.map_mesh = MeshHandle { id: 0 };
        }
        let handle = resources
            .get_mut::<Assets3D>()
            .and_then(|a| a.add_model(models::map_model(map)).ok())
            .unwrap_or(MeshHandle { id: 0 });
        self.spawn_map_scene(world, handle, map);
        if let Some(settings) = resources.get_mut::<Render3DSettings>() {
            apply_render_settings(settings, map);
        }
        self.loaded_map_id = Some(map.id);
    }

    fn clear_map_entities(&mut self, world: &mut World) {
        if let Some(old) = self.map_entity.take() {
            let _ = world.despawn(old);
        }
        if let Some(old_sun) = self.sun_entity.take() {
            let _ = world.despawn(old_sun);
        }
        for le in self.map_lights.drain(..) {
            let _ = world.despawn(le);
        }
        for pe in self.map_prop_entities.drain(..) {
            let _ = world.despawn(pe);
        }
    }

    fn spawn_map_scene(&mut self, world: &mut World, map_handle: MeshHandle, map: &ActiveMap) {
        self.map_mesh = map_handle;
        self.map_entity = Some(world.spawn((
            map_handle,
            Transform3D::default(),
            ShadowCaster { enabled: 1 },
        )));

        let mut sun_t = Transform3D::default();
        sun_t.set_rotation(Quat::from_rotation_y(map.sun_yaw) * Quat::from_rotation_x(-map.sun_pitch));
        self.sun_entity = Some(world.spawn((
            DirectionalLight { color: map.sun_color, intensity: map.sun_intensity, enabled: 1 },
            ShadowLight::default(),
            sun_t,
        )));

        // Architectural Sculta overlay (1:1 alignment with dust2.rs / assault.rs, zero z-fighting).
        let arch_mesh = if map.id == MAP_ASSAULT { self.assault_arch } else { self.dust2_arch };
        if arch_mesh.id != 0 {
            self.map_prop_entities.push(world.spawn((
                arch_mesh,
                Transform3D::default(),
                ShadowCaster { enabled: 1 },
            )));
        }

        // Sculpted Sculta vehicles aligned to collision AABBs.
        if map.id == MAP_ASSAULT {
            if self.assault_apc.id != 0 {
                self.map_prop_entities.push(world.spawn((
                    self.assault_apc,
                    Transform3D::from_position(vec3(0.2, 0.0, 20.9)),
                    ShadowCaster { enabled: 1 },
                )));
            }
        } else if self.dust2_car.id != 0 {
            for (pos, yaw) in [
                (vec3(20.6, 0.0, 19.1), -0.24_f32),   // Outside Long
                (vec3(35.35, 0.0, -14.75), 0.21_f32), // A-Long Blue Car
                (vec3(-26.65, 0.0, -16.6), 1.43_f32), // B-Site Car
            ] {
                let mut tr = Transform3D::from_position(pos);
                tr.set_rotation(Quat::from_rotation_y(yaw));
                self.map_prop_entities.push(world.spawn((
                    self.dust2_car,
                    tr,
                    ShadowCaster { enabled: 1 },
                )));
            }
        }

        // Replace every MapMat::CrateWood collision box with scaled sculpted crate_wood.glb.
        if self.crate_wood.id != 0 {
            for bx in &map.boxes {
                if bx.mat != MapMat::CrateWood {
                    continue;
                }
                let size = bx.max - bx.min;
                let center = (bx.min + bx.max) * 0.5;
                let mut tr = Transform3D::from_position(vec3(center.x, bx.min.y, center.z));
                tr.scale = (size / 1.80).into();
                self.map_prop_entities.push(world.spawn((
                    self.crate_wood,
                    tr,
                    ShadowCaster { enabled: 1 },
                )));
            }
        }

        // Map point lights + sculpted hanging pendant lamps mounted slightly above each light.
        for ml in &map.lights {
            let le = world.spawn((
                PointLight { color: ml.color, intensity: ml.intensity, range: ml.range, enabled: 1 },
                Transform3D::from_position(ml.pos),
            ));
            self.map_lights.push(le);

            if self.hanging_lamp.id != 0 {
                let lamp_tr = Transform3D::from_position(ml.pos + vec3(0.0, 0.52, 0.0));
                self.map_prop_entities.push(world.spawn((
                    self.hanging_lamp,
                    lamp_tr,
                    ShadowCaster { enabled: 0 },
                )));
            }
        }

        // Subtle weathering/scuff decals breaking up floor & wall tiling monotony.
        if self.grunge_decal_mat.id != 0 {
            let decals: &[(Vec3, Vec3, Vec3, f32, f32)] = if map.id == MAP_ASSAULT {
                ASSAULT_GRUNGE_DECALS
            } else {
                DUST2_GRUNGE_DECALS
            };
            for &(pos, normal, scale, spin, opacity) in decals {
                let mut tr = Transform3D::from_position(pos);
                tr.set_rotation(align_up_to_normal(normal, spin));
                tr.scale = scale.into();
                self.map_prop_entities.push(world.spawn((
                    tr,
                    Decal {
                        material: self.grunge_decal_mat.id,
                        layer: 0,
                        normal_fade: 0.45,
                        opacity,
                        enabled: 1,
                    },
                )));
            }
        }
    }

    pub fn viewmodel_mesh(&self, w: WeaponId) -> MeshHandle {
        self.viewmodels[w as usize]
    }
}

fn apply_render_settings(settings: &mut Render3DSettings, map: &ActiveMap) {
    settings.frame.ambient = map.ambient;
    settings.frame.sky = Sky::Gradient { top: map.sky_top, bottom: map.sky_bottom };
    settings.frame.environment = EnvironmentLight::FromSky { intensity: 0.85 };
    settings.frame.shadows.distance = 68.0;
    settings.frame.shadows.map_size = 2048;
    settings.frame.shadows.cascades = 3;
    settings.frame.shadows.pcf_radius = 1.25;
    settings.frame.viewmodel.depth = ViewmodelDepth::Clear;
    settings.frame.viewmodel.apply_post_effects = false;
    settings.frame.exposure = 1.08;
}

// (position, surface normal, unit-box scale, spin radians, opacity)
const DUST2_GRUNGE_DECALS: &[(Vec3, Vec3, Vec3, f32, f32)] = &[
    (vec3(-6.0, 2.4, 34.0), Vec3::Y, vec3(5.5, 0.5, 4.8), 0.4, 0.28),
    (vec3(-28.0, 2.4, 33.5), Vec3::Y, vec3(4.8, 0.5, 4.2), 1.9, 0.26),
    (vec3(15.5, 0.0, 21.5), Vec3::Y, vec3(5.2, 0.5, 4.6), 0.9, 0.30),
    (vec3(20.0, 0.0, 9.5), Vec3::Y, vec3(4.4, 0.5, 4.8), 2.3, 0.34),
    (vec3(31.0, 0.0, -5.0), Vec3::Y, vec3(6.2, 0.5, 5.8), 1.2, 0.26),
    (vec3(32.5, -1.2, 12.0), Vec3::Y, vec3(5.4, 0.5, 4.6), 2.8, 0.36),
    (vec3(20.5, 2.6, -29.0), Vec3::Y, vec3(5.8, 0.5, 5.2), 0.5, 0.25),
    (vec3(31.5, 2.6, -34.5), Vec3::Y, vec3(4.6, 0.5, 4.0), 1.7, 0.28),
    (vec3(8.5, 0.0, -28.0), Vec3::Y, vec3(5.5, 0.5, 5.0), 2.1, 0.32),
    (vec3(-3.5, 0.0, 8.0), Vec3::Y, vec3(4.8, 0.5, 5.5), 0.8, 0.28),
    (vec3(-4.0, 0.0, -6.5), Vec3::Y, vec3(5.2, 0.5, 4.8), 1.5, 0.30),
    (vec3(-10.0, 0.0, -24.5), Vec3::Y, vec3(6.0, 0.5, 5.0), 2.5, 0.26),
    (vec3(-29.0, 0.0, -2.5), Vec3::Y, vec3(5.8, 0.5, 5.2), 0.3, 0.38),
    (vec3(-29.0, 0.0, -22.5), Vec3::Y, vec3(6.2, 0.5, 5.6), 1.1, 0.28),
    (vec3(-5.5, 2.2, 23.5), Vec3::X, vec3(4.6, 0.6, 3.6), 0.0, 0.26),
    (vec3(6.5, 2.4, -1.0), Vec3::NEG_X, vec3(5.0, 0.6, 3.8), 0.0, 0.24),
    (vec3(7.5, 2.6, -34.5), Vec3::Z, vec3(5.4, 0.6, 3.8), 0.0, 0.28),
    (vec3(-38.0, 2.4, -21.0), Vec3::X, vec3(5.2, 0.6, 3.6), 0.0, 0.30),
];

const ASSAULT_GRUNGE_DECALS: &[(Vec3, Vec3, Vec3, f32, f32)] = &[
    (vec3(0.0, 0.0, 25.5), Vec3::Y, vec3(6.8, 0.5, 5.4), 0.2, 0.32),
    (vec3(15.0, 0.0, 21.0), Vec3::Y, vec3(5.8, 0.5, 5.2), 1.6, 0.28),
    (vec3(-14.0, 0.0, 20.0), Vec3::Y, vec3(6.2, 0.5, 5.0), 2.4, 0.30),
    (vec3(-2.0, 0.0, 10.5), Vec3::Y, vec3(6.6, 0.5, 5.6), 0.7, 0.34),
    (vec3(25.5, 0.0, 4.0), Vec3::Y, vec3(5.0, 0.5, 6.2), 1.8, 0.30),
    (vec3(26.0, 0.0, -14.0), Vec3::Y, vec3(5.2, 0.5, 5.8), 2.9, 0.32),
    (vec3(-17.5, 0.0, -4.0), Vec3::Y, vec3(5.2, 0.5, 6.0), 0.6, 0.36),
    (vec3(-25.5, 4.2, 12.0), Vec3::Y, vec3(5.0, 0.5, 5.6), 1.3, 0.30),
    (vec3(-25.5, 4.2, -14.0), Vec3::Y, vec3(4.8, 0.5, 5.4), 2.1, 0.32),
    (vec3(2.0, 0.0, -4.5), Vec3::Y, vec3(6.8, 0.5, 6.0), 0.9, 0.36),
    (vec3(-6.0, 0.0, -12.0), Vec3::Y, vec3(5.6, 0.5, 5.2), 2.0, 0.38),
    (vec3(-7.0, 5.4, -7.0), Vec3::Y, vec3(6.4, 0.5, 5.8), 0.4, 0.30),
    (vec3(14.0, 5.4, -5.0), Vec3::Y, vec3(6.2, 0.5, 5.4), 1.5, 0.28),
    (vec3(8.5, 2.6, -18.5), Vec3::Y, vec3(5.4, 0.5, 4.8), 2.7, 0.34),
    (vec3(-10.0, 2.4, 4.2), Vec3::Z, vec3(5.2, 0.6, 3.8), 0.0, 0.26),
    (vec3(8.0, 2.4, 4.2), Vec3::Z, vec3(5.6, 0.6, 3.8), 0.0, 0.28),
    (vec3(-5.0, 3.4, 30.0), Vec3::NEG_Z, vec3(6.4, 0.6, 4.2), 0.0, 0.26),
    (vec3(30.0, 3.2, 8.0), Vec3::NEG_X, vec3(6.2, 0.6, 4.2), 0.0, 0.25),
];
