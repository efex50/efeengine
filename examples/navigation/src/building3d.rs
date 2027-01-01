//! The "3D building" scene: a small two-floor house described as closed solids and baked from
//! their triangles by the 3D ground baker.
//!
//! The ground floor is 14 x 12 m with walls on the back and left sides. An upper floor in two parts
//! (joined by a bridge over the ground floor) is reached by stairs on the left and by a ramp on the
//! right. An inner wall has a 1.1 m door and a 0.5 m slit, and a beam hangs at 1.5 m.
//!
//! World axes: `+Y` is up, `-Z` is the back of the building. The same solid list gives the bake
//! triangles, the drawn edges and the mouse picking.

use efeengine_core::math::{Vec3, vec3};
use efeengine_navigation::{
    AgentProfile, BakeBudget, BakeConfig, BakeError, BakeInput, BakeJob, BakeLimits, BakeProgress, BakedMap, GroundBakeSettings,
    GroundInput, Triangle3,
};

/// Horizontal cell size of the bake.
pub const CELL_SIZE: f32 = 0.125;
/// Vertical cell height of the bake.
pub const CELL_HEIGHT: f32 = 0.03125;

/// Height of the upper floor and of the bridge.
pub const UPPER_Y: f32 = 3.0;
/// Thickness of the upper floor, the bridge and the beam.
pub const SLAB: f32 = 0.2;
/// Underside of the beam, lower than the agent.
pub const BEAM_Y: f32 = 1.5;
/// Number of stair steps.
pub const STEPS: u8 = 12;
/// Rise of one step.
pub const STEP_RISE: f32 = 0.25;
/// Depth of one step.
pub const STEP_TREAD: f32 = 0.35;
/// Front edge of the upper floor (stairs and ramp start here).
pub const UPPER_FRONT_Z: f32 = -3.5;
/// Horizontal length of the ramp (26.6 degrees for a 3 m rise).
pub const RAMP_RUN: f32 = 6.0;
/// Near and far face of the inner wall.
pub const INNER_WALL_Z: [f32; 2] = [3.75, 4.0];
/// Left and right side of the 1.1 m door in the inner wall.
pub const DOOR_X: [f32; 2] = [-1.0, 0.1];
/// Left and right side of the 0.5 m slit in the inner wall (too narrow for the agent).
pub const SLIT_X: [f32; 2] = [2.0, 2.5];

/// Which piece of the building a solid belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    /// Ground floor slab.
    Ground,
    /// Outer wall.
    Wall,
    /// Upper floor slab.
    UpperFloor,
    /// Bridge between the two upper floor slabs.
    Bridge,
    /// One stair step.
    Stairs,
    /// The ramp.
    Ramp,
    /// Inner wall with the door and the slit.
    InnerWall,
    /// Beam at head height.
    Beam,
}

impl Part {
    /// Navigation area of the part's triangles (only changes the drawn colour).
    pub const fn area(self) -> u8 {
        match self {
            Self::Stairs => 2,
            Self::Ramp => 3,
            _ => 0,
        }
    }

    /// `true` for parts an agent is meant to stand on.
    pub const fn is_floor(self) -> bool {
        matches!(self, Self::Ground | Self::UpperFloor | Self::Bridge | Self::Stairs | Self::Ramp)
    }
}

/// Shape of a [`Solid`] inside its `min..max` box.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    /// The whole box.
    Box,
    /// A wedge: its top falls from `max.y` at `min.z` to `min.y` at `max.z`.
    Wedge,
}

/// One closed convex solid of the building.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Solid {
    /// Piece of the building.
    pub part: Part,
    /// Box or wedge.
    pub shape: Shape,
    /// Lowest corner.
    pub min: Vec3,
    /// Highest corner.
    pub max: Vec3,
}

/// A box over `x0..x1`, `y0..y1`, `z0..z1`.
pub fn cuboid(part: Part, x: [f32; 2], y: [f32; 2], z: [f32; 2]) -> Solid {
    Solid { part, shape: Shape::Box, min: vec3(x[0], y[0], z[0]), max: vec3(x[1], y[1], z[1]) }
}

/// A wedge over `x0..x1`, `z0..z1`, high (`y[1]`) at `z0` and low (`y[0]`) at `z1`.
pub fn wedge(part: Part, x: [f32; 2], y: [f32; 2], z: [f32; 2]) -> Solid {
    Solid { shape: Shape::Wedge, ..cuboid(part, x, y, z) }
}

/// Faces of a box, each counter-clockwise seen from outside.
fn box_faces(a: Vec3, b: Vec3) -> Vec<Vec<Vec3>> {
    // Counter-clockwise seen from above.
    let ring = |y: f32| [vec3(a.x, y, b.z), vec3(b.x, y, b.z), vec3(b.x, y, a.z), vec3(a.x, y, a.z)];
    let (low, high) = (ring(a.y), ring(b.y));
    let mut faces = vec![high.to_vec(), vec![low[3], low[2], low[1], low[0]]];
    faces.extend((0..4).map(|i| {
        let j = (i + 1) % 4;
        vec![low[i], low[j], high[j], high[i]]
    }));
    faces
}

/// Faces of a wedge, each counter-clockwise seen from outside.
fn wedge_faces(a: Vec3, b: Vec3) -> Vec<Vec<Vec3>> {
    let (back_left, back_right) = (vec3(a.x, a.y, a.z), vec3(b.x, a.y, a.z));
    let (top_left, top_right) = (vec3(a.x, b.y, a.z), vec3(b.x, b.y, a.z));
    let (front_left, front_right) = (vec3(a.x, a.y, b.z), vec3(b.x, a.y, b.z));
    vec![
        vec![back_left, back_right, front_right, front_left],
        vec![front_left, front_right, top_right, top_left],
        vec![back_left, top_left, top_right, back_right],
        vec![back_left, front_left, top_left],
        vec![back_right, top_right, front_right],
    ]
}

impl Solid {
    /// Outward faces (quads and triangles).
    pub fn faces(&self) -> Vec<Vec<Vec3>> {
        match self.shape {
            Shape::Box => box_faces(self.min, self.max),
            Shape::Wedge => wedge_faces(self.min, self.max),
        }
    }

    /// Faces split into triangles.
    pub fn triangles(&self) -> Vec<[Vec3; 3]> {
        self.faces().iter().flat_map(|f| (1..f.len() - 1).map(|i| [f[0], f[i], f[i + 1]])).collect()
    }

    /// Each edge of the solid once (without the triangle diagonals).
    pub fn edges(&self) -> Vec<[Vec3; 2]> {
        let mut edges: Vec<[Vec3; 2]> = Vec::new();
        for face in self.faces() {
            for i in 0..face.len() {
                let (a, b) = (face[i], face[(i + 1) % face.len()]);
                if !edges.iter().any(|&[c, d]| (c, d) == (a, b) || (c, d) == (b, a)) {
                    edges.push([a, b]);
                }
            }
        }
        edges
    }

    /// Height of the top of this solid above or below `(x, z)`, if `(x, z)` is over it.
    pub fn top_at(&self, x: f32, z: f32) -> Option<f32> {
        if x < self.min.x || x > self.max.x || z < self.min.z || z > self.max.z {
            return None;
        }
        Some(match self.shape {
            Shape::Box => self.max.y,
            Shape::Wedge => self.max.y - (z - self.min.z) / (self.max.z - self.min.z) * (self.max.y - self.min.y),
        })
    }
}

/// All solids of the building. Solids may touch and never leave a gap between each other.
pub fn solids() -> Vec<Solid> {
    let upper = [UPPER_Y - SLAB, UPPER_Y];
    let mut s = vec![
        cuboid(Part::Ground, [-7.0, 7.0], [-0.3, 0.0], [-6.0, 6.0]),
        cuboid(Part::Wall, [-7.0, 7.0], [0.0, 1.0], [-6.0, -5.8]),
        cuboid(Part::Wall, [-7.0, -6.8], [0.0, 1.0], [-5.8, 6.0]),
        cuboid(Part::UpperFloor, [-7.0, -2.0], upper, [-6.0, UPPER_FRONT_Z]),
        cuboid(Part::UpperFloor, [3.5, 7.0], upper, [-6.0, UPPER_FRONT_Z]),
        cuboid(Part::Bridge, [-2.0, 3.5], upper, [-5.25, -3.75]),
        wedge(Part::Ramp, [5.0, 7.0], [0.0, UPPER_Y], [UPPER_FRONT_Z, UPPER_FRONT_Z + RAMP_RUN]),
        cuboid(Part::Beam, [-4.0, -1.5], [BEAM_Y, BEAM_Y + SLAB], [1.4, 2.0]),
    ];
    // Steps side by side, the highest one against the upper floor.
    for step in 0..STEPS {
        let front = UPPER_FRONT_Z + STEP_TREAD * f32::from(STEPS - step);
        s.push(cuboid(Part::Stairs, [-6.8, -5.3], [0.0, STEP_RISE * f32::from(step + 1)], [front - STEP_TREAD, front]));
    }
    for x in [[-6.8, DOOR_X[0]], [DOOR_X[1], SLIT_X[0]], [SLIT_X[1], 7.0]] {
        s.push(cuboid(Part::InnerWall, x, [0.0, 1.2], INNER_WALL_Z));
    }
    s
}

/// Bake input of `solids` for the default ground agent.
pub fn input(solids: &[Solid]) -> GroundInput {
    let mut triangles = Vec::new();
    for solid in solids {
        for [a, b, c] in solid.triangles() {
            let id = triangles.len() as u64 + 1;
            triangles.push(Triangle3::new(a, b, c, solid.part.area(), id));
        }
    }
    let settings = GroundBakeSettings::new(AgentProfile::ground_default()).with_cell_sizes(CELL_SIZE, CELL_HEIGHT);
    GroundInput::new(triangles, settings)
}

/// Bake `solids` in one go.
pub fn bake(solids: &[Solid]) -> Result<BakedMap, BakeError> {
    // `top_down` only supplies the quantizer and revision here; 3D settings live in the input.
    let config = BakeConfig::top_down(AgentProfile::ground_default().radius);
    let mut job = BakeJob::new(BakeInput::Ground3D(input(solids)), config, BakeLimits::default())?;
    loop {
        if let BakeProgress::Complete(map) = job.step(BakeBudget::unlimited())? {
            return Ok(map);
        }
    }
}

/// First point where the ray meets the outside of a solid of the building (for mouse picking).
pub fn pick(origin: Vec3, direction: Vec3) -> Option<Vec3> {
    let mut best: Option<f32> = None;
    for solid in solids() {
        for [a, b, c] in solid.triangles() {
            let (ab, ac) = (b - a, c - a);
            let p = direction.cross(ac);
            let det = ab.dot(p);
            // Front faces only.
            if det <= 1e-6 {
                continue;
            }
            let s = origin - a;
            let u = s.dot(p) / det;
            let q = s.cross(ab);
            let v = direction.dot(q) / det;
            let t = ac.dot(q) / det;
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && t >= 0.0 && best.is_none_or(|best| t < best) {
                best = Some(t);
            }
        }
    }
    best.map(|t| origin + direction * t)
}
