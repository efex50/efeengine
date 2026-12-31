//! Headless debug line extraction, statistics and opt-in 2D/3D render bridges.
//!
//! Extraction takes shared `&self` references, never mutates navigation state, and costs nothing
//! when not called. Renderer bridges live behind opt-in Cargo features so default and server builds
//! pull in no renderer, window or GPU dependencies:
//! - `draw2d` enables `efeengine-core/client` for [`DebugDraw2DSink`] (`DebugDraw2D`, sRGB).
//! - `draw3d` enables optional `efeengine-render3d` (`default-features = false`) for
//!   [`DebugLines3DSink`] (`DebugLines3D`, linear RGBA, never alters `on_top`).

#[cfg(feature = "draw2d")]
pub mod bridge2d;
#[cfg(feature = "draw3d")]
pub mod bridge3d;
pub mod extract;
pub mod types;

#[cfg(feature = "draw2d")]
pub use bridge2d::{DebugDraw2DSink, emit_debug_2d, emit_debug_request_2d};
#[cfg(feature = "draw3d")]
pub use bridge3d::{DebugLines3DSink, emit_debug_3d, emit_debug_request_3d};
pub use extract::{debug_draw_mesh, debug_draw_path, debug_draw_search};
pub use types::{
    COLOR_BLOCKED, COLOR_CLOSED, COLOR_CORRIDOR, COLOR_DROP, COLOR_FRONTIER, COLOR_JUMP, COLOR_LADDER, COLOR_OTHER_LINK, COLOR_OUTLINE,
    COLOR_PARTIAL, COLOR_PATH, COLOR_PORTAL, COLOR_SELECTED, COLOR_WAYPOINT_EDGE, DEFAULT_DEBUG_MAX_SEGMENTS, NavDebugBuffer,
    NavDebugLayers, NavDebugLine, NavDebugOptions, NavDebugSink, NavDebugStats, area_color, linear_rgba_to_srgb, linear_to_srgb,
};

use crate::error::NavError;
use crate::ids::{MapId, RequestId};
use crate::runtime::requests::{RequestEntry, RequestJob};
use crate::runtime::scheduler::Navigation;

impl Navigation {
    /// Extract debug line segments for `map` (and `options.request` when set) into `sink`.
    ///
    /// Reads runtime state without mutating it. Returns `Err(NavError::InvalidHandle)` if `map` or
    /// `options.request` is invalid, and `Err(NavError::InvalidArgument)` if `options.request`
    /// belongs to a different map.
    pub fn debug_draw(&self, map: MapId, options: &NavDebugOptions, sink: &mut dyn NavDebugSink) -> Result<NavDebugStats, NavError> {
        let snapshot = self.snapshot(map)?;
        let req_entry = match options.request {
            Some(req) => {
                let entry = self.request_entry(req).ok_or(NavError::InvalidHandle)?;
                if entry.map != map {
                    return Err(NavError::InvalidArgument);
                }
                Some(entry)
            }
            None => None,
        };

        let mut limited = extract::LimitedSink::new(sink, options);
        extract::emit_mesh_into(snapshot.mesh(), options, &mut limited);
        if let Some(entry) = req_entry
            && options.owner.is_none_or(|o| entry.owner == o)
        {
            self.emit_request_entry(entry, options.layers, &mut limited);
        }
        Ok(limited.stats)
    }

    /// Extract debug line segments for a single request (live search frontier/closed states or
    /// retained complete/partial path and corridor).
    ///
    /// Reads runtime state without mutating it and returns `Err(NavError::InvalidHandle)` for
    /// invalid, stale or released handles.
    pub fn debug_draw_request(
        &self,
        request: RequestId,
        options: &NavDebugOptions,
        sink: &mut dyn NavDebugSink,
    ) -> Result<NavDebugStats, NavError> {
        let entry = self.request_entry(request).ok_or(NavError::InvalidHandle)?;
        let mut limited = extract::LimitedSink::new(sink, options);
        if options.owner.is_none_or(|o| entry.owner == o) {
            self.emit_request_entry(entry, options.layers, &mut limited);
        }
        Ok(limited.stats)
    }

    fn emit_request_entry(&self, entry: &RequestEntry, layers: NavDebugLayers, out: &mut extract::LimitedSink<'_>) {
        if let Some(RequestJob::RunningPath(search)) = entry.job.as_ref() {
            extract::emit_search_into(search, layers, out);
        } else if let Some(path) = entry.path_result.as_ref() {
            let live_snap = self.snapshot(entry.map).ok();
            let matching_mesh = live_snap.as_ref().map(|s| s.mesh()).filter(|m| m.revision() == path.revision);
            let mode = matching_mesh.map_or_else(
                || match path.reached_goal {
                    crate::units::NavPoint::Two(_) => crate::units::NavMode::TopDown2D,
                    crate::units::NavPoint::Three(_) => crate::units::NavMode::Ground3D,
                },
                |m| m.mode(),
            );
            extract::emit_path_into(path, mode, matching_mesh, layers, out);
        }
    }
}
