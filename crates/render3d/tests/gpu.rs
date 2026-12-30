//! The forward renderer on real adapters, Vulkan and GL, with WebGL2 limits, drawing fabricated
//! prepared views and reading the pixels back. A backend without an adapter is skipped.
//! `EFE_RENDER3D_OUT=<dir>` keeps some of the images.
#![cfg(not(target_arch = "wasm32"))]

#[path = "gpu/bench.rs"]
mod bench;
#[path = "gpu/cpu.rs"]
mod cpu;
#[cfg(feature = "shader-registry")]
#[path = "gpu/custom.rs"]
mod custom;
#[cfg(feature = "shader-registry")]
#[path = "gpu/custom_materials.rs"]
mod custom_materials;
#[path = "gpu/effects.rs"]
mod effects;
#[path = "gpu/harness.rs"]
mod harness;
#[cfg(feature = "pbr")]
#[path = "gpu/ibl.rs"]
mod ibl;
#[path = "gpu/images.rs"]
mod images;
#[path = "gpu/lines.rs"]
mod lines;
#[path = "gpu/matrix.rs"]
mod matrix;
#[path = "gpu/resources.rs"]
mod resources;
#[path = "gpu/rig.rs"]
mod rig;
#[path = "gpu/scene.rs"]
mod scene;
#[path = "gpu/shading.rs"]
mod shading;
#[path = "gpu/shadows.rs"]
mod shadows;
#[cfg(feature = "shadows")]
#[path = "gpu/shadows_retain.rs"]
mod shadows_retain;
#[path = "gpu/skin.rs"]
mod skin;
#[path = "common/skin.rs"]
mod skin_reference;
#[path = "gpu/sky.rs"]
mod sky;
#[path = "gpu/viewmodel.rs"]
mod viewmodel;
#[path = "gpu/viewmodel_fixes.rs"]
mod viewmodel_fixes;

macro_rules! gpu_tests {
    ($($(#[$meta:meta])* $module:ident :: $name:ident),+ $(,)?) => {$(
        $(#[$meta])*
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
    #[cfg(feature = "pbr")]
    shading::normal_mapped_planes,
    #[cfg(feature = "pbr")]
    shading::double_sided_faces,
    #[cfg(feature = "pbr")]
    shading::spheres_under_lights,
    #[cfg(feature = "pbr")]
    shading::metallic_roughness_grid,
    #[cfg(feature = "pbr")]
    shading::range_cuts_off,
    resources::resizing,
    resources::two_windows,
    resources::errors_still_clear,
    resources::caches_follow_the_snapshot,
    resources::instances_grow,
    resources::device_recreation,
    resources::warm_frames_reuse_the_view,
    #[cfg(feature = "shadows")]
    shadows::projected_shadows_follow_the_caster,
    #[cfg(feature = "shadows")]
    shadows::no_acne,
    #[cfg(feature = "shadows")]
    shadows::no_detached_shadows,
    #[cfg(feature = "shadows")]
    shadows::casters_behind_the_camera,
    #[cfg(feature = "shadows")]
    shadows::masked_and_double_sided_casters,
    #[cfg(feature = "shadows")]
    shadows::mirrored_and_opted_out_casters,
    #[cfg(feature = "shadows")]
    shadows::off_costs_nothing,
    #[cfg(feature = "shadows")]
    shadows::cascades_sharpen_near_shadows_without_seams,
    #[cfg(feature = "shadows")]
    shadows::pcf_radius_and_shadow_config_overrides,
    #[cfg(feature = "shadows")]
    shadows::point_light_shadows_cover_all_six_faces,
    #[cfg(feature = "shadows")]
    shadows::point_shadow_off_by_default_and_clears,
    #[cfg(all(feature = "shadows", feature = "pbr"))]
    shadows::point_shadow_blocks_normal_mapped_terminator_leak,
    #[cfg(feature = "shadows")]
    shadows_retain::disabling_one_shadow_kind_releases_its_atlas_without_other_casters,
    #[cfg(feature = "skinning")]
    skin::bent_arms_match_the_reference,
    #[cfg(feature = "skinning")]
    skin::a_long_chain_matches_the_reference,
    #[cfg(all(feature = "skinning", feature = "pbr"))]
    skin::normals_follow_uneven_joint_scales,
    #[cfg(all(feature = "skinning", feature = "shadows"))]
    skin::the_shadow_bends_with_the_arm,
    #[cfg(feature = "skinning")]
    skin::socketed_cube_follows_the_arm_tip,
    #[cfg(feature = "sky")]
    sky::six_faces,
    #[cfg(feature = "sky")]
    sky::behind_geometry,
    #[cfg(feature = "sky")]
    sky::cube_maps_are_cached,
    #[cfg(all(feature = "sky", feature = "pbr"))]
    sky::metals_reflect_the_sky,
    #[cfg(feature = "pbr")]
    ibl::environment_off_matches_legacy_and_allocates_nothing,
    #[cfg(feature = "pbr")]
    ibl::hemisphere_ibl_matches_cpu_reference,
    #[cfg(feature = "pbr")]
    ibl::cubemap_ibl_faces_and_rotation_match_cpu_reference,
    #[cfg(all(feature = "pbr", feature = "sky"))]
    ibl::from_sky_revision_free_missing_and_budget_fallback,
    #[cfg(feature = "shader-registry")]
    custom::custom_identity_effect,
    #[cfg(feature = "shader-registry")]
    custom::custom_uv_orientation,
    #[cfg(feature = "shader-registry")]
    custom::custom_depth_read,
    #[cfg(feature = "shader-registry")]
    custom::custom_one_and_three_effects_order,
    #[cfg(feature = "shader-registry")]
    custom::custom_params_no_new_pipelines,
    #[cfg(feature = "shader-registry")]
    custom::custom_resize,
    #[cfg(feature = "shader-registry")]
    custom::custom_two_windows,
    #[cfg(feature = "shader-registry")]
    custom::custom_budget_fallback,
    #[cfg(feature = "shader-registry")]
    custom::custom_loop_shader_requires_grant_and_draws,
    #[cfg(feature = "shader-registry")]
    custom_materials::custom_pipeline_failure_fallback,
    #[cfg(feature = "shader-registry")]
    custom_materials::custom_material_with_and_without_vertex,
    #[cfg(all(feature = "shader-registry", feature = "shadows"))]
    custom_materials::custom_mixed_with_shadows,
    #[cfg(feature = "shader-registry")]
    custom_materials::custom_removal_frees_targets,
    #[cfg(all(feature = "shader-registry", feature = "skinning"))]
    custom_materials::custom_skinned_fallback,
    #[cfg(feature = "shader-registry")]
    custom_materials::custom_untrusted_one_per_frame,
    #[cfg(feature = "shader-registry")]
    custom_materials::depth32float_unfilterable_float_read,
    effects::alpha_and_additive_blend_order_matches_cpu,
    #[cfg(feature = "shader-registry")]
    effects::custom_material_blend_modes,
    effects::billboards_face_rotated_cameras_and_two_windows,
    effects::particle_emitter_instanced_and_textured,
    effects::projected_box_decal_rules,
    effects::default_scene_allocates_no_effect_resources,
    viewmodel::viewmodel_inside_wall_fov_and_lighting_match_cpu,
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    viewmodel::viewmodel_shadows_and_environment,
    viewmodel::viewmodel_world_decals_and_transparents_stay_behind,
    viewmodel::viewmodel_billboard_blend_and_particles,
    #[cfg(feature = "skinning")]
    viewmodel::viewmodel_skinned_model_draws_over_wall,
    viewmodel::viewmodel_two_windows_and_resize,
    #[cfg(feature = "shader-registry")]
    viewmodel::viewmodel_post_effects_depth_and_custom_material,
    matrix::transparent_matrix,
    lines::debug_lines_depth_ontop_and_clear,
    #[cfg(feature = "shader-registry")]
    lines::debug_lines_run_before_post_effects,
    #[cfg(feature = "shadows")]
    shadows_retain::shadow_atlases_stay_allocated_across_casterless_view,
    #[cfg(feature = "shadows")]
    shadows_retain::retained_shadow_atlas_not_cleared_when_unused,
    effects::opaque_particles_draw_with_opaques_before_sky_and_decals_and_force_alpha_one,
    #[cfg(all(feature = "pbr", feature = "sky"))]
    ibl::step_hemisphere_and_gradient_sky_models_are_distinct,
    #[cfg(all(feature = "pbr", feature = "sky"))]
    ibl::budget_evicts_oldest_asset_before_active_cubemaps,
    #[cfg(all(feature = "pbr", feature = "sky"))]
    ibl::budget_swap_keeps_active_cubemaps_and_meshes,
    #[cfg(all(feature = "pbr", feature = "sky"))]
    ibl::two_windows_budget_does_not_thrash_cubemaps,
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    viewmodel_fixes::viewmodel_shadow_cascades_cover_near_and_wide_overrides,
    #[cfg(all(feature = "pbr", feature = "shadows"))]
    viewmodel_fixes::viewmodel_no_shadow_bind_group_retained_across_windows,
    viewmodel_fixes::viewmodel_resources_released_when_removed_and_stable_across_windows,
    viewmodel_fixes::viewmodel_skips_empty_pass_when_no_drawable_items,
    #[cfg(feature = "shader-registry")]
    viewmodel_fixes::custom_shared_material_two_formats_frame_one,
    #[cfg(feature = "pbr")]
    ibl::environment_replaces_flat_ambient_term,
    #[cfg(feature = "pbr")]
    ibl::residency_counts_prefiltered_cubemaps,
);

/// Measurements: in release with `--ignored --nocapture`.
macro_rules! benches {
    ($($name:ident),+) => {$(
        mod $name {
            #[test]
            #[ignore = "a measurement: run it in release with --ignored --nocapture"]
            fn vulkan() {
                crate::harness::on("vulkan", stringify!($name), crate::bench::$name);
            }

            #[test]
            #[ignore = "a measurement: run it in release with --ignored --nocapture"]
            fn gl() {
                crate::harness::on("gl", stringify!($name), crate::bench::$name);
            }
        }
    )+};
}

benches!(ten_thousand_cubes, ten_thousand_cubes_shadows, hundred_characters, ten_thousand_particles);

/// A skinned file from elsewhere (`skin::external_file`).
mod external_file {
    #[test]
    #[ignore = "needs EFE_RENDER3D_GLB; run with --ignored --nocapture"]
    fn vulkan() {
        crate::harness::on("vulkan", "external_file", crate::skin::external_file);
    }

    #[test]
    #[ignore = "needs EFE_RENDER3D_GLB; run with --ignored --nocapture"]
    fn gl() {
        crate::harness::on("gl", "external_file", crate::skin::external_file);
    }
}
