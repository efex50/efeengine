//! The viewer on a headless engine, and its content through preparation.

use std::sync::Arc;

use efeengine_core::glam::Mat4;
use efeengine_core::prelude::*;
use efeengine_core::render::{MeshInstance, RenderFrame};
use efeengine_render3d::contract::{AssetSnapshot, PublishedModel, Scene3DFrame};
use efeengine_render3d::{PrepareScratch, Sky, prepare_view};
use efeengine_ui::testing::UiTest;
use model_viewer::{Viewer, content, controls};

/// Without the importer: the turntable as a published model, seen by the viewer's own camera.
#[test]
fn the_default_view_holds_the_whole_turntable() {
    let mut ui = UiTest::new(model_viewer::install);
    ui.step(2);
    let frame = ui.engine.resources().get::<RenderFrame>().unwrap();
    let camera = frame.d3.camera.clone().expect("3D camera");
    let lights = frame.d3.data::<Scene3DFrame>().expect("payload").lights.clone();

    let mut assets = AssetSnapshot::default();
    assets.models.insert(1, Arc::new(PublishedModel::new(1, content::turntable())));
    let scene = Scene3DFrame { assets: Arc::new(assets), lights, ..Scene3DFrame::default() };
    let entity = camera.entity;
    let meshes = [MeshInstance { entity, mesh: MeshHandle { id: 1 }, world: Mat4::IDENTITY.to_cols_array_2d() }];
    let view = prepare_view(&camera, &meshes, &scene, &mut PrepareScratch::default()).unwrap();
    assert_eq!((view.stats.submitted_parts, view.stats.culled_parts, view.stats.degenerate_parts), (7, 0, 0));
    assert_eq!(view.stats.selected_lights, 2);
}

#[test]
fn the_buttons_pause_the_turntable_and_switch_the_lights() {
    let mut ui = UiTest::new(model_viewer::install);
    ui.step(3);
    let lights = |ui: &UiTest| {
        let frame = ui.engine.resources().get::<RenderFrame>().unwrap();
        frame.d3.data::<Scene3DFrame>().map(|s| s.lights.len())
    };
    assert_eq!(lights(&ui), Some(2));
    ui.click("lamp");
    ui.step(2);
    assert_eq!((lights(&ui), ui.text("lamp").as_str()), (Some(1), "Lamp: off"));
    ui.click("sun");
    ui.step(2);
    assert_eq!(lights(&ui), Some(0));

    let angle = |ui: &UiTest| {
        let now = ui.engine.time().elapsed();
        ui.resource::<Viewer>().angle(now)
    };
    ui.click("pause");
    ui.step(1);
    let stopped = angle(&ui);
    ui.step(30);
    assert!(stopped > 0.0);
    assert_eq!((angle(&ui), ui.text("pause").as_str()), (stopped, "Resume"));
    ui.click("pause");
    ui.step(30);
    assert!(angle(&ui) > stopped);
}

#[test]
fn the_buttons_switch_the_shadows_and_the_sky() {
    let mut ui = UiTest::new(model_viewer::install);
    ui.step(3);
    let drawn = |ui: &UiTest| {
        let frame = ui.engine.resources().get::<RenderFrame>().unwrap();
        let scene = frame.d3.data::<Scene3DFrame>().expect("payload");
        (scene.shadow_light.is_some(), matches!(scene.settings.sky, Sky::Cube { .. }), scene.non_casters.len())
    };
    // the lamp's marker casts nothing
    assert_eq!(drawn(&ui), (true, true, 1));
    ui.click("shadows");
    ui.step(2);
    assert_eq!((drawn(&ui), ui.text("shadows").as_str()), ((false, true, 1), "Shadows: off"));
    ui.click("sky");
    ui.step(2);
    assert_eq!((drawn(&ui), ui.text("sky").as_str()), ((false, false, 1), "Sky: off"));
    ui.click("shadows");
    ui.click("sky");
    ui.step(2);
    assert_eq!((drawn(&ui), ui.text("sky").as_str()), ((true, true, 1), "Sky: on"));
}

/// `assets/gem.glb` is `content::gem` written out. `MODEL_VIEWER_WRITE_ASSETS=1` writes it anew.
#[test]
fn the_committed_asset_is_the_gem() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(controls::FETCHED);
    let glb = efeengine_render3d::fixtures::write_glb(&content::gem());
    if std::env::var_os("MODEL_VIEWER_WRITE_ASSETS").is_some() {
        std::fs::write(&path, &glb).unwrap();
    }
    assert!(std::fs::read(&path).unwrap() == glb, "{} is stale", path.display());
}
