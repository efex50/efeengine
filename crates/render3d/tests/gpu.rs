//! The forward renderer on real adapters, Vulkan and GL, with WebGL2 limits, drawing fabricated
//! prepared views and reading the pixels back. A backend without an adapter is skipped.
//! `EFE_RENDER3D_OUT=<dir>` keeps some of the images.
#![cfg(not(target_arch = "wasm32"))]

#[path = "gpu/bench.rs"]
mod bench;
#[path = "gpu/cpu.rs"]
mod cpu;
#[path = "gpu/harness.rs"]
mod harness;
#[path = "gpu/images.rs"]
mod images;
#[path = "gpu/resources.rs"]
mod resources;
#[path = "gpu/scene.rs"]
mod scene;
#[path = "gpu/shading.rs"]
mod shading;

macro_rules! gpu_tests {
    ($($module:ident :: $name:ident),+ $(,)?) => {$(
        mod $name {
            #[test]
            fn vulkan() {
                crate::harness::on("vulkan", stringify!($name), crate::$module::$name);
            }

            #[test]
            fn gl() {
                crate::harness::on("gl", stringify!($name), crate::$module::$name);
            }
        }
    )+};
}

gpu_tests!(
    images::unlit_swatches,
    images::crossing_triangles,
    images::uv_orientation,
    images::alpha_mask_edges,
    images::sprites_on_top,
    shading::normal_mapped_planes,
    shading::double_sided_faces,
    shading::spheres_under_lights,
    shading::metallic_roughness_grid,
    shading::range_cuts_off,
    resources::resizing,
    resources::two_windows,
    resources::errors_still_clear,
    resources::caches_follow_the_snapshot,
    resources::instances_grow,
    resources::device_recreation,
    resources::warm_frames_reuse_the_view,
);

mod ten_thousand_cubes {
    #[test]
    #[ignore = "a measurement: run it in release with --ignored --nocapture"]
    fn vulkan() {
        crate::harness::on("vulkan", "ten_thousand_cubes", crate::bench::ten_thousand_cubes);
    }

    #[test]
    #[ignore = "a measurement: run it in release with --ignored --nocapture"]
    fn gl() {
        crate::harness::on("gl", "ten_thousand_cubes", crate::bench::ten_thousand_cubes);
    }
}
