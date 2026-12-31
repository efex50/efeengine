//! Procedurally generated 3D fixtures covering WP2 and section 18.3.

use crate::types::MeshData;

/// G01 + obstacles: 20 x 20 m flat floor with three solid box obstacles.
pub fn flat_obstacles() -> MeshData {
    let mut m = MeshData::default();
    m.add_floor_slab(0.0, 0.0, 20.0, 20.0, 0.0, 0.25);
    m.add_box(4.0, 0.0, 4.0, 6.0, 2.5, 6.0);
    m.add_box(10.0, 0.0, 8.0, 13.0, 2.5, 11.0);
    m.add_box(14.0, 0.0, 3.0, 16.0, 2.5, 7.0);
    m
}

/// Slope angles tested around the 45-degree limit (G05).
pub const SLOPE_ANGLES_DEG: [f32; 6] = [30.0, 40.0, 44.0, 46.0, 50.0, 55.0];

/// Separate lanes for each slope angle: south platform -> ramp (rising +Z) -> north platform.
/// Lane `i` spans X in `[i * 5.0, i * 5.0 + 3.0]`.
pub fn slopes() -> MeshData {
    let mut m = MeshData::default();
    let run = 4.0_f32;
    for (i, &deg) in SLOPE_ANGLES_DEG.iter().enumerate() {
        let x0 = i as f32 * 5.0;
        let x1 = x0 + 3.0;
        let rise = run * deg.to_radians().tan();
        // South landing
        m.add_floor_slab(x0, 0.0, x1, 3.0, 0.0, 0.25);
        // Ramp
        m.add_ramp_z(x0, x1, 3.0, 3.0 + run, 0.0, rise);
        // North landing
        m.add_floor_slab(x0, 3.0 + run, x1, 3.0 + run + 3.0, rise, 0.25);
    }
    m
}

/// G09 (20-step staircase), G06 (0.25 m and 0.45 m steps), and G07 (0.05 m narrow curb).
/// Lanes in X:
/// - `[0, 3]`: 20-step staircase (0.25 m rise, 0.40 m tread -> y = 5.0 at z = 11.0)
/// - `[5, 8]`: single 0.25 m step (expected connected)
/// - `[10, 13]`: single 0.45 m step (expected blocked for max_step = 0.35 m)
/// - `[15, 18]`: 0.05 m wide, 0.25 m tall curb across z in [4.0, 4.05] (G07)
pub fn stairs() -> MeshData {
    let mut m = MeshData::default();
    // Lane 0: 20-step staircase
    m.add_floor_slab(0.0, 0.0, 3.0, 3.0, 0.0, 0.25);
    m.add_staircase_z(0.0, 3.0, 3.0, 0.0, 20, 0.25, 0.40);
    m.add_floor_slab(0.0, 11.0, 3.0, 14.0, 5.0, 0.25);

    // Lane 1: single 0.25 m step
    m.add_floor_slab(5.0, 0.0, 8.0, 3.0, 0.0, 0.25);
    m.add_floor_slab(5.0, 3.0, 8.0, 6.0, 0.25, 0.50);

    // Lane 2: single 0.45 m step
    m.add_floor_slab(10.0, 0.0, 13.0, 3.0, 0.0, 0.25);
    m.add_floor_slab(10.0, 3.0, 13.0, 6.0, 0.45, 0.70);

    // Lane 3: narrow 0.05 m curb (0.25 m tall)
    m.add_floor_slab(15.0, 0.0, 18.0, 8.0, 0.0, 0.25);
    m.add_box(15.0, 0.0, 4.0, 18.0, 0.25, 4.05);
    m
}

/// Two stacked 12 x 12 m storeys at y = 0 and y = 4.0 connected only by a 16-step exterior staircase.
/// Staircase occupies x in [12.5, 15.0], z in [2.0, 8.4], rising along +Z from y = 0 to y = 4.0.
pub fn two_storeys() -> MeshData {
    let mut m = MeshData::default();
    // Ground floor (y = 0)
    m.add_floor_slab(0.0, 0.0, 12.0, 12.0, 0.0, 0.25);
    // Upper floor (y = 4.0) directly above ground floor
    m.add_floor_slab(0.0, 0.0, 12.0, 12.0, 4.0, 0.25);
    // Ground landing to stair base
    m.add_floor_slab(12.0, 0.0, 15.5, 2.5, 0.0, 0.25);
    // 16 steps * 0.25 m rise = 4.0 m; tread = 0.40 m -> z = 2.5..8.9
    m.add_staircase_z(12.5, 15.0, 2.5, 0.0, 16, 0.25, 0.40);
    // Upper landing connecting stair top back to upper floor
    m.add_floor_slab(12.0, 8.9, 15.5, 12.0, 4.0, 0.25);
    m
}

/// G08: bridge at y = 4.0 directly over floor at y = 0.0, with zero stairs.
pub fn two_storeys_unconnected() -> MeshData {
    let mut m = MeshData::default();
    m.add_floor_slab(0.0, 0.0, 12.0, 12.0, 0.0, 0.25);
    m.add_floor_slab(2.0, 4.0, 10.0, 8.0, 4.0, 0.25);
    m
}

/// Door heights tested in `low_ceiling` (G04) against standing height 1.80 m.
pub const DOOR_HEIGHTS: [f32; 4] = [1.40, 1.60, 1.79, 2.00];

/// Four isolated chambers behind a dividing wall with varying doorway headroom.
/// South hall: z in [0, 4]; wall: z in [4.0, 4.6]; north chambers: z in [4.6, 8.0].
pub fn low_ceiling() -> MeshData {
    let mut m = MeshData::default();
    let chamber_w = 4.0_f32;
    let total_w = chamber_w * DOOR_HEIGHTS.len() as f32;
    m.add_floor_slab(0.0, 0.0, total_w, 8.0, 0.0, 0.25);
    let wall_h = 3.0_f32;
    for (i, &dh) in DOOR_HEIGHTS.iter().enumerate() {
        let x0 = i as f32 * chamber_w;
        let x1 = x0 + chamber_w;
        let dx0 = x0 + 1.0;
        let dx1 = x0 + 3.0;
        // Side divider wall extending north
        m.add_box(x0, 0.0, 4.0, x0 + 0.3, wall_h, 8.0);
        // Wall left and right of doorway
        m.add_box(x0, 0.0, 4.0, dx0, wall_h, 4.6);
        m.add_box(dx1, 0.0, 4.0, x1, wall_h, 4.6);
        // Lintel above doorway
        m.add_box(dx0, dh, 4.0, dx1, wall_h, 4.6);
    }
    m.add_box(total_w - 0.3, 0.0, 4.0, total_w, wall_h, 8.0);
    m
}

/// Door widths tested in `narrow_doors` (G02/G03) against agent radius 0.35 m (diameter 0.70 m).
pub const DOOR_WIDTHS: [f32; 5] = [0.60, 0.70, 0.80, 1.00, 1.20];

/// Five isolated chambers behind a dividing wall with varying doorway widths.
/// South hall: z in [0, 4]; wall: z in [4.0, 4.6]; north chambers: z in [4.6, 8.0].
pub fn narrow_doors() -> MeshData {
    let mut m = MeshData::default();
    let chamber_w = 4.0_f32;
    let total_w = chamber_w * DOOR_WIDTHS.len() as f32;
    m.add_floor_slab(0.0, 0.0, total_w, 8.0, 0.0, 0.25);
    let wall_h = 2.6_f32;
    for (i, &dw) in DOOR_WIDTHS.iter().enumerate() {
        let x0 = i as f32 * chamber_w;
        let x1 = x0 + chamber_w;
        let cx = 0.5 * (x0 + x1);
        let dx0 = cx - 0.5 * dw;
        let dx1 = cx + 0.5 * dw;
        // Divider wall separating north chambers
        m.add_box(x0, 0.0, 4.0, x0 + 0.3, wall_h, 8.0);
        // Wall left and right of doorway
        m.add_box(x0, 0.0, 4.0, dx0, wall_h, 4.6);
        m.add_box(dx1, 0.0, 4.0, x1, wall_h, 4.6);
        // Lintel above doorway (plenty of headroom)
        m.add_box(dx0, 2.2, 4.0, dx1, wall_h, 4.6);
    }
    m.add_box(total_w - 0.3, 0.0, 4.0, total_w, wall_h, 8.0);
    m
}

/// Deterministic rolling terrain with scattered box obstacles.
pub fn terrain(size: f32, grid_step: f32) -> MeshData {
    let mut m = MeshData::default();
    let n = (size / grid_step).round() as usize;
    let height_at = |x: f32, z: f32| -> f32 { (x * 0.08).sin() * (z * 0.06).cos() * 2.0 + ((x + z) * 0.04).sin() * 1.2 };
    let stride = n + 1;
    m.vertices.reserve(stride * stride);
    for iz in 0..=n {
        let z = iz as f32 * grid_step;
        for ix in 0..=n {
            let x = ix as f32 * grid_step;
            m.vertices.push([x, height_at(x, z), z]);
        }
    }
    m.indices.reserve(n * n * 2);
    for iz in 0..n {
        for ix in 0..n {
            let a = (iz * stride + ix) as u32;
            let b = ((iz + 1) * stride + ix) as u32;
            let c = ((iz + 1) * stride + ix + 1) as u32;
            let d = (iz * stride + ix + 1) as u32;
            // CCW viewed from +Y
            m.indices.push([a, b, c]);
            m.indices.push([a, c, d]);
        }
    }
    // Add deterministic pillars/obstacles every ~16 m.
    let mut gx = 8.0;
    while gx + 2.0 < size {
        let mut gz = 8.0;
        while gz + 2.0 < size {
            let y = height_at(gx + 1.0, gz + 1.0);
            m.add_box(gx, y - 0.5, gz, gx + 2.0, y + 3.0, gz + 2.0);
            gz += 16.0;
        }
        gx += 16.0;
    }
    m
}

/// G13: diagonal corridor crossing tile boundary `x = 8.0` inside `[0, 16] x [0, 16]`.
pub fn tile_diagonal_corridor() -> MeshData {
    let mut m = MeshData::default();
    m.add_floor_slab(0.0, 0.0, 16.0, 16.0, 0.0, 0.25);
    // Two walls leaving a diagonal corridor around x == z (half-width ~2.0 m).
    for i in 0..8 {
        let s = i as f32 * 2.0;
        if s + 4.0 < 16.0 {
            m.add_box(s, 0.0, s + 3.5, s + 2.0, 2.5, 16.0);
            m.add_box(s + 3.5, 0.0, s, 16.0, 2.5, s + 2.0);
        }
    }
    m
}

/// Pathological 8 x 8 m tile (64 x 64 cells at cs = 0.125): 5 stacked floors, dense pillars and ramps.
pub fn pathological_tile() -> MeshData {
    let mut m = MeshData::default();
    for floor in 0..5 {
        let y = floor as f32 * 2.6;
        m.add_floor_slab(0.0, 0.0, 8.0, 8.0, y, 0.2);
        // 4 x 4 grid of pillars inside the 8 x 8 tile
        for ix in 0..4 {
            for iz in 0..4 {
                let px = 1.0 + ix as f32 * 1.8;
                let pz = 1.0 + iz as f32 * 1.8;
                m.add_box(px, y, pz, px + 0.4, y + 2.4, pz + 0.4);
            }
        }
        if floor < 4 {
            // Sloped connector on one edge
            m.add_ramp_z(0.2, 0.9, 1.0, 6.0, y, y + 2.6);
        }
    }
    m
}

/// Single huge flat triangle covering 100 x 100 m (indivisible rasterize_triangle test).
pub fn huge_single_tri() -> MeshData {
    let mut m = MeshData::default();
    m.add_tri([0.0, 0.0, 0.0], [0.0, 0.0, 100.0], [100.0, 0.0, 0.0]);
    m
}

/// Fixed fixture list for native/wasm parity hashing.
pub fn parity_fixture(id: u32) -> Option<(&'static str, MeshData)> {
    match id {
        0 => Some(("flat_obstacles", flat_obstacles())),
        1 => Some(("slopes", slopes())),
        2 => Some(("stairs", stairs())),
        3 => Some(("two_storeys", two_storeys())),
        4 => Some(("low_ceiling", low_ceiling())),
        5 => Some(("narrow_doors", narrow_doors())),
        _ => None,
    }
}
