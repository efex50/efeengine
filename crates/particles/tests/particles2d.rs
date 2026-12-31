//! Tests for 2D particle simulation, culling, caps, zero-field defaults, SDL/wgpu pixels and plugin wiring.

use efeengine_core::ecs::PluginError;
use efeengine_core::glam::Vec2;
use efeengine_core::prelude::*;
use efeengine_core::render::{Blend, OffscreenGpu, SdlDraw2D, SdlSpriteRenderer, SpriteRenderer, TextureChanges, WindowFrame};
use efeengine_particles::{
    DEFAULT_MAX_PARTICLES, MAX_PARTICLES_PER_EMITTER, MAX_PARTICLES_TOTAL, PARTICLE_QUAD_RANK, ParticleEmitter2D, Particles2D,
    Particles2DPlugin,
};

const DT: f64 = 1.0 / 60.0;

fn headless(size: (u32, u32)) -> Engine {
    let mut e = Engine::with_config(EngineConfig { fixed_dt: DT, size, ..EngineConfig::headless() }).expect("headless engine");
    e.add_plugin(Particles2DPlugin).expect("particles plugin");
    e
}

fn white_emitter() -> ParticleEmitter2D {
    ParticleEmitter2D {
        lifetime: Vec2::new(2.0, 3.0),
        speed: Vec2::new(10.0, 30.0),
        spread: 0.4,
        gravity: Vec2::new(0.0, -40.0),
        size: Vec2::new(6.0, 10.0),
        spin: Vec2::new(-1.0, 1.0),
        color_start: [1.0, 0.2, 0.1, 1.0],
        color_end: [0.1, 0.4, 1.0, 0.5],
        seed: 42,
        ..ParticleEmitter2D::default()
    }
}

#[test]
fn component_layout_and_rust_default_are_visible_white() {
    let desc = ParticleEmitter2D::layout();
    assert_eq!(desc.name, "ParticleEmitter2D");
    assert_eq!(desc.size as usize, std::mem::size_of::<ParticleEmitter2D>());
    desc.validate().expect("layout valid");

    let def = ParticleEmitter2D::default();
    assert_eq!(def.max_particles, DEFAULT_MAX_PARTICLES);
    assert_eq!(def.paused, 0);
    assert_eq!(def.color_start, [1.0, 1.0, 1.0, 1.0]);
    assert!(def.size.x > 0.0 && def.size.y > 0.0);
}

#[test]
fn deterministic_for_seed_and_step_size_independent_without_drag() {
    let run = |steps: usize, dt: f32, seed: u32| {
        let mut e = Engine::with_config(EngineConfig { size: (800, 600), ..EngineConfig::headless() }).unwrap();
        e.add_plugin(Particles2DPlugin).unwrap();
        e.world_mut().spawn((Camera::new_2d(), Transform::default()));
        let em = e
            .world_mut()
            .spawn((Transform::from_position(Vec2::new(3.0, -2.0)), ParticleEmitter2D { rate: 10.0, drag: 0.0, seed, ..white_emitter() }));
        // Frame 1 has dt == 0; subsequent frames step by dt.
        e.run_frames(1, f64::from(dt));
        for _ in 0..steps {
            e.run_frames(1, f64::from(dt));
        }
        let f = e.render_frame().clone();
        assert_eq!(f.d2.quads.batches.len(), 1);
        assert_eq!(f.d2.quads.batches[0].style.rank, PARTICLE_QUAD_RANK);
        assert_eq!(f.d2.quads.batches[0].entity, em.id());
        f.d2.quads.quads.clone()
    };

    // Determinism: identical seed produces bit-identical quads.
    let a = run(5, 0.1, 99);
    let b = run(5, 0.1, 99);
    assert_eq!(a.len(), 5);
    assert_eq!(a, b);
    let c = run(5, 0.1, 100);
    assert_ne!(a, c);

    // Step-size independence when drag == 0: 1 step of 1/16 s matches 4 steps of 1/64 s (exact binary floats).
    let run_rate = |steps: usize, dt: f32| {
        let mut e = Engine::with_config(EngineConfig { size: (800, 600), ..EngineConfig::headless() }).unwrap();
        e.add_plugin(Particles2DPlugin).unwrap();
        e.world_mut().spawn((Camera::new_2d(), Transform::default()));
        e.world_mut().spawn((
            Transform::from_position(Vec2::new(3.0, -2.0)),
            ParticleEmitter2D { rate: 80.0, drag: 0.0, seed: 42, ..white_emitter() },
        ));
        e.run_frames(1, f64::from(dt));
        for _ in 0..steps {
            e.run_frames(1, f64::from(dt));
        }
        e.render_frame().d2.quads.quads.clone()
    };
    let coarse = run_rate(1, 0.0625);
    let fine = run_rate(4, 0.015625);
    assert_eq!(coarse.len(), 5);
    assert_eq!(fine.len(), 5);
    for (qc, qf) in coarse.iter().zip(&fine) {
        assert!(Vec2::from_array(qc.center).abs_diff_eq(Vec2::from_array(qf.center), 1e-3), "{qc:?} vs {qf:?}");
        assert!(Vec2::from_array(qc.axis_x).abs_diff_eq(Vec2::from_array(qf.axis_x), 1e-3));
        assert!(Vec2::from_array(qc.axis_y).abs_diff_eq(Vec2::from_array(qf.axis_y), 1e-3));
    }
}

#[test]
fn world_vs_local_space_follows_or_detaches_from_full_transform() {
    let mut e = headless((800, 600));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let common = ParticleEmitter2D {
        lifetime: Vec2::splat(5.0),
        speed: Vec2::ZERO,
        gravity: Vec2::ZERO,
        size: Vec2::splat(10.0),
        spin: Vec2::ZERO,
        color_start: [1.0; 4],
        color_end: [1.0; 4],
        ..ParticleEmitter2D::default()
    };
    let world_em = e.world_mut().spawn((Transform::from_position(Vec2::new(10.0, 20.0)), ParticleEmitter2D { local_space: 0, ..common }));
    let local_em = e.world_mut().spawn((Transform::from_position(Vec2::new(10.0, 20.0)), ParticleEmitter2D { local_space: 1, ..common }));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(world_em, 1);
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(local_em, 1);
    e.run_frames(2, DT);

    // Move, rotate 90 degrees and scale non-uniformly.
    for entity in [world_em, local_em] {
        let mut t = e.world_mut().get::<&mut Transform>(entity).unwrap();
        t.position = Vec2::new(100.0, -30.0);
        t.rotation = std::f32::consts::FRAC_PI_2;
        t.scale = Vec2::new(2.0, 3.0);
    }
    e.run_frames(2, DT);

    let f = e.render_frame();
    let find = |ent: Entity| {
        let b = f.d2.quads.batches.iter().find(|b| b.entity == ent.id()).expect("batch");
        f.d2.quads.quads[b.range.start as usize]
    };
    let wq = find(world_em);
    assert!(Vec2::from_array(wq.center).abs_diff_eq(Vec2::new(10.0, 20.0), 1e-3), "{wq:?}");
    assert!(Vec2::from_array(wq.axis_x).abs_diff_eq(Vec2::new(10.0, 0.0), 1e-3));
    assert!(Vec2::from_array(wq.axis_y).abs_diff_eq(Vec2::new(0.0, 10.0), 1e-3));

    let lq = find(local_em);
    assert!(Vec2::from_array(lq.center).abs_diff_eq(Vec2::new(100.0, -30.0), 1e-3), "{lq:?}");
    // Rotating (10, 0) scaled by (2, 3) CCW by 90 deg gives (0, 20); (0, 10) gives (-30, 0).
    assert!(Vec2::from_array(lq.axis_x).abs_diff_eq(Vec2::new(0.0, 20.0), 1e-3), "{lq:?}");
    assert!(Vec2::from_array(lq.axis_y).abs_diff_eq(Vec2::new(-30.0, 0.0), 1e-3), "{lq:?}");
}

#[test]
fn visibility_hides_without_stopping_and_paused_freezes() {
    let mut e = headless((800, 600));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let em = e.world_mut().spawn((
        Transform::default(),
        Visibility::HIDDEN,
        ParticleEmitter2D {
            rate: 60.0,
            lifetime: Vec2::splat(5.0),
            size: Vec2::splat(8.0),
            color_start: [1.0; 4],
            color_end: [1.0; 4],
            ..Default::default()
        },
    ));
    e.run_frames(11, DT);
    let live = e.resources().get::<Particles2D>().unwrap().count(em);
    assert!(live >= 9, "hidden emitter should keep simulating, got {live}");
    assert!(e.render_frame().d2.quads.is_empty(), "hidden emitter must not push quads");

    // Showing it reveals the already-simulated particles; pausing stops new ones.
    e.world_mut().get::<&mut Visibility>(em).unwrap().visible = 1;
    e.world_mut().get::<&mut ParticleEmitter2D>(em).unwrap().paused = 1;
    e.run_frames(2, DT);
    let after_pause = e.resources().get::<Particles2D>().unwrap().count(em);
    assert_eq!(after_pause, live);
    assert_eq!(e.render_frame().d2.quads.quads.len(), live);
}

#[test]
fn zero_fields_are_harmless_and_removed_entities_or_components_free_pools() {
    let mut e = headless((800, 600));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    // All-zero emitter like Büke leaves out fields: max_particles=0 -> 256, paused=0 -> runs.
    let zeroed = e.world_mut().spawn((
        Transform::default(),
        ParticleEmitter2D {
            max_particles: 0,
            paused: 0,
            lifetime: Vec2::splat(5.0),
            speed: Vec2::ZERO,
            size: Vec2::ZERO,
            color_start: [0.0; 4],
            color_end: [0.0; 4],
            texture: TextureHandle::NONE,
            layer: 0,
            rate: 0.0,
            direction: 0.0,
            spread: 0.0,
            gravity: Vec2::ZERO,
            drag: 0.0,
            spin: Vec2::ZERO,
            additive: 0,
            local_space: 0,
            seed: 0,
        },
    ));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(zeroed, 400);
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().count(zeroed), DEFAULT_MAX_PARTICLES as usize);
    assert!(e.render_frame().d2.quads.is_empty(), "zero size/color pushes no quads");

    // Removing the component drops the pool.
    let comp_drop = e.world_mut().spawn((Transform::default(), white_emitter()));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(comp_drop, 4);
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().pool_count(), 2);
    e.world_mut().remove_one::<ParticleEmitter2D>(comp_drop).unwrap();
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().pool_count(), 1);

    // Despawning the entity drops the pool.
    e.world_mut().despawn(zeroed).unwrap();
    e.run_frames(1, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().pool_count(), 0);
}

#[test]
fn hostile_values_never_panic_or_hang_and_big_emitters_do_not_starve_small_ones() {
    let mut e = headless((800, 600));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let hostile = e.world_mut().spawn((
        Transform::default(),
        ParticleEmitter2D {
            max_particles: u32::MAX,
            rate: f32::INFINITY,
            lifetime: Vec2::new(f32::NAN, 2.0),
            speed: Vec2::new(-5.0, f32::INFINITY),
            direction: f32::NAN,
            spread: f32::INFINITY,
            gravity: Vec2::new(f32::NAN, f32::NEG_INFINITY),
            drag: f32::MAX,
            size: Vec2::new(-2.0, f32::INFINITY),
            spin: Vec2::new(f32::NAN, f32::INFINITY),
            color_start: [f32::NAN; 4],
            color_end: [f32::INFINITY; 4],
            ..ParticleEmitter2D::default()
        },
    ));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(hostile, u32::MAX);
    e.run_frames(3, DT);
    assert!(e.resources().get::<Particles2D>().unwrap().count(hostile) <= MAX_PARTICLES_PER_EMITTER);
    e.world_mut().despawn(hostile).unwrap();
    e.run_frames(1, DT);

    // Global cap: 5 emitters asking for 8,192 each (sum 40,960 > 32,768) + 1 small game emitter (1,000).
    let mut big = Vec::new();
    for _ in 0..5 {
        let ent = e
            .world_mut()
            .spawn((Transform::default(), ParticleEmitter2D { max_particles: 8_192, lifetime: Vec2::splat(5.0), ..white_emitter() }));
        big.push(ent);
    }
    let small = e
        .world_mut()
        .spawn((Transform::default(), ParticleEmitter2D { max_particles: 1_000, lifetime: Vec2::splat(5.0), ..white_emitter() }));
    {
        let p = e.resources_mut().get_mut::<Particles2D>().unwrap();
        for &ent in &big {
            p.burst(ent, 8_192);
        }
        p.burst(small, 1_000);
    }
    e.run_frames(2, DT);
    let p = e.resources().get::<Particles2D>().unwrap();
    let total = p.total_live();
    let small_live = p.count(small);
    let big_live = p.count(big[0]);
    assert!(total <= MAX_PARTICLES_TOTAL, "total {total} > {MAX_PARTICLES_TOTAL}");
    assert_eq!(small_live, 1_000, "the small emitter keeps its full count");
    assert_eq!(big_live, (MAX_PARTICLES_TOTAL - 1_000) / 5);
}

#[test]
fn clear_starts_again_from_the_emitters_seed() {
    let mut e = headless((200, 100));
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let em = e
        .world_mut()
        .spawn((Transform::default(), ParticleEmitter2D { seed: 77, spread: 3.0, lifetime: Vec2::splat(5.0), ..white_emitter() }));
    e.run_frames(1, DT); // the first frame has no time step
    let mut shoot = || {
        let p = e.resources_mut().get_mut::<Particles2D>().unwrap();
        p.clear(em);
        p.burst(em, 8);
        e.run_frames(3, DT);
        e.render_frame().d2.quads.quads.clone()
    };
    let first = shoot();
    assert_eq!(first.len(), 8);
    assert_eq!(first, shoot());
}

#[test]
fn camera_culling_checks_main_and_secondary_windows_and_pushes_nothing_without_cameras() {
    // 1. No camera -> push nothing.
    let mut e = headless((200, 100));
    let em = e.world_mut().spawn((
        Transform::default(),
        ParticleEmitter2D {
            lifetime: Vec2::splat(5.0),
            speed: Vec2::ZERO,
            size: Vec2::splat(10.0),
            color_start: [1.0; 4],
            color_end: [1.0; 4],
            ..Default::default()
        },
    ));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(em, 1);
    e.run_frames(2, DT);
    assert_eq!(e.resources().get::<Particles2D>().unwrap().count(em), 1);
    assert!(e.render_frame().d2.quads.is_empty());

    // 2. Main camera sees origin; far emitter is culled; secondary window camera reveals far emitter.
    e.world_mut().spawn((Camera::new_2d(), Transform::default()));
    let far = e.world_mut().spawn((
        Transform::from_position(Vec2::new(500.0, 0.0)),
        ParticleEmitter2D {
            lifetime: Vec2::splat(5.0),
            speed: Vec2::ZERO,
            size: Vec2::splat(10.0),
            color_start: [1.0; 4],
            color_end: [1.0; 4],
            ..Default::default()
        },
    ));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(far, 1);
    e.run_frames(2, DT);
    assert_eq!(e.render_frame().d2.quads.quads.len(), 1, "only origin particle visible");

    // Directly test fill_cameras + extract_into with a secondary window camera covering x=500.
    let mut frame = e.render_frame().clone();
    let mut sec = frame.d2.camera.clone().unwrap();
    sec.position = Vec2::new(500.0, 0.0);
    sec.target = 1;
    let mut wf = WindowFrame { window: 1, ..Default::default() };
    wf.d2.camera = Some(sec);
    frame.windows.push(wf);
    let mut quads = efeengine_core::render::Quads2D::default();
    let mut particles = e.resources_mut().remove::<Particles2D>().unwrap();
    particles.fill_cameras(&frame);
    particles.extract_into(e.world(), &mut quads);
    assert_eq!(quads.len(), 2, "both main and secondary camera particles should be pushed");
    e.resources_mut().insert(particles);
}

#[test]
fn api_closed_refuses_plugin_without_panicking() {
    let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
    e.run_frames(1, DT);
    assert!(!e.api_open(), "API should close once frames start running");
    let Err(err) = e.add_plugin(Particles2DPlugin) else { panic!("expected PluginError::Closed") };
    assert!(matches!(err, PluginError::Closed(_)), "unexpected error: {err:?}");
    assert!(e.api_index().namespaces.iter().all(|n| n.name != "engine.particles2d"));
}

fn render_scene_frame() -> (efeengine_core::render::Frame2D, TextureChanges) {
    let size = (64, 64);
    let mut e = headless(size);
    e.world_mut().spawn((Camera::new_2d().clear_color([0.0, 0.0, 0.0, 1.0]), Transform::default()));
    // Blue background sprite on layer 0.
    e.world_mut()
        .spawn((Transform::default(), Sprite { color: [0.0, 0.0, 1.0, 1.0], layer: 0, ..Sprite::default() }.with_size(Vec2::splat(40.0))));
    // Additive green particle emitter on layer 0 (drawn after layer 0 sprite -> cyan!).
    let em = e.world_mut().spawn((
        Transform::default(),
        ParticleEmitter2D {
            layer: 0,
            lifetime: Vec2::splat(5.0),
            speed: Vec2::ZERO,
            size: Vec2::splat(20.0),
            spin: Vec2::ZERO,
            color_start: [0.0, 1.0, 0.0, 1.0],
            color_end: [0.0, 1.0, 0.0, 1.0],
            additive: 1,
            local_space: 0,
            paused: 0,
            seed: 1,
            ..ParticleEmitter2D::default()
        },
    ));
    e.resources_mut().get_mut::<Particles2D>().unwrap().burst(em, 1);
    e.run_frames(2, DT);
    let f = e.render_frame().clone();
    assert_eq!(f.d2.quads.quads.len(), 1);
    assert_eq!(f.d2.quads.batches[0].style.blend, Blend::Add);
    (f.d2, f.textures)
}

#[test]
fn pixels_render_in_sdl_with_additive_blend() {
    let (frame, changes) = render_scene_frame();
    let mut d = SdlDraw2D::offscreen((64, 64)).expect("SDL software renderer");
    d.sync(&changes);
    SdlSpriteRenderer::new().render(&mut d, &frame);
    let px = d.read_rgba8().expect("rgba8");
    let at = |x: usize, y: usize| &px[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let center = at(32, 32);
    let blue_only = at(16, 32);
    assert!(center[1] > 200 && center[2] > 200 && center[0] < 40, "expected cyan additive center, got {center:?}");
    assert!(blue_only[2] > 200 && blue_only[1] < 40, "expected blue sprite border, got {blue_only:?}");
}

#[test]
#[ignore = "needs a GPU (wgpu adapter)"]
fn pixels_render_in_wgpu_with_additive_blend() {
    let (frame, changes) = render_scene_frame();
    let mut off = OffscreenGpu::new((64, 64)).expect("wgpu adapter");
    let mut r = SpriteRenderer::new();
    off.render_2d(&mut r, &frame, &changes);
    let px = off.read_rgba8();
    let at = |x: usize, y: usize| &px[(y * 64 + x) * 4..(y * 64 + x) * 4 + 4];
    let center = at(32, 32);
    let blue_only = at(16, 32);
    assert!(center[1] > 200 && center[2] > 200 && center[0] < 40, "expected cyan additive center, got {center:?}");
    assert!(blue_only[2] > 200 && blue_only[1] < 40, "expected blue sprite border, got {blue_only:?}");
}
