//! Pure 2D map camera math: smooth pan/zoom, zoom towards cursor, two-finger pinch,
//! bounds clamping between full-world fit and close-up, and safe resize handling.
//!
//! Coordinates match the engine's 2D camera: world `+x` is east, `+y` is north;
//! screen coordinates are physical pixels from top-left with `+y` down; `zoom` is
//! physical pixels per world unit.

/// Multiplier from full-world fit zoom to the maximum close-up zoom.
pub const DEFAULT_CLOSEUP_FACTOR: f32 = 40.0;
/// Keyboard panning speed in physical pixels per second.
pub const DEFAULT_PAN_SPEED_PX: f32 = 650.0;
/// Exponential smoothing rate (higher feels snappier).
const SMOOTH_RATE: f32 = 18.0;
/// Slower exponential rate used when gliding to a country or notification target.
const GLIDE_RATE: f32 = 6.5;
/// Maximum zoom factor relative to `min_zoom()` when auto-framing a small country.
const MAX_FRAME_ZOOM_FACTOR: f32 = 14.0;
/// Minimum zoom factor relative to `min_zoom()` when focusing a notification point.
const MIN_FOCUS_ZOOM_FACTOR: f32 = 3.5;
/// Thresholds for snapping smoothed state straight to the target.
const POS_EPS: f32 = 1e-4;
const ZOOM_EPS: f32 = 1e-4;

/// Pure camera state for a rectangular 2D map.
#[derive(Debug, Clone, PartialEq)]
pub struct MapCamera {
    /// `[min_x, min_y, max_x, max_y]` in world units.
    bounds: [f32; 4],
    /// Drawable viewport size in physical pixels.
    viewport: (u32, u32),
    /// Maximum allowed zoom relative to `min_zoom()`.
    closeup_factor: f32,
    /// Current smoothed center position in world units.
    pub position: [f32; 2],
    /// Current smoothed zoom in physical pixels per world unit.
    pub zoom: f32,
    /// Target center position in world units.
    pub target_position: [f32; 2],
    /// Target zoom in physical pixels per world unit.
    pub target_zoom: f32,
    /// Optional slower smoothing rate for cinematic camera glides.
    glide_rate: Option<f32>,
}

impl MapCamera {
    /// Creates a camera framed on the whole map inside `viewport`.
    pub fn new(bounds: [f32; 4], viewport: (u32, u32)) -> Self {
        let mut cam = Self {
            bounds: sanitize_bounds(bounds),
            viewport: (viewport.0.max(1), viewport.1.max(1)),
            closeup_factor: DEFAULT_CLOSEUP_FACTOR,
            position: [0.0, 0.0],
            zoom: 1.0,
            target_position: [0.0, 0.0],
            target_zoom: 1.0,
            glide_rate: None,
        };
        cam.fit_world();
        cam
    }

    /// Sets the close-up multiplier relative to full-world fit zoom.
    pub fn with_closeup_factor(mut self, factor: f32) -> Self {
        if factor.is_finite() && factor >= 1.0 {
            self.closeup_factor = factor;
            self.clamp_targets();
            self.clamp_current();
        }
        self
    }

    /// Current viewport size in physical pixels.
    pub fn viewport(&self) -> (u32, u32) {
        self.viewport
    }

    /// Map bounds `[min_x, min_y, max_x, max_y]`.
    pub fn bounds(&self) -> [f32; 4] {
        self.bounds
    }

    /// Center of the map bounds.
    pub fn map_center(&self) -> [f32; 2] {
        [(self.bounds[0] + self.bounds[2]) * 0.5, (self.bounds[1] + self.bounds[3]) * 0.5]
    }

    /// Minimum zoom that keeps the entire map visible inside the viewport.
    pub fn min_zoom(&self) -> f32 {
        let (map_w, map_h) = self.map_size();
        let (vp_w, vp_h) = self.vp_size();
        (vp_w / map_w).min(vp_h / map_h).max(1e-5)
    }

    /// Maximum close-up zoom.
    pub fn max_zoom(&self) -> f32 {
        self.min_zoom() * self.closeup_factor
    }

    /// Logical-pixel zoom (for sizing world-UI elements consistently across HiDPI displays).
    pub fn logical_zoom(&self, scale_factor: f32) -> f32 {
        let s = if scale_factor.is_finite() && scale_factor > 0.0 { scale_factor } else { 1.0 };
        self.zoom / s
    }

    /// Frames the entire map centered on the viewport immediately.
    pub fn fit_world(&mut self) {
        let center = self.map_center();
        let min_z = self.min_zoom();
        self.position = center;
        self.target_position = center;
        self.zoom = min_z;
        self.target_zoom = min_z;
        self.glide_rate = None;
    }

    /// Smoothly glides the camera to frame `bounds` (`[min_x, min_y, max_x, max_y]`) with
    /// breathing room (`padding_factor` >= 1.0, e.g. `1.6`). Does not snap immediately.
    pub fn frame_bounds(&mut self, bounds: [f32; 4], padding_factor: f32) {
        if !bounds.iter().all(|v| v.is_finite()) {
            return;
        }
        let pad = if padding_factor.is_finite() { padding_factor.max(1.0) } else { 1.6 };
        let w = (bounds[2] - bounds[0]).abs().max(1.0) * pad;
        let h = (bounds[3] - bounds[1]).abs().max(1.0) * pad;
        let (vp_w, vp_h) = self.vp_size();
        let max_frame_z = (self.min_zoom() * MAX_FRAME_ZOOM_FACTOR).min(self.max_zoom());
        let zoom = (vp_w / w).min(vp_h / h).clamp(self.min_zoom(), max_frame_z);
        self.target_position = [(bounds[0] + bounds[2]) * 0.5, (bounds[1] + bounds[3]) * 0.5];
        self.target_zoom = zoom;
        self.clamp_targets();
        self.glide_rate = Some(GLIDE_RATE);
    }

    /// Smoothly glides the camera toward `world_pos`, zooming in moderately if currently very far out.
    pub fn focus_point(&mut self, world_pos: [f32; 2]) {
        if !world_pos[0].is_finite() || !world_pos[1].is_finite() {
            return;
        }
        let min_focus_z = (self.min_zoom() * MIN_FOCUS_ZOOM_FACTOR).min(self.max_zoom());
        self.target_zoom = self.target_zoom.max(min_focus_z);
        self.target_position = world_pos;
        self.clamp_targets();
        self.glide_rate = Some(GLIDE_RATE);
    }

    /// Snaps the smoothed camera directly to its target.
    pub fn snap(&mut self) {
        self.clamp_targets();
        self.position = self.target_position;
        self.zoom = self.target_zoom;
        self.glide_rate = None;
    }

    /// Updates the viewport size and keeps both current and target camera states valid.
    pub fn resize(&mut self, viewport: (u32, u32)) {
        if viewport.0 == 0 || viewport.1 == 0 {
            return;
        }
        self.viewport = viewport;
        self.clamp_targets();
        self.clamp_current();
    }

    /// Converts a physical screen pixel (top-left origin, `+y` down) to world coordinates using the
    /// current smoothed camera.
    pub fn screen_to_world(&self, screen: [f32; 2]) -> [f32; 2] {
        screen_to_world_raw(self.position, self.zoom, self.viewport, screen)
    }

    /// Converts a world coordinate to physical screen pixels using the current smoothed camera.
    pub fn world_to_screen(&self, world: [f32; 2]) -> [f32; 2] {
        world_to_screen_raw(self.position, self.zoom, self.viewport, world)
    }

    /// Pans the target camera so the map follows a screen-space drag delta (`+x` right, `+y` down).
    pub fn pan_screen_delta(&mut self, delta_px: [f32; 2]) {
        if !delta_px[0].is_finite() || !delta_px[1].is_finite() {
            return;
        }
        self.glide_rate = None;
        let z = self.target_zoom.max(1e-5);
        self.target_position[0] -= delta_px[0] / z;
        self.target_position[1] += delta_px[1] / z;
        self.clamp_targets();
    }

    /// Pans the target camera from directional input (`+x` east, `+y` north).
    pub fn pan_keyboard(&mut self, dir: [f32; 2], dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let len = (dir[0] * dir[0] + dir[1] * dir[1]).sqrt();
        if len <= 1e-6 || !len.is_finite() {
            return;
        }
        self.glide_rate = None;
        let norm = if len > 1.0 { 1.0 / len } else { 1.0 };
        let speed_world = DEFAULT_PAN_SPEED_PX / self.target_zoom.max(1e-5);
        self.target_position[0] += dir[0] * norm * speed_world * dt;
        self.target_position[1] += dir[1] * norm * speed_world * dt;
        self.clamp_targets();
    }

    /// Zooms the target camera by `factor` while keeping the world point under `cursor_px` fixed.
    pub fn zoom_at(&mut self, cursor_px: [f32; 2], factor: f32) {
        if !factor.is_finite() || factor <= 0.0 || !cursor_px[0].is_finite() || !cursor_px[1].is_finite() {
            return;
        }
        self.glide_rate = None;
        let anchor = screen_to_world_raw(self.target_position, self.target_zoom, self.viewport, cursor_px);
        let new_zoom = (self.target_zoom * factor).clamp(self.min_zoom(), self.max_zoom());
        let (vp_w, vp_h) = self.vp_size();
        let off_x = cursor_px[0] - vp_w * 0.5;
        let off_y = vp_h * 0.5 - cursor_px[1];
        self.target_zoom = new_zoom;
        self.target_position = [anchor[0] - off_x / new_zoom, anchor[1] - off_y / new_zoom];
        self.clamp_targets();
    }

    /// Applies a two-finger pinch gesture: pans by the midpoint movement and scales around it so
    /// the world point between the fingers stays anchored.
    pub fn pinch(&mut self, prev_a: [f32; 2], prev_b: [f32; 2], curr_a: [f32; 2], curr_b: [f32; 2]) {
        let prev_mid = [(prev_a[0] + prev_b[0]) * 0.5, (prev_a[1] + prev_b[1]) * 0.5];
        let curr_mid = [(curr_a[0] + curr_b[0]) * 0.5, (curr_a[1] + curr_b[1]) * 0.5];
        if !prev_mid[0].is_finite() || !prev_mid[1].is_finite() || !curr_mid[0].is_finite() || !curr_mid[1].is_finite() {
            return;
        }
        self.glide_rate = None;
        let prev_dist = dist(prev_a, prev_b);
        let curr_dist = dist(curr_a, curr_b);
        let anchor = screen_to_world_raw(self.target_position, self.target_zoom, self.viewport, prev_mid);
        let scale = if prev_dist > 1.0 && curr_dist > 1.0 { curr_dist / prev_dist } else { 1.0 };
        let new_zoom = (self.target_zoom * scale).clamp(self.min_zoom(), self.max_zoom());
        let (vp_w, vp_h) = self.vp_size();
        let off_x = curr_mid[0] - vp_w * 0.5;
        let off_y = vp_h * 0.5 - curr_mid[1];
        self.target_zoom = new_zoom;
        self.target_position = [anchor[0] - off_x / new_zoom, anchor[1] - off_y / new_zoom];
        self.clamp_targets();
    }

    /// Advances smooth interpolation toward the target state by `dt` seconds.
    pub fn step(&mut self, dt: f32) {
        if dt <= 0.0 || !dt.is_finite() {
            return;
        }
        let rate = self.glide_rate.unwrap_or(SMOOTH_RATE);
        let alpha = 1.0 - (-rate * dt).exp();
        let log_cur = self.zoom.max(1e-5).ln();
        let log_tgt = self.target_zoom.max(1e-5).ln();
        let mut arrived = true;
        if (log_tgt - log_cur).abs() <= ZOOM_EPS {
            self.zoom = self.target_zoom;
        } else {
            self.zoom = (log_cur + (log_tgt - log_cur) * alpha).exp();
            arrived = false;
        }
        for i in 0..2 {
            let delta = self.target_position[i] - self.position[i];
            if delta.abs() <= POS_EPS {
                self.position[i] = self.target_position[i];
            } else {
                self.position[i] += delta * alpha;
                arrived = false;
            }
        }
        if arrived {
            self.glide_rate = None;
        }
        self.clamp_current();
    }

    /// Checks that current and target states are finite and within zoom and map bounds.
    pub fn is_valid(&self) -> bool {
        let min_z = self.min_zoom();
        let max_z = self.max_zoom();
        let eps = 1e-3;
        let check = |pos: [f32; 2], zoom: f32| {
            if !pos[0].is_finite() || !pos[1].is_finite() || !zoom.is_finite() {
                return false;
            }
            if zoom < min_z - eps || zoom > max_z + eps {
                return false;
            }
            let clamped = self.clamp_pos(pos, zoom);
            (pos[0] - clamped[0]).abs() <= eps && (pos[1] - clamped[1]).abs() <= eps
        };
        check(self.position, self.zoom) && check(self.target_position, self.target_zoom)
    }

    fn map_size(&self) -> (f32, f32) {
        ((self.bounds[2] - self.bounds[0]).max(1e-3), (self.bounds[3] - self.bounds[1]).max(1e-3))
    }

    fn vp_size(&self) -> (f32, f32) {
        (self.viewport.0.max(1) as f32, self.viewport.1.max(1) as f32)
    }

    fn clamp_pos(&self, pos: [f32; 2], zoom: f32) -> [f32; 2] {
        let (vp_w, vp_h) = self.vp_size();
        let z = zoom.max(1e-5);
        let half_w = vp_w * 0.5 / z;
        let half_h = vp_h * 0.5 / z;
        let center = self.map_center();
        let clamp_axis = |v: f32, min: f32, max: f32, half: f32, c: f32| {
            if half * 2.0 >= max - min { c } else { v.clamp(min + half, max - half) }
        };
        [
            clamp_axis(pos[0], self.bounds[0], self.bounds[2], half_w, center[0]),
            clamp_axis(pos[1], self.bounds[1], self.bounds[3], half_h, center[1]),
        ]
    }

    fn clamp_targets(&mut self) {
        self.target_zoom = self.target_zoom.clamp(self.min_zoom(), self.max_zoom());
        self.target_position = self.clamp_pos(self.target_position, self.target_zoom);
    }

    fn clamp_current(&mut self) {
        self.zoom = self.zoom.clamp(self.min_zoom(), self.max_zoom());
        self.position = self.clamp_pos(self.position, self.zoom);
    }
}

fn sanitize_bounds(bounds: [f32; 4]) -> [f32; 4] {
    if !bounds.iter().all(|v| v.is_finite()) {
        return [-1.0, -1.0, 1.0, 1.0];
    }
    let min_x = bounds[0].min(bounds[2]);
    let max_x = bounds[0].max(bounds[2]).max(min_x + 1e-3);
    let min_y = bounds[1].min(bounds[3]);
    let max_y = bounds[1].max(bounds[3]).max(min_y + 1e-3);
    [min_x, min_y, max_x, max_y]
}

fn screen_to_world_raw(pos: [f32; 2], zoom: f32, viewport: (u32, u32), screen: [f32; 2]) -> [f32; 2] {
    let vp_w = viewport.0.max(1) as f32;
    let vp_h = viewport.1.max(1) as f32;
    let z = zoom.max(1e-5);
    [pos[0] + (screen[0] - vp_w * 0.5) / z, pos[1] + (vp_h * 0.5 - screen[1]) / z]
}

fn world_to_screen_raw(pos: [f32; 2], zoom: f32, viewport: (u32, u32), world: [f32; 2]) -> [f32; 2] {
    let vp_w = viewport.0.max(1) as f32;
    let vp_h = viewport.1.max(1) as f32;
    [vp_w * 0.5 + (world[0] - pos[0]) * zoom, vp_h * 0.5 + (pos[1] - world[1]) * zoom]
}

fn dist(a: [f32; 2], b: [f32; 2]) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORLD: [f32; 4] = [-2048.0, -1024.0, 2048.0, 1024.0];

    fn approx(a: f32, b: f32, eps: f32) -> bool {
        (a - b).abs() <= eps
    }

    #[test]
    fn fits_whole_world_and_clamps_zoom_limits() {
        let mut cam = MapCamera::new(WORLD, (1280, 720));
        assert!(cam.is_valid());
        assert!(approx(cam.zoom, 1280.0 / 4096.0, 1e-5));
        assert_eq!(cam.position, [0.0, 0.0]);

        // Zooming out past min_zoom stops at min_zoom and stays centered.
        cam.zoom_at([200.0, 100.0], 0.1);
        cam.snap();
        assert!(approx(cam.zoom, cam.min_zoom(), 1e-5));
        assert_eq!(cam.position, [0.0, 0.0]);

        // Zooming in past max_zoom stops at max_zoom.
        cam.zoom_at([640.0, 360.0], 10_000.0);
        cam.snap();
        assert!(approx(cam.zoom, cam.max_zoom(), 1e-4));
        assert!(cam.is_valid());
    }

    #[test]
    fn zoom_at_cursor_keeps_world_point_under_cursor() {
        let mut cam = MapCamera::new(WORLD, (1000, 500));
        // Start slightly zoomed in so clamping doesn't pin the center during zoom.
        cam.zoom_at([500.0, 250.0], 4.0);
        cam.snap();
        let cursor = [730.0, 160.0];
        let before = cam.screen_to_world(cursor);
        cam.zoom_at(cursor, 1.5);
        cam.snap();
        let after = cam.screen_to_world(cursor);
        assert!(approx(before[0], after[0], 1e-2), "{before:?} vs {after:?}");
        assert!(approx(before[1], after[1], 1e-2), "{before:?} vs {after:?}");
        assert!(cam.is_valid());
    }

    #[test]
    fn screen_and_world_round_trip() {
        let mut cam = MapCamera::new(WORLD, (1280, 720));
        cam.zoom_at([640.0, 360.0], 3.0);
        cam.pan_screen_delta([-120.0, 80.0]);
        cam.snap();
        for s in [[0.0, 0.0], [640.0, 360.0], [100.0, 620.0], [1279.0, 719.0]] {
            let w = cam.screen_to_world(s);
            let back = cam.world_to_screen(w);
            assert!(approx(s[0], back[0], 1e-2) && approx(s[1], back[1], 1e-2), "{s:?} -> {back:?}");
        }
    }

    #[test]
    fn drag_and_keyboard_pan_follow_directions_and_bounds() {
        let mut cam = MapCamera::new(WORLD, (1000, 500));
        cam.zoom_at([500.0, 250.0], 4.0);
        cam.snap();
        let start = cam.position;

        // Drag right and down -> camera moves west (-x) and north (+y).
        cam.pan_screen_delta([100.0, 50.0]);
        cam.snap();
        assert!(cam.position[0] < start[0]);
        assert!(cam.position[1] > start[1]);

        // WASD east moves camera east (+x).
        let mid = cam.position;
        cam.pan_keyboard([1.0, 0.0], 0.5);
        cam.snap();
        assert!(cam.position[0] > mid[0]);
        assert!(approx(cam.position[1], mid[1], 1e-4));

        // Slamming far beyond east/north clamps strictly inside map bounds.
        cam.pan_keyboard([1.0, 1.0], 1000.0);
        cam.snap();
        assert!(cam.is_valid());
        let corner = cam.screen_to_world([1000.0, 0.0]);
        assert!(approx(corner[0], WORLD[2], 1e-2));
        assert!(approx(corner[1], WORLD[3], 1e-2));
    }

    #[test]
    fn pinch_zooms_and_pans_around_midpoint() {
        let mut cam = MapCamera::new(WORLD, (1000, 500));
        cam.zoom_at([500.0, 250.0], 4.0);
        cam.snap();
        let prev_a = [400.0, 250.0];
        let prev_b = [600.0, 250.0];
        let prev_mid = [500.0, 250.0];
        let world_at_prev_mid = cam.screen_to_world(prev_mid);

        // Spread fingers 2x and shift right by 40 px.
        let curr_a = [340.0, 250.0];
        let curr_b = [740.0, 250.0];
        let curr_mid = [540.0, 250.0];
        let z0 = cam.zoom;
        cam.pinch(prev_a, prev_b, curr_a, curr_b);
        cam.snap();
        assert!(approx(cam.zoom, z0 * 2.0, 1e-4));
        let world_at_curr_mid = cam.screen_to_world(curr_mid);
        assert!(approx(world_at_prev_mid[0], world_at_curr_mid[0], 1e-2));
        assert!(approx(world_at_prev_mid[1], world_at_curr_mid[1], 1e-2));
    }

    #[test]
    fn smoothing_converges_and_resize_stays_valid() {
        let mut cam = MapCamera::new(WORLD, (1280, 720));
        cam.zoom_at([640.0, 360.0], 5.0);
        cam.pan_screen_delta([-400.0, -200.0]);
        let before = cam.position;
        cam.step(1.0 / 60.0);
        assert!(cam.position[0] > before[0] && cam.zoom > cam.min_zoom());
        assert!(cam.zoom < cam.target_zoom);
        for _ in 0..120 {
            cam.step(1.0 / 60.0);
        }
        assert!(approx(cam.zoom, cam.target_zoom, 1e-3));
        assert!(approx(cam.position[0], cam.target_position[0], 1e-2));
        assert!(cam.is_valid());

        // Resize smaller, wider, and zero (ignored).
        cam.resize((0, 0));
        assert!(cam.is_valid());
        cam.resize((400, 900));
        assert!(cam.is_valid());
        cam.resize((2560, 400));
        assert!(cam.is_valid());
    }

    #[test]
    fn frame_bounds_and_focus_point_glide_smoothly_and_cap_tiny_states() {
        let mut cam = MapCamera::new(WORLD, (1280, 720));
        let start_z = cam.zoom;
        cam.frame_bounds([200.0, 100.0, 400.0, 220.0], 1.6);
        assert!(approx(cam.zoom, start_z, 1e-5), "frame_bounds must glide instead of snapping");
        assert!(cam.target_zoom > start_z);
        cam.step(1.0 / 60.0);
        assert!(cam.zoom > start_z && cam.zoom < cam.target_zoom);
        for _ in 0..180 {
            cam.step(1.0 / 60.0);
        }
        assert!(approx(cam.position[0], 300.0, 0.5));
        assert!(approx(cam.position[1], 160.0, 0.5));
        assert!(approx(cam.zoom, cam.target_zoom, 1e-2));

        // Tiny country is capped below max closeup zoom so neighbours stay visible.
        cam.frame_bounds([0.0, 0.0, 1.0, 1.0], 1.6);
        assert!(cam.target_zoom <= cam.min_zoom() * MAX_FRAME_ZOOM_FACTOR + 1e-3);

        // focus_point does not zoom out when already closer.
        cam.zoom_at([640.0, 360.0], 8.0);
        cam.snap();
        let close_z = cam.zoom;
        cam.focus_point([-300.0, 100.0]);
        assert!(approx(cam.target_zoom, close_z, 1e-4));
        assert!(approx(cam.target_position[0], -300.0, 1.0));
    }
}
