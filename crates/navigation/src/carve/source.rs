//! Immutable normalized source retention and carved [`BakeJob`] construction.

use std::sync::Arc;

use efeengine_platform::time::Instant;

use crate::bake::ground3d::Ground3DJob;
use crate::bake::ground3d::hash::hash_normalized_ground3d;
use crate::bake::ground3d::types::NormalizedGround3D;
use crate::bake::input::{BakeInput, NormalizedTopDown};
use crate::bake::job_types::BakeJob;
use crate::bake::platformer::validate::normalize_platform_blocking;
use crate::bake::platformer::{NormalizedPlatform2D, PlatformerJob, hash_normalized_platformer};
use crate::bake::topdown::TopDownJob;
use crate::bake::topdown::rings::cmp_poly;
use crate::bake::types::{BakeConfig, BakeError, BakeKernel, BakeLimits, BakeStage, BakeStats, BakedMap};
use crate::carve::shape::{obstacle_to_ground_tris, obstacle_to_platform_solid, obstacle_to_topdown_polygon};
use crate::config::AgentProfile;
use crate::error::NavError;
use crate::runtime::overlay_geom::ObstacleShape;
use crate::units::{AabbQ, NavMode, QPoint, Quantizer};

/// Immutable normalized source kept per map by [`NavCarving`](crate::NavCarving).
#[derive(Clone)]
pub(crate) enum CarveSource {
    TopDown(Arc<NormalizedTopDown>),
    Platform(Arc<NormalizedPlatform2D>),
    Ground(Arc<NormalizedGround3D>),
}

impl CarveSource {
    pub(crate) const fn mode(&self) -> NavMode {
        match self {
            Self::TopDown(_) => NavMode::TopDown2D,
            Self::Platform(_) => NavMode::Platform2D,
            Self::Ground(_) => NavMode::Ground3D,
        }
    }

    pub(crate) fn profile(&self) -> AgentProfile {
        match self {
            Self::TopDown(norm) => {
                let s = norm.settings();
                let inv = 1.0 / f64::from(norm.quantizer().quanta_per_unit());
                AgentProfile {
                    radius: (s.radius_q as f64 * inv) as f32,
                    height: 0.0,
                    max_step: 0.0,
                    min_step_width: 0.0,
                    max_slope_radians: 0.0,
                    max_drop: 0.0,
                    skin: (s.skin_q as f64 * inv) as f32,
                }
            }
            Self::Platform(norm) => norm.settings().to_profile().to_agent_profile(),
            Self::Ground(norm) => norm.settings().to_profile(norm.quantizer()),
        }
    }

    pub(crate) fn quantizer(&self) -> Quantizer {
        match self {
            Self::TopDown(norm) => norm.quantizer(),
            Self::Platform(norm) => norm.quantizer(),
            Self::Ground(norm) => norm.quantizer(),
        }
    }
}

/// Normalize `input` (reusing `Arc` directly when already normalized) and verify mode, profile and
/// quantizer match the live map.
pub(crate) fn register_source_checked(
    input: BakeInput,
    config: BakeConfig,
    limits: BakeLimits,
    live_mode: NavMode,
    live_profile: &AgentProfile,
    live_quantizer: Quantizer,
) -> Result<CarveSource, BakeError> {
    limits.validate()?;
    let source = match input {
        BakeInput::TopDown2D(raw) => CarveSource::TopDown(NormalizedTopDown::new(&raw, config.quantizer, config.top_down, limits)?),
        BakeInput::NormalizedTopDown(norm) => CarveSource::TopDown(norm),
        BakeInput::Platform2D(raw) => {
            let mut norm = normalize_platform_blocking(&raw, config.quantizer, config.platformer, limits)?;
            norm.input_hash = hash_normalized_platformer(&norm);
            CarveSource::Platform(Arc::new(norm))
        }
        BakeInput::NormalizedPlatform2D(norm) => CarveSource::Platform(norm),
        BakeInput::Ground3D(raw) => CarveSource::Ground(NormalizedGround3D::new(&raw, config.quantizer, limits)?),
        BakeInput::NormalizedGround3D(norm) => CarveSource::Ground(norm),
    };
    if source.mode() != live_mode {
        return Err(BakeError::Nav(NavError::WrongDimension));
    }
    if source.profile() != *live_profile || source.quantizer() != live_quantizer {
        return Err(BakeError::Nav(NavError::ProfileMismatch));
    }
    Ok(source)
}

fn ground_carve_bounds(norm: &NormalizedGround3D) -> Option<AabbQ> {
    if let Some(b) = norm.explicit_bounds() {
        return Some(b);
    }
    let first = norm.triangles().first()?;
    let mut b = first.bounds();
    for tri in &norm.triangles()[1..] {
        let tb = tri.bounds();
        b = AabbQ {
            min: QPoint::new(b.min.x.min(tb.min.x), b.min.y.min(tb.min.y), b.min.z.min(tb.min.z)),
            max: QPoint::new(b.max.x.max(tb.max.x), b.max.y.max(tb.max.y), b.max.z.max(tb.max.z)),
        };
    }
    // Expand upward by agent clearance so floating obstacles blocking headroom are not skipped.
    let head_q = norm.settings().clearance_q.clamp(0, i64::from(i32::MAX)) as i32;
    b.max.y = b.max.y.saturating_add(head_q);
    Some(b)
}

enum CarveStage {
    /// The source and the obstacles; the first step builds the real kernel from them.
    Prepare {
        source: CarveSource,
        obstacles: Vec<(ObstacleShape, f32)>,
        input_revision: u64,
        limits: BakeLimits,
    },
    Bake(Box<dyn BakeKernel>),
    Cancelled,
}

/// Bakes a source with the settled obstacles in it.
///
/// Copying, sorting and hashing the source takes as long as the source is large, so it happens in
/// the first step: on the worker thread where there is one, and never in the fixed tick.
///
/// A carved mesh without any region is an error, so that the live map stays and the obstacles go on
/// through the overlay.
struct CarveBakeKernel {
    mode: NavMode,
    stage: CarveStage,
}

impl BakeKernel for CarveBakeKernel {
    fn mode(&self) -> NavMode {
        self.mode
    }

    fn input_hash(&self) -> Option<[u8; 32]> {
        match &self.stage {
            CarveStage::Bake(inner) => inner.input_hash(),
            CarveStage::Prepare { .. } | CarveStage::Cancelled => None,
        }
    }

    fn stats(&self) -> BakeStats {
        match &self.stage {
            CarveStage::Bake(inner) => inner.stats(),
            CarveStage::Prepare { .. } | CarveStage::Cancelled => BakeStats::initial(BakeStage::Normalize),
        }
    }

    fn step(&mut self, max_work: u64, deadline: Option<Instant>) -> Result<Option<BakedMap>, BakeError> {
        let inner = match &mut self.stage {
            CarveStage::Bake(inner) => inner,
            CarveStage::Cancelled => return Err(BakeError::Cancelled),
            CarveStage::Prepare { source, obstacles, input_revision, limits } => {
                let inner = build_carved_kernel(source, obstacles, *input_revision, *limits)?;
                self.stage = CarveStage::Bake(inner);
                return Ok(None);
            }
        };
        match inner.step(max_work, deadline)? {
            Some(baked) if baked.mesh.region_count() == 0 => {
                Err(BakeError::InvalidConfig { reason: "carved map has no walkable regions left" })
            }
            other => Ok(other),
        }
    }

    fn cancel(&mut self) {
        match &mut self.stage {
            CarveStage::Bake(inner) => inner.cancel(),
            CarveStage::Prepare { .. } | CarveStage::Cancelled => self.stage = CarveStage::Cancelled,
        }
    }
}

/// A [`BakeJob`] for `source` plus the settled obstacles (ordered deterministically by the caller).
pub(crate) fn carved_job(source: CarveSource, obstacles: Vec<(ObstacleShape, f32)>, input_revision: u64, limits: BakeLimits) -> BakeJob {
    let mode = source.mode();
    BakeJob::from_kernel(Box::new(CarveBakeKernel { mode, stage: CarveStage::Prepare { source, obstacles, input_revision, limits } }))
}

fn build_carved_kernel(
    source: &CarveSource,
    obstacles: &[(ObstacleShape, f32)],
    input_revision: u64,
    limits: BakeLimits,
) -> Result<Box<dyn BakeKernel>, BakeError> {
    Ok(match source {
        CarveSource::TopDown(base) => {
            let q = base.quantizer();
            let mut extra_polys = Vec::with_capacity(obstacles.len());
            let mut extra_pts = 0usize;
            for &(shape, clearance) in obstacles {
                let poly = obstacle_to_topdown_polygon(shape, clearance, q)?;
                extra_pts = extra_pts.saturating_add(poly.outer.vertices.len());
                extra_polys.push(poly);
            }
            let base_rings: usize = base.walkable().len()
                + base.obstacles().len()
                + base.zones().len()
                + base.walkable().iter().map(|p| p.holes.len()).sum::<usize>()
                + base.obstacles().iter().map(|p| p.holes.len()).sum::<usize>()
                + base.zones().iter().map(|z| z.holes.len()).sum::<usize>();
            let total_rings = base_rings.saturating_add(extra_polys.len());
            if total_rings > limits.max_input_rings {
                return Err(BakeError::Limit { what: "input_rings", value: total_rings as u64, limit: limits.max_input_rings as u64 });
            }
            let base_pts: usize = base
                .walkable()
                .iter()
                .chain(base.obstacles().iter())
                .map(|p| p.outer.vertices.len() + p.holes.iter().map(|h| h.vertices.len()).sum::<usize>())
                .sum::<usize>()
                + base
                    .zones()
                    .iter()
                    .map(|z| z.outer.vertices.len() + z.holes.iter().map(|h| h.vertices.len()).sum::<usize>())
                    .sum::<usize>();
            let total_pts = base_pts.saturating_add(extra_pts);
            if total_pts > limits.max_input_points {
                return Err(BakeError::Limit { what: "input_points", value: total_pts as u64, limit: limits.max_input_points as u64 });
            }
            let mut all_obs = Vec::with_capacity(base.obstacles().len() + extra_polys.len());
            all_obs.extend(base.obstacles().iter().cloned());
            all_obs.extend(extra_polys);
            all_obs.sort_by(cmp_poly);
            let mut norm = NormalizedTopDown {
                quantizer: q,
                settings: base.settings(),
                walkable: base.walkable().to_vec().into_boxed_slice(),
                obstacles: all_obs.into_boxed_slice(),
                zones: base.zones().to_vec().into_boxed_slice(),
                links: base.links().to_vec().into_boxed_slice(),
                walkable_bounds: base.walkable_bounds(),
                input_hash: [0u8; 32],
            };
            let mem = norm.memory_bytes_estimate();
            if mem > limits.max_scratch_bytes {
                return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: limits.max_scratch_bytes });
            }
            norm.input_hash = crate::bake::canonical::hash_normalized_topdown(&norm);
            Box::new(TopDownJob::from_normalized(Arc::new(norm), input_revision, limits)?.with_drop_unsnapped_links(true))
        }
        CarveSource::Platform(base) => {
            let q = base.quantizer();
            let p_limits = base.limits();
            let mut solids = Vec::with_capacity(base.solids().len() + obstacles.len());
            solids.extend(base.solids().iter().cloned());
            let mut vert_count: usize = solids
                .iter()
                .map(|s| match s {
                    crate::bake::platformer::NormalizedSolid::Segment { .. } => 2,
                    crate::bake::platformer::NormalizedSolid::Convex { vertices, .. } => vertices.len(),
                })
                .sum();
            for &(shape, clearance) in obstacles {
                let solid = obstacle_to_platform_solid(shape, clearance, q)?;
                if let crate::bake::platformer::NormalizedSolid::Convex { ref vertices, .. } = solid {
                    vert_count = vert_count.saturating_add(vertices.len());
                }
                solids.push(solid);
            }
            if solids.len() > p_limits.max_solids {
                return Err(BakeError::Limit { what: "solids", value: solids.len() as u64, limit: p_limits.max_solids as u64 });
            }
            if vert_count > p_limits.max_solid_vertices {
                return Err(BakeError::Limit {
                    what: "solid_vertices",
                    value: vert_count as u64,
                    limit: p_limits.max_solid_vertices as u64,
                });
            }
            solids.sort();
            let mut norm = NormalizedPlatform2D {
                quantizer: q,
                settings: base.settings(),
                limits: p_limits,
                surfaces: base.surfaces().to_vec().into_boxed_slice(),
                solids: solids.into_boxed_slice(),
                ladders: base.ladders().to_vec().into_boxed_slice(),
                zones: base.zones().to_vec().into_boxed_slice(),
                links: base.links().to_vec().into_boxed_slice(),
                bounds: base.bounds(),
                input_hash: [0u8; 32],
            };
            let mem = norm.memory_bytes_estimate();
            if mem > limits.max_scratch_bytes {
                return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: limits.max_scratch_bytes });
            }
            norm.input_hash = hash_normalized_platformer(&norm);
            Box::new(PlatformerJob::from_normalized(Arc::new(norm), input_revision, limits)?)
        }
        CarveSource::Ground(base) => {
            let q = base.quantizer();
            let bounds = ground_carve_bounds(base);
            let mut triangles = base.triangles().to_vec();
            for &(shape, clearance) in obstacles {
                if let Some(tris) = obstacle_to_ground_tris(shape, clearance, q, bounds)? {
                    triangles.extend(tris);
                }
            }
            let points = triangles.len().saturating_mul(3);
            if points > limits.max_input_points {
                return Err(BakeError::Limit { what: "input_points", value: points as u64, limit: limits.max_input_points as u64 });
            }
            // The source is sorted already: the stable sort only merges the new ones into it.
            triangles.sort();
            let mut norm = NormalizedGround3D {
                quantizer: q,
                settings: base.settings(),
                explicit_bounds: base.explicit_bounds(),
                triangles,
                links: base.links().to_vec(),
                degenerate_dropped: base.degenerate_dropped(),
                excluded_dropped: base.excluded_dropped(),
                bounds_clipped_dropped: base.bounds_clipped_dropped(),
                input_hash: [0u8; 32],
            };
            let mem = norm.memory_bytes_estimate();
            if mem >= limits.max_scratch_bytes {
                return Err(BakeError::Limit { what: "scratch_bytes", value: mem, limit: limits.max_scratch_bytes });
            }
            norm.input_hash = hash_normalized_ground3d(&norm);
            Box::new(Ground3DJob::from_normalized(Arc::new(norm), input_revision, limits)?.with_drop_unsnapped_links(true))
        }
    })
}
