//! The fixture list shared by `compare_ours` and `perf_ours`.

use crate::fixtures;
use crate::types::{BakeSpec, MeshData};

/// One fixture with its agent settings and the limits `compare_ours` bakes it with.
pub struct Case {
    pub name: &'static str,
    pub mesh: MeshData,
    pub spec: BakeSpec,
    pub max_cells: usize,
    pub max_scratch: u64,
}

impl Case {
    fn new(name: &'static str, mesh: MeshData, spec: BakeSpec) -> Self {
        Self { name, mesh, spec, max_cells: 262_144, max_scratch: 64 * 1024 * 1024 }
    }
}

/// Fixtures of the differential comparison.
pub fn compare_cases() -> Vec<Case> {
    let indoor = BakeSpec::indoor();
    let terrain = BakeSpec::terrain();
    let mut huge = Case::new("huge_single_tri_100m", fixtures::huge_single_tri(), terrain);
    huge.max_cells = 512_000;
    huge.max_scratch = 128 * 1024 * 1024;
    vec![
        Case::new("flat_obstacles", fixtures::flat_obstacles(), indoor),
        Case::new("slopes", fixtures::slopes(), indoor),
        Case::new("stairs", fixtures::stairs(), indoor),
        Case::new("two_storeys", fixtures::two_storeys(), indoor),
        Case::new("two_storeys_unconnected", fixtures::two_storeys_unconnected(), indoor),
        Case::new("low_ceiling", fixtures::low_ceiling(), indoor),
        Case::new("narrow_doors", fixtures::narrow_doors(), indoor),
        Case::new("tile_diagonal_corridor", fixtures::tile_diagonal_corridor(), indoor),
        Case::new("pathological_tile_8m", fixtures::pathological_tile(), indoor),
        Case::new("terrain_64m_cs0.25", fixtures::terrain(64.0, 1.0), terrain),
        huge,
    ]
}

/// Fixtures of the performance run: the comparison list and the two large terrains.
pub fn perf_cases() -> Vec<Case> {
    let terrain = BakeSpec::terrain();
    let mut cases = compare_cases();
    cases.push(Case::new("terrain_128m_cs0.25", fixtures::terrain(128.0, 1.0), terrain));
    cases.push(Case::new("terrain_256m_cs0.25", fixtures::terrain(256.0, 1.0), terrain));
    cases
}
