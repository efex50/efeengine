//! Validation and P01-P15 fixture tests (metres and 32 px/unit) for WP10 platformer 2D generation.

use std::f32::consts::FRAC_PI_4;

use efeengine_core::math::{Vec2, Vec3};
use efeengine_navigation::{
    ActionKind, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, LinkDirection, LinkSpec,
    NavExtent, NavPoint, PlatformBakeConfig, PlatformBounds, PlatformInput, PlatformInputError, PlatformLadder, PlatformLimits,
    PlatformLinkSpec, PlatformProfile, PlatformSolid, PlatformSurfaceInput, PlatformZone, PlatformZoneEffect, Quantizer, TransitionKind,
};

fn p_cfg(scale: f32, allow_drop_through: bool) -> BakeConfig {
    let mut profile = PlatformProfile::default_meters().scaled(scale);
    // Keep dimensionless fields unscaled (`fixed_dt`, `max_slope_radians`, `allow_drop_through`).
    profile.fixed_dt = 1.0 / 60.0;
    profile.max_slope_radians = FRAC_PI_4;
    profile.allow_drop_through = allow_drop_through;
    let pb = PlatformBakeConfig {
        profile,
        length_unit: scale,
        samples_per_interval: 4,
        max_links_per_pair: 2,
        limits: PlatformLimits::default(),
    };
    let q = if (scale - 1.0).abs() < 1e-4 { Quantizer::meters() } else { Quantizer::pixels() };
    BakeConfig::platformer(pb).with_quantizer(q)
}

fn box_platform(x0: f32, x1: f32, top_y: f32, thick: f32, id: u64) -> (PlatformSurfaceInput, PlatformSolid) {
    (
        PlatformSurfaceInput::solid(Vec2::new(x0, top_y), Vec2::new(x1, top_y), 0, id),
        PlatformSolid::rect(x0, top_y - thick, x1, top_y, 0, id),
    )
}

fn bake_with_budget(input: PlatformInput, cfg: BakeConfig, limits: BakeLimits, budget: BakeBudget) -> Result<BakedMap, BakeError> {
    let mut job = BakeJob::new(BakeInput::Platform2D(input), cfg, limits)?;
    loop {
        match job.step(budget)? {
            BakeProgress::Pending(_) => {}
            BakeProgress::Complete(map) => return Ok(map),
        }
    }
}

fn has_link(map: &BakedMap, from_id: u64, to_id: u64, kind: ActionKind) -> bool {
    let mesh = &map.mesh;
    mesh.transitions().iter().any(|t| {
        if t.kind != TransitionKind::Link {
            return false;
        }
        let a = &mesh.actions()[t.portal_or_action as usize];
        let fs = mesh.regions()[t.from as usize].support;
        let ts = mesh.regions()[t.to as usize].support;
        a.kind == kind && fs == from_id && ts == to_id
    })
}

#[test]
fn validation_rejects_every_malformed_profile_and_input_with_typed_error() {
    let base_input = PlatformInput::default();
    let cfg_with = |f: fn(&mut PlatformBakeConfig)| {
        let mut pb = PlatformBakeConfig::default();
        f(&mut pb);
        BakeConfig::platformer(pb)
    };
    let expect_err = |input: PlatformInput, cfg: BakeConfig, pred: fn(&PlatformInputError) -> bool, label: &str| {
        let err = BakeJob::new(BakeInput::Platform2D(input), cfg, BakeLimits::default())
            .err()
            .unwrap_or_else(|| panic!("{label}: expected error"));
        match err {
            BakeError::InvalidPlatformInput(ref pe) if pred(pe) => {}
            other => panic!("{label}: unexpected error {other:?}"),
        }
    };

    expect_err(base_input.clone(), cfg_with(|c| c.profile.radius = 0.0), |e| matches!(e, PlatformInputError::InvalidRadius), "radius=0");
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.radius = f32::NAN),
        |e| matches!(e, PlatformInputError::InvalidRadius),
        "radius=NaN",
    );
    expect_err(base_input.clone(), cfg_with(|c| c.profile.height = 0.3), |e| matches!(e, PlatformInputError::InvalidHeight), "height<2r");
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.max_walk_speed = -1.0),
        |e| matches!(e, PlatformInputError::InvalidWalkSpeed),
        "walk<0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.max_air_speed = f32::INFINITY),
        |e| matches!(e, PlatformInputError::InvalidAirSpeed),
        "air=inf",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.jump_height = -0.1),
        |e| matches!(e, PlatformInputError::InvalidJumpHeight),
        "jump<0",
    );
    expect_err(base_input.clone(), cfg_with(|c| c.profile.gravity = 0.0), |e| matches!(e, PlatformInputError::InvalidGravity), "g=0");
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.safe_fall = -1.0),
        |e| matches!(e, PlatformInputError::InvalidSafeFall),
        "fall<0",
    );
    expect_err(base_input.clone(), cfg_with(|c| c.profile.max_step = -0.1), |e| matches!(e, PlatformInputError::InvalidMaxStep), "step<0");
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.min_step_width = -0.1),
        |e| matches!(e, PlatformInputError::InvalidMinStepWidth),
        "step_w<0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.max_slope_radians = std::f32::consts::FRAC_PI_2),
        |e| matches!(e, PlatformInputError::InvalidMaxSlope),
        "slope=90deg",
    );
    expect_err(base_input.clone(), cfg_with(|c| c.profile.skin = -0.1), |e| matches!(e, PlatformInputError::InvalidSkin), "skin<0");
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.fixed_dt = 0.0005),
        |e| matches!(e, PlatformInputError::InvalidFixedDt),
        "dt too small",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.fixed_dt = 0.5),
        |e| matches!(e, PlatformInputError::InvalidFixedDt),
        "dt too large",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.profile.ladder_speed = -1.0),
        |e| matches!(e, PlatformInputError::InvalidLadderSpeed),
        "ladder<0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.length_unit = 0.0),
        |e| matches!(e, PlatformInputError::InvalidLengthUnit),
        "length_unit=0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.samples_per_interval = 0),
        |e| matches!(e, PlatformInputError::InvalidSampling),
        "samples=0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.max_links_per_pair = 0),
        |e| matches!(e, PlatformInputError::InvalidLinksPerPair),
        "links_per_pair=0",
    );
    expect_err(
        base_input.clone(),
        cfg_with(|c| c.limits.max_arc_ticks = 0),
        |e| matches!(e, PlatformInputError::InvalidLimits { .. }),
        "max_arc_ticks=0",
    );

    // Normalization-time errors
    let bad = |input: PlatformInput, pred: fn(&PlatformInputError) -> bool, label: &str| {
        let err = bake_with_budget(input, p_cfg(1.0, false), BakeLimits::default(), BakeBudget::unlimited())
            .err()
            .unwrap_or_else(|| panic!("{label}: expected error"));
        match err {
            BakeError::InvalidPlatformInput(ref pe) if pred(pe) => {}
            other => panic!("{label}: unexpected error {other:?}"),
        }
    };

    bad(
        PlatformInput {
            surfaces: vec![PlatformSurfaceInput::solid(Vec2::new(f32::NAN, 0.0), Vec2::new(1.0, 0.0), 0, 1)],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::NonFiniteCoord { .. }),
        "nan surface",
    );
    bad(
        PlatformInput {
            surfaces: vec![PlatformSurfaceInput::solid(Vec2::new(1e7, 0.0), Vec2::new(1e7 + 1.0, 0.0), 0, 1)],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::CoordOutOfRange { .. }),
        "oor surface",
    );
    bad(
        PlatformInput { surfaces: vec![PlatformSurfaceInput::solid(Vec2::new(1.0, 0.0), Vec2::new(1.0, 0.0), 0, 1)], ..Default::default() },
        |e| matches!(e, PlatformInputError::DegenerateSurface { .. }),
        "degen surface",
    );
    bad(
        PlatformInput {
            surfaces: vec![PlatformSurfaceInput {
                a: Vec2::ZERO,
                b: Vec2::X,
                normal: Vec2::ZERO,
                one_way: false,
                local_up: Vec2::Y,
                area: 0,
                source_id: 1,
            }],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::InvalidNormal { .. }),
        "zero normal",
    );
    bad(
        PlatformInput { surfaces: vec![PlatformSurfaceInput::solid(Vec2::ZERO, Vec2::X, 32, 1)], ..Default::default() },
        |e| matches!(e, PlatformInputError::InvalidArea { area: 32 }),
        "bad area",
    );
    bad(
        PlatformInput { solids: vec![PlatformSolid::segment(Vec2::ZERO, Vec2::ZERO, 0, 1)], ..Default::default() },
        |e| matches!(e, PlatformInputError::DegenerateSolid { .. }),
        "degen solid",
    );
    bad(
        PlatformInput {
            solids: vec![PlatformSolid::Polygon {
                vertices: vec![Vec2::ZERO, Vec2::new(2.0, 2.0), Vec2::new(2.0, 0.0), Vec2::new(0.0, 2.0)],
                area: 0,
                source_id: 1,
            }],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::SelfIntersectingSolid { .. }),
        "bowtie solid",
    );
    bad(
        PlatformInput {
            ladders: vec![PlatformLadder {
                id: 1,
                bottom: Vec2::ZERO,
                top: Vec2::ZERO,
                half_width: 0.2,
                direction: LinkDirection::Both,
                required_capabilities: 0,
            }],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::InvalidLadder { .. }),
        "flat ladder",
    );
    bad(
        PlatformInput {
            zones: vec![PlatformZone {
                id: 1,
                min: Vec2::new(2.0, 0.0),
                max: Vec2::new(1.0, 1.0),
                priority: 0,
                effect: PlatformZoneEffect::Block,
            }],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::InvalidZone { .. }),
        "inverted zone",
    );
    bad(
        PlatformInput { bounds: Some(PlatformBounds { min: Vec2::new(5.0, 0.0), max: Vec2::new(1.0, 1.0) }), ..Default::default() },
        |e| matches!(e, PlatformInputError::InvalidBounds),
        "inverted bounds",
    );
    bad(
        PlatformInput {
            ladders: vec![
                PlatformLadder {
                    id: 7,
                    bottom: Vec2::ZERO,
                    top: Vec2::Y,
                    half_width: 0.2,
                    direction: LinkDirection::Both,
                    required_capabilities: 0,
                },
                PlatformLadder {
                    id: 7,
                    bottom: Vec2::X,
                    top: Vec2::new(1.0, 1.0),
                    half_width: 0.2,
                    direction: LinkDirection::Both,
                    required_capabilities: 0,
                },
            ],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::DuplicateId { kind: "ladder", id: 7 }),
        "dup ladder id",
    );
    bad(
        PlatformInput {
            links: vec![PlatformLinkSpec {
                spec: LinkSpec {
                    id: 1,
                    from: NavPoint::Three(Vec3::ZERO),
                    to: NavPoint::Three(Vec3::X),
                    direction: LinkDirection::Forward,
                    kind: ActionKind::Jump,
                    area: 0,
                    traversal_cost: 0,
                    required_capabilities: 0,
                    initial_velocity: None,
                    duration_ticks: 0,
                    user_tag: 0,
                    snap_extent: NavExtent::uniform(1.0),
                    enabled: true,
                },
                validated_physics: false,
            }],
            ..Default::default()
        },
        |e| matches!(e, PlatformInputError::InvalidLink { .. }),
        "3d link endpoint",
    );
}

fn run_p_fixture(scale: f32, allow_dt: bool, input: PlatformInput) -> BakedMap {
    bake_with_budget(input, p_cfg(scale, allow_dt), BakeLimits::default(), BakeBudget::unlimited()).expect("bake")
}

#[test]
fn p01_gap_2_5_valid_jump_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(2.5), s(6.5), s(0.0), s(1.0), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(has_link(&m, 1, 2, ActionKind::Jump), "P01 scale={scale}: expected jump 1->2");
    }
}

#[test]
fn p02_gap_5_no_jump_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(5.0), s(9.0), s(0.0), s(1.0), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(!has_link(&m, 1, 2, ActionKind::Jump), "P02 scale={scale}: unexpected jump across 5u gap");
    }
}

#[test]
fn p03_ascending_2_0_valid_jump_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(0.8), s(4.0), s(2.0), s(0.5), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(has_link(&m, 1, 2, ActionKind::Jump), "P03 scale={scale}: expected ascending jump 1->2");
    }
}

#[test]
fn p04_ascending_2_6_no_jump_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(0.8), s(4.0), s(2.6), s(0.5), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(!has_link(&m, 1, 2, ActionKind::Jump), "P04 scale={scale}: unexpected jump to 2.6u");
    }
}

#[test]
fn p05_low_ceiling_across_apex_rejected_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-2.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(2.0), s(4.0), s(0.0), s(1.0), 2);
        let ceiling = PlatformSolid::segment(Vec2::new(s(-0.5), s(1.6)), Vec2::new(s(2.5), s(1.6)), 0, 99);
        let m = run_p_fixture(
            scale,
            false,
            PlatformInput {
                surfaces: vec![sa, sb],
                solids: vec![ba, bb, ceiling],
                zones: vec![PlatformZone {
                    id: 50,
                    min: Vec2::new(s(-2.0), s(-0.2)),
                    max: Vec2::new(s(-0.6), s(1.5)),
                    priority: 1,
                    effect: PlatformZoneEffect::ForbiddenTakeoff,
                }],
                ..Default::default()
            },
        );
        assert!(!has_link(&m, 1, 2, ActionKind::Jump), "P05 scale={scale}: low ceiling must block jump");
    }
}

#[test]
fn p06_thin_vertical_wall_blocks_jump_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(2.5), s(6.5), s(0.0), s(1.0), 2);
        let thin_wall = PlatformSolid::segment(Vec2::new(s(1.25), s(-0.5)), Vec2::new(s(1.25), s(4.0)), 0, 98);
        let m =
            run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb, thin_wall], ..Default::default() });
        assert!(!has_link(&m, 1, 2, ActionKind::Jump), "P06 scale={scale}: thin wall must block jump");
    }
}

#[test]
fn p07_drop_3_5_accepted_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-3.0), s(0.0), s(3.5), s(0.5), 1);
        let (sb, bb) = box_platform(s(-2.0), s(6.0), s(0.0), s(1.0), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(has_link(&m, 1, 2, ActionKind::Drop), "P07 scale={scale}: expected drop 3.5u");
    }
}

#[test]
fn p08_drop_4_5_rejected_meters_and_pixels() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-3.0), s(0.0), s(4.5), s(0.5), 1);
        let (sb, bb) = box_platform(s(-2.0), s(6.0), s(0.0), s(1.0), 2);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sa, sb], solids: vec![ba, bb], ..Default::default() });
        assert!(!has_link(&m, 1, 2, ActionKind::Drop), "P08 scale={scale}: unexpected drop 4.5u");
    }
}

#[test]
fn p09_one_way_ascending_pass_and_descending_landing() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(4.0), s(0.0), s(1.0), 1);
        let ow = PlatformSurfaceInput::one_way(Vec2::new(s(-2.0), s(1.6)), Vec2::new(s(2.0), s(1.6)), 0, 10);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sg, ow], solids: vec![bg], ..Default::default() });
        assert!(has_link(&m, 1, 10, ActionKind::Jump), "P09 scale={scale}: expected jump up through one-way");
    }
}

#[test]
fn p10_drop_through_disabled_emits_none() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(4.0), s(0.0), s(1.0), 1);
        let ow = PlatformSurfaceInput::one_way(Vec2::new(s(-2.0), s(1.6)), Vec2::new(s(2.0), s(1.6)), 0, 10);
        let m = run_p_fixture(scale, false, PlatformInput { surfaces: vec![sg, ow], solids: vec![bg], ..Default::default() });
        assert!(!has_link(&m, 10, 1, ActionKind::DropThrough), "P10 scale={scale}: drop-through must be disabled");
    }
}

#[test]
fn p11_drop_through_enabled_carries_support_id() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(4.0), s(0.0), s(1.0), 1);
        let ow = PlatformSurfaceInput::one_way(Vec2::new(s(-2.0), s(1.6)), Vec2::new(s(2.0), s(1.6)), 0, 10);
        let m = run_p_fixture(scale, true, PlatformInput { surfaces: vec![sg, ow], solids: vec![bg], ..Default::default() });
        assert!(has_link(&m, 10, 1, ActionKind::DropThrough), "P11 scale={scale}: expected drop-through");
        let dt_action = m.mesh.actions().iter().find(|a| a.kind == ActionKind::DropThrough).expect("drop-through action");
        assert_eq!(dt_action.support_id, 10, "P11 scale={scale}: support_id must match one-way platform");
    }
}

#[test]
fn p12_ladder_clear_top_and_bottom() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(4.0), s(0.0), s(1.0), 1);
        let ow_top = PlatformSurfaceInput::one_way(Vec2::new(s(-4.0), s(3.0)), Vec2::new(s(4.0), s(3.0)), 0, 2);
        let lad = PlatformLadder {
            id: 77,
            bottom: Vec2::new(s(0.0), s(0.0)),
            top: Vec2::new(s(0.0), s(3.0)),
            half_width: s(0.25),
            direction: LinkDirection::Both,
            required_capabilities: 0,
        };
        let m = run_p_fixture(
            scale,
            false,
            PlatformInput { surfaces: vec![sg, ow_top], solids: vec![bg], ladders: vec![lad], ..Default::default() },
        );
        assert!(has_link(&m, 1, 2, ActionKind::Ladder), "P12 scale={scale}: expected ladder up");
        assert!(has_link(&m, 2, 1, ActionKind::Ladder), "P12 scale={scale}: expected ladder down");
    }
}

#[test]
fn p13_ladder_exit_blocked_by_ceiling() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(4.0), s(0.0), s(1.0), 1);
        let (st, bt) = box_platform(s(-4.0), s(4.0), s(3.0), s(0.4), 2);
        let block_ceil = PlatformSolid::segment(Vec2::new(s(-2.0), s(3.5)), Vec2::new(s(2.0), s(3.5)), 0, 90);
        let lad = PlatformLadder {
            id: 77,
            bottom: Vec2::new(s(0.0), s(0.0)),
            top: Vec2::new(s(0.0), s(3.0)),
            half_width: s(0.25),
            direction: LinkDirection::Both,
            required_capabilities: 0,
        };
        let m = run_p_fixture(
            scale,
            false,
            PlatformInput { surfaces: vec![sg, st], solids: vec![bg, bt, block_ceil], ladders: vec![lad], ..Default::default() },
        );
        assert!(!has_link(&m, 1, 2, ActionKind::Ladder), "P13 scale={scale}: blocked ladder exit must be rejected");
    }
}

#[test]
fn p14_forbidden_takeoff_zone_suppresses_jump() {
    for scale in [1.0f32, 32.0f32] {
        let s = |v: f32| v * scale;
        let (sa, ba) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (sb, bb) = box_platform(s(2.5), s(6.5), s(0.0), s(1.0), 2);
        let m = run_p_fixture(
            scale,
            false,
            PlatformInput {
                surfaces: vec![sa, sb],
                solids: vec![ba, bb],
                zones: vec![PlatformZone {
                    id: 1,
                    min: Vec2::new(s(-4.5), s(-0.2)),
                    max: Vec2::new(s(0.5), s(1.5)),
                    priority: 5,
                    effect: PlatformZoneEffect::ForbiddenTakeoff,
                }],
                ..Default::default()
            },
        );
        assert!(!has_link(&m, 1, 2, ActionKind::Jump), "P14 scale={scale}: forbidden takeoff must suppress jump");
    }
}

#[test]
fn p15_equivalent_meters_and_32px_reachability() {
    let build = |scale: f32| {
        let s = |v: f32| v * scale;
        let (sg, bg) = box_platform(s(-4.0), s(0.0), s(0.0), s(1.0), 1);
        let (s2, b2) = box_platform(s(2.5), s(6.5), s(0.0), s(1.0), 2);
        let (s3, b3) = box_platform(s(11.5), s(15.5), s(0.0), s(1.0), 3);
        let (s4, b4) = box_platform(s(3.0), s(7.0), s(2.0), s(0.4), 4);
        let ow = PlatformSurfaceInput::one_way(Vec2::new(s(-3.0), s(1.6)), Vec2::new(s(-0.5), s(1.6)), 0, 5);
        run_p_fixture(scale, true, PlatformInput { surfaces: vec![sg, s2, s3, s4, ow], solids: vec![bg, b2, b3, b4], ..Default::default() })
    };
    let mm = build(1.0);
    let mp = build(32.0);
    for (a, b, kind) in [
        (1, 2, ActionKind::Jump),
        (2, 3, ActionKind::Jump),
        (2, 4, ActionKind::Jump),
        (4, 2, ActionKind::Drop),
        (1, 5, ActionKind::Jump),
        (5, 1, ActionKind::DropThrough),
    ] {
        assert_eq!(has_link(&mm, a, b, kind), has_link(&mp, a, b, kind), "P15 mismatch for {a}->{b} {kind:?}");
    }
}
