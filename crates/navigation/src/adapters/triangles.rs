use efeengine_core::math::Vec3;

use super::error::{AdapterError, SkipReason};
use super::gather::{Next, Origin, Record, canonical_zero, hash_point};

/// A world-space, counter-clockwise triangle with an area and stable source ID.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NavTriangle {
    /// Positions in world units. The cross product of successive edges gives the outward normal.
    pub vertices: [Vec3; 3],
    /// Area in `0..32`.
    pub area: u8,
    /// Game-assigned or content-derived source ID.
    pub source_id: u64,
}

impl Record for NavTriangle {
    fn set_source_id(&mut self, id: u64) {
        self.source_id = id;
    }
}

pub(super) fn triangle(mut vertices: [Vec3; 3], origin: Origin) -> Result<Next<NavTriangle>, AdapterError> {
    if !vertices.iter().all(|p| p.is_finite()) {
        return Err(origin.error(SkipReason::Invalid("non-finite triangle")));
    }
    let [a, b, c] = vertices.map(|p| p.as_dvec3());
    if (b - a).cross(c - a).length_squared() == 0.0 {
        // Exported meshes often contain a few of these. They cover nothing, and refusing the whole
        // source for them would remove a wall from the map.
        return Ok(Next::Pending);
    }
    vertices = vertices.map(|p| Vec3::from_array(canonical_zero(p.to_array())));
    // Preserve winding while making cyclic permutations identical.
    let cmp = |a: Vec3, b: Vec3| a.x.total_cmp(&b.x).then(a.y.total_cmp(&b.y)).then(a.z.total_cmp(&b.z));
    let mut first = 0;
    for i in 1..3 {
        if cmp(vertices[i], vertices[first]).is_lt() {
            first = i;
        }
    }
    vertices.rotate_left(first);
    let area = origin.selection.area;
    let mut hash = blake3::Hasher::new();
    hash.update(&[area]);
    for point in vertices {
        hash_point(&mut hash, point.to_array());
    }
    Ok(Next::Record(NavTriangle { vertices, area, source_id: 0 }, *hash.finalize().as_bytes(), 3, true))
}
