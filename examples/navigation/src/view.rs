//! Reference floor/platform visuals, cameras, click/keyboard controls and `draw2d`/`draw3d`
//! debug line emission (never modifying `DebugLines3D::on_top`).

use efeengine_core::input::{KeyCode, MouseButton};
use efeengine_core::math::{Mat4, Quat, Vec2, Vec3, vec2, vec3};
use efeengine_core::prelude::*;
use efeengine_core::render::{DebugDraw2D, RenderFrame};
use efeengine_navigation::{AgentProfile, NavDebugOptions, NavPoint, Navigation, emit_debug_2d, emit_debug_3d};
use efeengine_render3d::contract::{Geometry, MaterialAsset, ModelAsset, ModelNode, ModelPart, Sphere};
use efeengine_render3d::{Assets3D, DebugLines3D, DirectionalLight, fixtures};

use crate::building3d::{self, Part, Shape};
use crate::maps::{ASSAULT_WAYPOINTS, DUST2_WAYPOINTS, DemoScene};
use crate::state::{DemoState, cycle_budget, point_2d, ray_hit_ground};

/// Tags reference visual entities belonging to one [`DemoScene`].
#[derive(Clone, Copy)]
struct SceneVis(DemoScene);

struct Cameras {
    cam_3d: Entity,
    cam_2d: Entity,
}

fn mat_pbr(color: [f32; 3], roughness: f32) -> MaterialAsset {
    MaterialAsset { base_color: [color[0], color[1], color[2], 1.0], metallic: 0.0, roughness, ..MaterialAsset::default() }
}

fn scaled_cube(hx: f32, hy: f32, hz: f32) -> Geometry {
    let mut g = fixtures::cube();
    for v in &mut g.vertices {
        v.position = [v.position[0] * hx * 2.0, v.position[1] * hy * 2.0, v.position[2] * hz * 2.0];
    }
    g.bounds = Sphere::of(&g.vertices);
    g
}

fn add_box(assets: &mut Assets3D, hx: f32, hy: f32, hz: f32, color: [f32; 3]) -> MeshHandle {
    add_geometry(assets, scaled_cube(hx, hy, hz), color)
}

fn add_geometry(assets: &mut Assets3D, geometry: Geometry, color: [f32; 3]) -> MeshHandle {
    let model = ModelAsset {
        geometries: vec![geometry],
        nodes: vec![ModelNode { parent: None, local: Mat4::IDENTITY.to_cols_array_2d() }],
        parts: vec![ModelPart { node: 0, geometry: 0, material: 0 }],
        materials: vec![mat_pbr(color, 0.85)],
        ..ModelAsset::default()
    };
    assets.add_model(model).expect("valid reference box")
}

/// A [`building3d::wedge`] mesh: a box whose top falls to its bottom towards `+Z`.
fn add_wedge(assets: &mut Assets3D, hx: f32, hy: f32, hz: f32, color: [f32; 3]) -> MeshHandle {
    let mut g = scaled_cube(hx, hy, hz);
    let slope = vec3(0.0, hz, hy).normalize().to_array();
    for v in &mut g.vertices {
        if v.normal[1] > 0.5 {
            v.normal = slope;
        }
        if v.position[1] > 0.0 && v.position[2] > 0.0 {
            v.position[1] = -hy;
        }
    }
    g.bounds = Sphere::of(&g.vertices);
    add_geometry(assets, g, color)
}

fn spawn_box_3d(world: &mut World, scene: DemoScene, mesh: MeshHandle, pos: Vec3) {
    world.spawn((SceneVis(scene), mesh, Transform3D::from_position(pos), Visibility { visible: 0 }));
}

fn spawn_sprite_2d(world: &mut World, scene: DemoScene, pos: Vec2, size: Vec2, color: [f32; 4], layer: i32) {
    world.spawn((
        SceneVis(scene),
        Transform::from_position(pos),
        Sprite { color, layer, ..Sprite::default().with_size(size) },
        Visibility { visible: 0 },
    ));
}

fn camera_pose_3d(scene: DemoScene) -> (Vec3, Quat) {
    let (eye, target) = match scene {
        DemoScene::Ground3DRoom => (vec3(2.5, 22.0, 26.0), vec3(2.0, 0.0, 0.0)),
        DemoScene::Ground3DDust2 => (vec3(1.0, 62.0, 64.0), vec3(1.0, 0.0, 2.0)),
        DemoScene::Ground3DAssault => (vec3(0.0, 52.0, 54.0), vec3(0.0, 1.0, 2.0)),
        DemoScene::Ground3DBuilding => (vec3(1.5, 15.0, 15.5), vec3(-1.6, 0.4, 0.4)),
        _ => (vec3(2.5, 22.0, 26.0), vec3(2.0, 0.0, 0.0)),
    };
    let forward = (target - eye).normalize();
    let right = forward.cross(Vec3::Y).normalize();
    let up = right.cross(forward);
    let rot = Quat::from_mat3(&efeengine_core::math::Mat3::from_cols(right, up, -forward));
    (eye, rot)
}

fn camera_2d_params(scene: DemoScene) -> (Vec2, f32) {
    match scene {
        // Right of the HUD panel at the default window size.
        DemoScene::TopDown2DRoom => (vec2(-6.4, 0.0), 21.0),
        DemoScene::Platform2DArena => (vec2(1.5, 0.5), 28.0),
        DemoScene::TopDown2DColliders => (Vec2::ZERO, 24.0),
        DemoScene::Platform2DGenerated | DemoScene::Platform2DAgent => (vec2(0.0, -2.3), 36.0),
        _ => (vec2(0.0, 0.0), 24.0),
    }
}

/// Reference meshes of the building. The upper floor and the bridge are only drawn as edges, so
/// that the floor below them stays visible.
fn building_meshes(assets: &mut Assets3D) -> Vec<(MeshHandle, Vec3)> {
    let mut meshes = Vec::new();
    for solid in building3d::solids() {
        let color = match solid.part {
            Part::UpperFloor | Part::Bridge => continue,
            Part::Ground => [0.10, 0.13, 0.19],
            Part::Stairs | Part::Ramp => [0.17, 0.20, 0.28],
            Part::Wall | Part::InnerWall => [0.20, 0.15, 0.17],
            Part::Beam => [0.28, 0.17, 0.10],
        };
        let half = (solid.max - solid.min) * 0.5;
        let add = match solid.shape {
            Shape::Box => add_box,
            Shape::Wedge => add_wedge,
        };
        meshes.push((add(assets, half.x, half.y, half.z, color), solid.min + half));
    }
    meshes
}

pub fn install(engine: &mut Engine) {
    // 3D reference meshes (dark slate so bright debug lines stay unmistakable).
    let (room_slab, pillar, mud_3d, alcove_3d, map_floor_d2, map_floor_as, wp_pad) = {
        let assets = engine.resources_mut().get_mut::<Assets3D>().expect("Assets3D");
        (
            add_box(assets, 12.0, 0.15, 12.0, [0.11, 0.14, 0.20]),
            add_box(assets, 3.0, 1.2, 3.0, [0.24, 0.15, 0.16]),
            add_box(assets, 4.5, 0.16, 3.0, [0.26, 0.19, 0.10]),
            add_box(assets, 2.0, 0.75, 4.0, [0.14, 0.18, 0.26]),
            add_box(assets, 34.0, 0.15, 36.0, [0.09, 0.11, 0.16]),
            add_box(assets, 30.0, 0.15, 26.0, [0.09, 0.11, 0.16]),
            add_box(assets, 0.35, 0.12, 0.35, [0.20, 0.26, 0.36]),
        )
    };

    let building = building_meshes(engine.resources_mut().get_mut::<Assets3D>().expect("Assets3D"));

    let initial_scene = engine.resources().get::<DemoState>().map_or(DemoScene::Ground3DRoom, |s| s.scene);
    let (eye, rot) = camera_pose_3d(initial_scene);
    let (cam2_pos, cam2_zoom) = camera_2d_params(initial_scene);

    let world = engine.world_mut();
    let mut cam3_tr = Transform3D::from_position(eye);
    cam3_tr.set_rotation(rot);
    let cam_3d = world.spawn((
        Camera {
            active: u32::from(initial_scene.mode().is_3d()),
            clear_color: [0.05, 0.07, 0.11, 1.0],
            far: 300.0,
            ..Camera::perspective_3d()
        },
        cam3_tr,
    ));
    let cam_2d = world.spawn((
        Camera {
            active: u32::from(initial_scene.mode().is_2d()),
            zoom: cam2_zoom,
            clear_color: [0.05, 0.07, 0.11, 1.0],
            ..Camera::new_2d()
        },
        Transform::from_position(cam2_pos),
    ));

    let mut sun_tr = Transform3D::default();
    sun_tr.set_rotation(Quat::from_rotation_y(-0.5) * Quat::from_rotation_x(-1.0));
    world.spawn((DirectionalLight { intensity: 2.2, ..DirectionalLight::default() }, sun_tr));

    // Ground3D room slabs.
    spawn_box_3d(world, DemoScene::Ground3DRoom, room_slab, vec3(0.0, -0.15, 0.0));
    spawn_box_3d(world, DemoScene::Ground3DRoom, pillar, vec3(0.0, 1.2, 0.0));
    spawn_box_3d(world, DemoScene::Ground3DRoom, mud_3d, vec3(7.5, -0.14, 0.0));
    spawn_box_3d(world, DemoScene::Ground3DRoom, alcove_3d, vec3(15.0, 0.75, 0.0));

    // Waypoint ground slabs + subtle pads under every node.
    spawn_box_3d(world, DemoScene::Ground3DDust2, map_floor_d2, vec3(1.0, -0.18, 2.0));
    for wp in DUST2_WAYPOINTS {
        spawn_box_3d(world, DemoScene::Ground3DDust2, wp_pad, vec3(wp[0], wp[1] - 0.12, wp[2]));
    }
    spawn_box_3d(world, DemoScene::Ground3DAssault, map_floor_as, vec3(0.0, -0.18, 2.0));
    for wp in ASSAULT_WAYPOINTS {
        spawn_box_3d(world, DemoScene::Ground3DAssault, wp_pad, vec3(wp[0], wp[1] - 0.12, wp[2]));
    }

    for (mesh, position) in building {
        spawn_box_3d(world, DemoScene::Ground3DBuilding, mesh, position);
    }

    // TopDown2D room floor, central obstacle hole, mud patch and annex room.
    spawn_sprite_2d(world, DemoScene::TopDown2DColliders, Vec2::ZERO, Vec2::splat(20.0), [0.10, 0.14, 0.20, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::TopDown2DRoom, vec2(0.0, 0.0), vec2(20.0, 20.0), [0.10, 0.14, 0.20, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::TopDown2DRoom, vec2(6.0, 0.0), vec2(8.0, 4.0), [0.24, 0.17, 0.09, 1.0], 1);
    spawn_sprite_2d(world, DemoScene::TopDown2DColliders, Vec2::ZERO, Vec2::splat(20.0), [0.10, 0.14, 0.20, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::TopDown2DRoom, vec2(0.0, 0.0), vec2(4.0, 4.0), [0.28, 0.14, 0.15, 1.0], 2);
    spawn_sprite_2d(world, DemoScene::TopDown2DRoom, vec2(13.5, 0.0), vec2(4.0, 8.0), [0.12, 0.17, 0.24, 1.0], 0);

    // Platform2D reference bars under the walking intervals.
    spawn_sprite_2d(world, DemoScene::Platform2DArena, vec2(-2.0, -4.35), vec2(24.0, 0.7), [0.14, 0.18, 0.26, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::Platform2DArena, vec2(-9.0, -0.25), vec2(8.0, 0.5), [0.16, 0.22, 0.30, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::Platform2DArena, vec2(5.5, -0.22), vec2(9.0, 0.44), [0.25, 0.19, 0.10, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::Platform2DArena, vec2(-0.5, 3.75), vec2(9.0, 0.5), [0.16, 0.22, 0.30, 1.0], 0);
    spawn_sprite_2d(world, DemoScene::Platform2DArena, vec2(14.5, -1.3), vec2(5.0, 0.6), [0.16, 0.22, 0.30, 1.0], 0);
    for blk in crate::platformer_gen::demo_blocks() {
        world.spawn((
            SceneVis(DemoScene::Platform2DGenerated),
            Sprite { color: blk.color, layer: if blk.one_way { 1 } else { 0 }, ..Sprite::default().with_size(blk.size) },
            Transform { position: blk.center, rotation: blk.rotation, ..Transform::default() },
            Visibility { visible: 0 },
        ));
    }
    // Ladder visual rail on generated platformer.
    spawn_sprite_2d(world, DemoScene::Platform2DGenerated, vec2(-5.4, -2.45), vec2(0.32, 3.1), [0.22, 0.52, 0.60, 0.85], 2);

    engine.insert_resource(Cameras { cam_3d, cam_2d });

    if let Ok(sim) = crate::platformer_gen::build() {
        engine.insert_resource(LivePlatformerAgent::new(sim));
    }
    engine.add_system(Stage::Update, handle_input).order(order::INPUT + 50).name("nav_demo_input");
    engine.add_system(Stage::FixedUpdate, step_platformer_agent).name("nav_demo_platformer_agent");
    engine.add_system(Stage::PostUpdate, sync_view_and_debug_draw).name("nav_demo_debug_draw");
}

fn handle_input(cx: &mut Ctx<'_>) {
    let shift = cx.input.pressed(KeyCode::LShift) || cx.input.pressed(KeyCode::RShift);
    let mut new_scene: Option<DemoScene> = None;
    let mut toggle_layers: Vec<usize> = Vec::new();
    let mut reset_layers = false;
    let mut do_preset = false;
    let mut do_burst = false;
    let mut do_budget = false;
    let mut do_toggle_source = false;
    let mut do_toggle_obstacle = false;
    let mut do_toggle_door = false;

    for (key, scene) in [
        (KeyCode::Key1, DemoScene::Ground3DRoom),
        (KeyCode::Key2, DemoScene::Ground3DDust2),
        (KeyCode::Key3, DemoScene::Ground3DAssault),
        (KeyCode::Key4, DemoScene::TopDown2DRoom),
        (KeyCode::Key5, DemoScene::Platform2DArena),
        (KeyCode::Key6, DemoScene::TopDown2DColliders),
        (KeyCode::Key7, DemoScene::Platform2DGenerated),
        (KeyCode::Key8, DemoScene::Platform2DAgent),
        (KeyCode::Key9, DemoScene::Ground3DBuilding),
    ] {
        if cx.input.just_pressed(key) {
            new_scene = Some(scene);
        }
    }
    if cx.input.just_pressed(KeyCode::Tab) {
        new_scene = cx.resources.get::<DemoState>().map(|s| s.scene.next());
    }
    for (idx, fkey) in
        [KeyCode::F1, KeyCode::F2, KeyCode::F3, KeyCode::F4, KeyCode::F5, KeyCode::F6, KeyCode::F7, KeyCode::F8].into_iter().enumerate()
    {
        if cx.input.just_pressed(fkey) {
            toggle_layers.push(idx);
        }
    }
    if cx.input.just_pressed(KeyCode::F9) {
        reset_layers = true;
    }
    if cx.input.just_pressed(KeyCode::G) {
        do_preset = true;
    }
    if cx.input.just_pressed(KeyCode::Space) {
        do_burst = true;
    }
    if cx.input.just_pressed(KeyCode::B) {
        do_budget = true;
    }
    if cx.input.just_pressed(KeyCode::M) {
        do_toggle_source = true;
    }
    if cx.input.just_pressed(KeyCode::O) {
        do_toggle_obstacle = true;
    }
    if cx.input.just_pressed(KeyCode::E) {
        do_toggle_door = true;
    }

    let mut nudge = Vec2::ZERO;
    if cx.input.just_pressed(KeyCode::Left) || cx.input.just_pressed(KeyCode::A) {
        nudge.x -= 1.0;
    }
    if cx.input.just_pressed(KeyCode::Right) || cx.input.just_pressed(KeyCode::D) {
        nudge.x += 1.0;
    }
    if cx.input.just_pressed(KeyCode::Up) || cx.input.just_pressed(KeyCode::W) {
        nudge.y += 1.0;
    }
    if cx.input.just_pressed(KeyCode::Down) || cx.input.just_pressed(KeyCode::S) {
        nudge.y -= 1.0;
    }

    // Mouse picking against the active camera from the previous extracted frame.
    let left_click = cx.input.mouse_just_pressed(MouseButton::Left);
    let right_click = cx.input.mouse_just_pressed(MouseButton::Right);
    let click_target = if left_click || right_click {
        let set_start = right_click || (left_click && shift);
        (|| {
            let scene = cx.resources.get::<DemoState>()?.scene;
            let (mx, my) = cx.input.mouse_pos()?;
            let frame = cx.resources.get::<RenderFrame>()?;
            if scene.mode().is_2d() {
                let cam = frame.d2.camera.as_ref()?;
                let w = cam.screen_to_world_2d(vec2(mx, my))?;
                Some((set_start, point_2d(w)))
            } else {
                let cam = frame.d3.camera.as_ref()?;
                let ray = cam.screen_ray(vec2(mx, my))?;
                let hit = if scene == DemoScene::Ground3DBuilding {
                    building3d::pick(ray.origin, ray.direction)?
                } else {
                    ray_hit_ground(ray.origin, ray.direction, 0.0)?
                };
                Some((set_start, NavPoint::Three(hit)))
            }
        })()
    } else {
        None
    };

    if do_budget {
        cycle_budget(cx);
    }
    if do_toggle_obstacle {
        crate::agent_demo::toggle_demo_obstacle(cx);
    }
    if do_toggle_door {
        crate::agent_demo::toggle_topdown_door(cx);
    }

    let Some(mut state) = cx.resources.remove::<DemoState>() else { return };
    if let Some(nav) = cx.resources.get_mut::<Navigation>() {
        if let Some(scene) = new_scene {
            state.switch_scene(nav, scene);
        }
        for idx in toggle_layers {
            state.toggle_layer_group(idx);
        }
        if reset_layers {
            state.reset_layers();
        }
        if do_preset {
            state.next_preset(nav);
        }
        if do_burst {
            state.submit_burst(nav, 8);
        }
        if do_toggle_source {
            state.toggle_topdown_source(nav);
        }
        if nudge != Vec2::ZERO {
            let step = match state.scene {
                DemoScene::Ground3DDust2 | DemoScene::Ground3DAssault => 5.0,
                _ => 1.5,
            };
            state.nudge_endpoint(nav, shift, nudge.x * step, nudge.y * step);
        }
        if let Some((is_start, pt)) = click_target {
            state.set_endpoint(nav, is_start, pt);
        }
    }
    cx.resources.insert(state);
}

fn sync_view_and_debug_draw(cx: &mut Ctx<'_>) {
    let Some(scene) = cx.resources.get::<DemoState>().map(|s| s.scene) else { return };

    // Activate matching camera and update its framing for the active scene.
    if let Some(cams) = cx.resources.get::<Cameras>().map(|c| (c.cam_3d, c.cam_2d)) {
        if let Ok(mut c3) = cx.world.get::<&mut Camera>(cams.0) {
            c3.active = u32::from(scene.mode().is_3d());
        }
        if scene.mode().is_3d() {
            let (eye, rot) = camera_pose_3d(scene);
            if let Ok(mut tr) = cx.world.get::<&mut Transform3D>(cams.0) {
                tr.position = eye.to_array();
                tr.set_rotation(rot);
            }
        }
        if let Ok(mut c2) = cx.world.get::<&mut Camera>(cams.1) {
            c2.active = u32::from(scene.mode().is_2d());
            if scene.mode().is_2d() {
                c2.zoom = camera_2d_params(scene).1;
            }
        }
        if scene.mode().is_2d()
            && let Ok(mut tr) = cx.world.get::<&mut Transform>(cams.1)
        {
            tr.position = camera_2d_params(scene).0;
        }
    }

    // Show only the reference meshes/sprites of the active scene.
    for (sv, vis) in cx.world.query_mut::<(&SceneVis, &mut Visibility)>() {
        vis.visible = u32::from(sv.0 == scene || (scene == DemoScene::Platform2DAgent && sv.0 == DemoScene::Platform2DGenerated));
    }

    let (map, layers, req, start, goal) = match cx.resources.get::<DemoState>() {
        Some(s) => (s.active_map(), s.layers, s.active_request, s.start, s.goal),
        None => return,
    };

    let walker = cx.resources.get::<crate::building_agent::BuildingAgent>().map(|a| a.feet);
    let marker_radius = match scene {
        DemoScene::Ground3DDust2 | DemoScene::Ground3DAssault => 1.0,
        DemoScene::Ground3DBuilding => 0.3,
        _ => 0.45,
    };
    let mut opts = if scene.mode().is_3d() {
        NavDebugOptions::for_3d().with_surface_offset(0.10).with_marker_radius(marker_radius)
    } else {
        NavDebugOptions::default().with_marker_radius(marker_radius)
    };
    opts.layers = layers;
    opts.request = req;

    let stats = if scene.mode().is_3d() {
        let mut st = Default::default();
        if let Some(nav) = cx.resources.remove::<Navigation>() {
            if let Some(lines) = cx.resources.get_mut::<DebugLines3D>() {
                // Do NOT change `lines.on_top`: leave depth-testing policy to the game.
                if let Ok(s) = emit_debug_3d(&nav, map, &opts, lines) {
                    st = s;
                }
                if scene == DemoScene::Ground3DBuilding {
                    draw_building_edges(lines);
                    if let Some(feet) = walker {
                        draw_agent_capsule(lines, feet);
                    }
                }
                draw_diamond_3d(lines, start, marker_radius * 1.15, [0.10, 1.0, 0.30, 1.0]);
                draw_diamond_3d(lines, goal, marker_radius * 1.15, [1.0, 0.22, 0.14, 1.0]);
            }
            cx.resources.insert(nav);
        }
        st
    } else {
        let mut st = Default::default();
        let agent_marker = if scene == DemoScene::Platform2DGenerated {
            cx.resources.get::<LivePlatformerAgent>().map(|ag| (ag.playback.pos, (ag.sim.ctrl.radius + ag.sim.ctrl.half_height) * 0.85))
        } else {
            None
        };
        let topdown_obs = scene == DemoScene::TopDown2DRoom && cx.resources.get::<DemoState>().is_some_and(|s| s.demo_obstacle.is_some());
        let colliders_obs =
            scene == DemoScene::TopDown2DColliders && cx.resources.get::<DemoState>().is_some_and(|s| s.demo_obstacle.is_some());
        let topdown_door_open = cx.resources.get::<DemoState>().is_none_or(|s| s.topdown_door_open);
        let head_screen = if scene == DemoScene::Platform2DAgent {
            let head_w = cx.resources.get::<crate::agent_demo::EcsPlatformerDemo>().map(|d| d.head_world_pos());
            head_w.and_then(|hw| {
                cx.resources.get::<RenderFrame>().and_then(|f| f.d2.camera.as_ref().and_then(|cam| cam.world_to_screen_2d(hw)))
            })
        } else {
            None
        };
        if let Some(d) = cx.resources.get_mut::<crate::agent_demo::EcsPlatformerDemo>() {
            d.screen_pos = head_screen;
        }
        if let Some(nav) = cx.resources.remove::<Navigation>() {
            let ecs_agent =
                if scene == DemoScene::Platform2DAgent { cx.resources.remove::<crate::agent_demo::EcsPlatformerDemo>() } else { None };
            if let Some(dd) = cx.resources.get_mut::<DebugDraw2D>() {
                dd.set_width(2.0);
                if let Ok(s) = emit_debug_2d(&nav, map, &opts, dd) {
                    st = s;
                }
                draw_diamond_2d(dd, start, marker_radius * 1.1, [0.25, 1.0, 0.42, 1.0]);
                draw_diamond_2d(dd, goal, marker_radius * 1.1, [1.0, 0.38, 0.26, 1.0]);
                if let Some((c, rad)) = agent_marker {
                    draw_diamond_2d(dd, NavPoint::Two(c), rad, [0.95, 0.92, 0.25, 1.0]);
                }
                if let Some(d) = ecs_agent.as_ref() {
                    d.draw_overlay(dd);
                }
                if topdown_obs {
                    crate::agent_demo::draw_box_2d(
                        dd,
                        crate::agent_demo::TOPDOWN_OBSTACLE_CENTER,
                        crate::agent_demo::TOPDOWN_OBSTACLE_HALF,
                        [1.0, 0.25, 0.2, 1.0],
                    );
                }
                if colliders_obs {
                    crate::agent_demo::draw_box_2d(
                        dd,
                        crate::agent_demo::COLLIDERS_OBSTACLE_CENTER,
                        crate::agent_demo::COLLIDERS_OBSTACLE_HALF,
                        [1.0, 0.55, 0.15, 1.0],
                    );
                }
                if scene == DemoScene::TopDown2DRoom {
                    let door_color = if topdown_door_open { [0.2, 1.0, 0.45, 1.0] } else { [1.0, 0.18, 0.18, 1.0] };
                    dd.line(vec2(10.75, -1.2), vec2(10.75, 1.2), door_color);
                }
            }
            if let Some(d) = ecs_agent {
                cx.resources.insert(d);
            }
            cx.resources.insert(nav);
        }
        st
    };

    if let Some(state) = cx.resources.get_mut::<DemoState>() {
        state.debug_stats = stats;
    }
}

/// Edges of the building's solids in a muted colour.
fn draw_building_edges(lines: &mut DebugLines3D) {
    for solid in building3d::solids() {
        for [a, b] in solid.edges() {
            lines.line(a, b, [0.20, 0.24, 0.34, 1.0]);
        }
    }
}

/// Wire capsule of the agent's size, standing on `feet`.
fn draw_agent_capsule(lines: &mut DebugLines3D, feet: Vec3) {
    const SEGMENTS: usize = 12;
    let profile = AgentProfile::ground_default();
    let (r, color) = (profile.radius, [0.10, 1.0, 0.30, 1.0]);
    let (low, high) = (feet + Vec3::Y * r, feet + Vec3::Y * (profile.height - r));
    for i in 0..SEGMENTS {
        let angle = |i: usize| i as f32 / SEGMENTS as f32 * std::f32::consts::TAU;
        let side = |i: usize| vec3(angle(i).cos(), 0.0, angle(i).sin()) * r;
        lines.line(low + side(i), low + side(i + 1), color);
        lines.line(high + side(i), high + side(i + 1), color);
        if i % (SEGMENTS / 4) == 0 {
            lines.line(low + side(i), high + side(i), color);
        }
        // Two half circles over and under the cylinder.
        for (center, up) in [(low, -r), (high, r)] {
            for across in [Vec3::X, Vec3::Z] {
                let at = |i: usize| center + across * (angle(i).cos() * r) + Vec3::Y * (angle(i).sin() * up);
                if i < SEGMENTS / 2 {
                    lines.line(at(i), at(i + 1), color);
                }
            }
        }
    }
}

fn draw_diamond_3d(lines: &mut DebugLines3D, point: NavPoint, r: f32, color: [f32; 4]) {
    let Some(v) = point.as_three() else { return };
    let c = v + vec3(0.0, 0.22, 0.0);
    let n = c + vec3(0.0, 0.0, -r);
    let e = c + vec3(r, 0.0, 0.0);
    let s = c + vec3(0.0, 0.0, r);
    let w = c + vec3(-r, 0.0, 0.0);
    let top = c + vec3(0.0, r * 1.2, 0.0);
    for (a, b) in [(n, e), (e, s), (s, w), (w, n), (n, top), (e, top), (s, top), (w, top)] {
        lines.line(a, b, color);
    }
}

fn draw_diamond_2d(dd: &mut DebugDraw2D, point: NavPoint, r: f32, color: [f32; 4]) {
    let Some(c) = point.as_two() else { return };
    let n = c + vec2(0.0, r);
    let e = c + vec2(r, 0.0);
    let s = c + vec2(0.0, -r);
    let w = c + vec2(-r, 0.0);
    dd.line(n, e, color).line(e, s, color).line(s, w, color).line(w, n, color);
}

struct LivePlatformerAgent {
    sim: crate::platformer_gen::GeneratedPlatformer,
    playback: crate::platformer_gen::AgentPlayback,
    path: efeengine_navigation::NavPath,
    preset: usize,
    wait_ticks: u32,
}

impl LivePlatformerAgent {
    fn new(sim: crate::platformer_gen::GeneratedPlatformer) -> Self {
        let mut s = Self {
            playback: crate::platformer_gen::AgentPlayback::new(vec2(-3.0, -4.0), &sim.ctrl),
            path: efeengine_navigation::NavPath::with_capacity(64, 64, 16),
            sim,
            preset: 0,
            wait_ticks: 0,
        };
        s.load_preset(0);
        s
    }

    fn load_preset(&mut self, idx: usize) {
        use efeengine_navigation::{FilterId, MapId, NavExtent, NavFilter, NavSnapshot, PathQuery, SearchScratch, find_path_blocking};
        let presets = DemoScene::Platform2DGenerated.presets();
        let (start, goal) = presets[idx % presets.len()];
        self.preset = idx % presets.len();
        self.wait_ticks = 0;
        let snap = NavSnapshot::new(std::sync::Arc::new(self.sim.baked.mesh.clone()));
        let q = PathQuery::new(MapId::INVALID, start, goal, FilterId::INVALID, NavExtent::uniform(2.5));
        if let Ok(scratch) = SearchScratch::with_capacity(512, 256) {
            let _ = find_path_blocking(snap, q, NavFilter::all(), scratch, &mut self.path);
        }
        let s2 = start.as_two().unwrap_or(vec2(-3.0, -4.0));
        self.playback = crate::platformer_gen::AgentPlayback::new(s2, &self.sim.ctrl);
    }
}

fn step_platformer_agent(cx: &mut Ctx<'_>) {
    let active = cx.resources.get::<DemoState>().is_some_and(|s| s.scene == DemoScene::Platform2DGenerated);
    if !active {
        return;
    }
    if let Some(ag) = cx.resources.get_mut::<LivePlatformerAgent>() {
        if ag.playback.done {
            ag.wait_ticks = ag.wait_ticks.saturating_add(1);
            if ag.wait_ticks >= 45 {
                let next = ag.preset + 1;
                ag.load_preset(next);
            }
        } else {
            ag.playback.step(&ag.sim, &ag.path);
        }
    }
}
