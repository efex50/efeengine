//! The scratch estimate and the scratch limit of the ground baker against a counting allocator.
//!
//! Only the thread of the running test is counted, and the tests are serialized. Counted are the
//! requested sizes of every heap allocation, the input triangles included; what the system
//! allocator adds for its own bookkeeping and the stack are not.

#[path = "fixtures/ground3d/mod.rs"]
mod fixture;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::{Mutex, MutexGuard, PoisonError};

use efeengine_core::math::Vec3;
use efeengine_navigation::{
    AgentProfile, BakeConfig, BakeError, BakeKernel, BakeLimits, BakeStage, BakedMap, Ground3DJob, GroundBakeSettings, GroundInput,
    NormalizedTri, Quantizer, Triangle3,
};
use fixture::MeshBuilder;

/// How far the estimate and the limit may be off.
const SLACK: usize = 64 * 1024;
/// Work units of one step.
const STEP_WORK: u64 = 64;
/// Allocations above [`SLACK`] one bake may record.
const BIG: usize = 64;

struct CountingAlloc;

thread_local! {
    static COUNTING: Cell<bool> = const { Cell::new(false) };
    static LIVE: Cell<usize> = const { Cell::new(0) };
    static PEAK: Cell<usize> = const { Cell::new(0) };
    static BIG_SIZES: Cell<[usize; BIG]> = const { Cell::new([0; BIG]) };
    static BIG_COUNT: Cell<usize> = const { Cell::new(0) };
}

fn counting() -> bool {
    COUNTING.try_with(Cell::get).unwrap_or(false)
}

fn grow(bytes: usize) {
    let live = LIVE.get() + bytes;
    LIVE.set(live);
    PEAK.set(PEAK.get().max(live));
}

/// A new block of `size` bytes, or one that grew to it.
fn big(size: usize) {
    if size > SLACK {
        let count = BIG_COUNT.get();
        let mut sizes = BIG_SIZES.get();
        sizes[count.min(BIG - 1)] = size;
        BIG_SIZES.set(sizes);
        BIG_COUNT.set(count + 1);
    }
}

// SAFETY: forwards every call with its arguments to `std::alloc::System`; the counters are
// thread-local `Cell`s without destructors and never allocate.
unsafe impl GlobalAlloc for CountingAlloc {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if counting() {
            grow(layout.size());
            big(layout.size());
        }
        // SAFETY: forwarded with the caller's layout.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        if counting() {
            LIVE.set(LIVE.get().saturating_sub(layout.size()));
        }
        // SAFETY: forwarded with the caller's pointer and layout.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if counting() {
            if new_size > layout.size() {
                // The old and the new block can both be held for a moment.
                grow(new_size);
                big(new_size);
                LIVE.set(LIVE.get().saturating_sub(layout.size()));
            } else {
                LIVE.set(LIVE.get().saturating_sub(layout.size() - new_size));
            }
        }
        // SAFETY: forwarded with the caller's pointer, layout and size.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

static SERIAL: Mutex<()> = Mutex::new(());

fn serial() -> MutexGuard<'static, ()> {
    SERIAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Start counting at zero. Everything freed later must have been allocated after this call.
fn start_counting() {
    LIVE.set(0);
    PEAK.set(0);
    BIG_COUNT.set(0);
    BIG_SIZES.set([0; BIG]);
    COUNTING.set(true);
}

#[derive(Clone, Copy, Debug)]
struct Case {
    name: &'static str,
    mesh: fn() -> Vec<Triangle3>,
    settings: fn() -> GroundBakeSettings,
}

/// The rolling terrain of `tools/nav-eval`: 64 x 64 m, one quad a metre, pillars every 16 m.
fn terrain_mesh() -> Vec<Triangle3> {
    let size = 64.0f32;
    let height = |x: f32, z: f32| (x * 0.08).sin() * (z * 0.06).cos() * 2.0 + ((x + z) * 0.04).sin() * 1.2;
    let point = |x: f32, z: f32| Vec3::new(x, height(x, z), z);
    let mut m = MeshBuilder::new();
    for iz in 0..size as usize {
        for ix in 0..size as usize {
            let (x, z) = (ix as f32, iz as f32);
            m.add_quad(point(x, z), point(x, z + 1.0), point(x + 1.0, z + 1.0), point(x + 1.0, z), 0);
        }
    }
    let mut gx = 8.0;
    while gx + 2.0 < size {
        let mut gz = 8.0;
        while gz + 2.0 < size {
            let y = height(gx + 1.0, gz + 1.0);
            m.add_box(gx, y - 0.5, gz, gx + 2.0, y + 3.0, gz + 2.0);
            gz += 16.0;
        }
        gx += 16.0;
    }
    m.tris
}

fn terrain_settings() -> GroundBakeSettings {
    let profile = AgentProfile { radius: 0.35, height: 1.8, max_step: 0.35, ..AgentProfile::ground_default() };
    GroundBakeSettings::new(profile).with_cell_sizes(0.25, 0.125)
}

fn rough_settings() -> GroundBakeSettings {
    GroundBakeSettings { detail_max_error: 0.0, ..terrain_settings() }
}

/// Five stacked 8 x 8 m floors with pillars and ramps.
fn floors_mesh() -> Vec<Triangle3> {
    let mut m = MeshBuilder::new();
    for floor in 0..5 {
        let y = floor as f32 * 2.6;
        m.add_floor_slab(0.0, 0.0, 8.0, 8.0, y, 0.2);
        for ix in 0..4 {
            for iz in 0..4 {
                let (x, z) = (1.0 + ix as f32 * 1.8, 1.0 + iz as f32 * 1.8);
                m.add_box(x, y, z, x + 0.4, y + 2.4, z + 0.4);
            }
        }
        if floor < 4 {
            m.add_ramp_z(0.2, 0.9, 1.0, 6.0, y, y + 2.6);
        }
    }
    m.tris
}

/// A 40 x 40 m floor of two triangles.
fn flat_mesh() -> Vec<Triangle3> {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 40.0, 40.0, 0.0, 0.0);
    m.tris
}

const TERRAIN: Case = Case { name: "terrain 64 m", mesh: terrain_mesh, settings: terrain_settings };
const FLOORS: Case = Case { name: "five floors 8 m", mesh: floors_mesh, settings: GroundBakeSettings::indoor_default };
/// The same terrain with no merging of heights: many polygons and transitions.
const ROUGH: Case = Case { name: "terrain 64 m, detail error 0", mesh: terrain_mesh, settings: rough_settings };
const FLAT: Case = Case { name: "flat 40 m", mesh: flat_mesh, settings: GroundBakeSettings::indoor_default };

fn open_limits() -> BakeLimits {
    BakeLimits { max_scratch_bytes: 1 << 30, ..BakeLimits::default() }
}

type Sample = (u64, usize, BakeStage);

struct Run {
    result: Result<BakedMap, BakeError>,
    /// Stage of the job when it ended.
    stage: BakeStage,
    peak: usize,
    /// Most bytes one step gave back, the last one included.
    freed: usize,
    /// Estimate and live bytes after each step, and the stage it was in.
    steps: Vec<Sample>,
}

fn bake(case: Case, settings: GroundBakeSettings, limits: BakeLimits, steps: Vec<Sample>) -> Run {
    bake_by(STEP_WORK, case, settings, limits, steps)
}

/// Create the input of `case` and bake it in steps of `work` units, counting from before the input
/// exists. The samples go into `steps`, which is allocated before; none are taken without capacity.
fn bake_by(work: u64, case: Case, settings: GroundBakeSettings, limits: BakeLimits, mut steps: Vec<Sample>) -> Run {
    steps.clear();
    let config = BakeConfig::top_down(0.35).with_quantizer(Quantizer::meters()).with_input_revision(1);
    start_counting();
    let mut triangles = (case.mesh)();
    triangles.shrink_to_fit();
    // The mesh builder's growth is not the baker's.
    PEAK.set(LIVE.get());
    BIG_COUNT.set(0);
    let mut stage = BakeStage::Normalize;
    let mut freed = 0;
    let result = match Ground3DJob::from_raw(GroundInput::new(triangles, settings), config, limits) {
        Err(error) => Err(error),
        Ok(mut job) => loop {
            let before = LIVE.get();
            let step = job.step(work, None);
            freed = freed.max(before.saturating_sub(LIVE.get()));
            stage = job.stats().stage;
            match step {
                Err(error) => break Err(error),
                Ok(Some(map)) => break Ok(map),
                Ok(None) if steps.capacity() == 0 => {}
                Ok(None) => {
                    assert!(steps.len() < steps.capacity(), "{}: more steps than expected", case.name);
                    steps.push((job.stats().scratch_bytes_estimate, LIVE.get(), stage));
                }
            }
        },
    };
    COUNTING.set(false);
    Run { result, stage, peak: PEAK.get(), freed, steps }
}

fn samples() -> Vec<Sample> {
    Vec::with_capacity(1 << 20)
}

#[test]
fn the_estimate_covers_the_live_memory_and_is_not_far_above_the_peak() {
    let _serial = serial();
    for case in [TERRAIN, ROUGH, FLOORS, FLAT] {
        let run = bake(case, (case.settings)(), open_limits(), samples());
        let map = run.result.expect(case.name);
        assert!(map.mesh.region_count() > 0, "{}", case.name);
        let mut worst = 0;
        for (step, &(estimate, live, _)) in run.steps.iter().enumerate() {
            let over = live.saturating_sub(estimate as usize);
            worst = worst.max(over);
            assert!(over <= SLACK, "{}: step {step}: live {live} > estimate {estimate} + {SLACK}", case.name);
        }
        let estimate = run.steps.iter().map(|&(e, ..)| e).max().expect("steps") as usize;
        println!(
            "{}: {} steps, {} regions, {} transitions, largest estimate {estimate}, peak {}, live above estimate at most {worst}",
            case.name,
            run.steps.len(),
            map.mesh.region_count(),
            map.mesh.transitions().len(),
            run.peak
        );
        assert!(estimate <= run.peak + run.peak / 4 + SLACK, "{}: estimate {estimate} vs peak {}", case.name, run.peak);
    }
}

#[test]
fn every_scratch_limit_ends_cleanly_and_is_kept() {
    let _serial = serial();
    let mut buffer = samples();
    let mut stages = Vec::new();
    for case in [TERRAIN, FLOORS] {
        let free = bake(case, (case.settings)(), open_limits(), buffer);
        free.result.expect(case.name);
        let first = free.steps[0].0;
        let largest = free.steps.iter().map(|&(e, ..)| e).max().expect("steps");
        let mut by_stage: Vec<(BakeStage, u64)> = Vec::new();
        for &(estimate, _, stage) in &free.steps {
            match by_stage.iter_mut().find(|(s, _)| *s == stage) {
                Some((_, most)) => *most = estimate.max(*most),
                None => by_stage.push((stage, estimate)),
            }
        }
        println!("{}: largest estimate by stage {by_stage:?}", case.name);
        buffer = free.steps;
        let (mut ok, mut failed) = (0, 0);
        for i in 0..=30 {
            // The last one leaves room for the checks, which are a little ahead of the estimate.
            let limit = if i == 30 { largest + largest / 8 } else { first + (largest - first) * i / 30 };
            let limits = BakeLimits { max_scratch_bytes: limit, ..open_limits() };
            let run = bake(case, (case.settings)(), limits, buffer);
            match run.result {
                Ok(_) => ok += 1,
                Err(BakeError::Limit { what: "scratch_bytes", value, limit: reported }) => {
                    failed += 1;
                    assert!(value > reported && reported <= limit, "{value} {reported} {limit}");
                    if !stages.contains(&run.stage) {
                        stages.push(run.stage);
                    }
                }
                Err(other) => panic!("{}: limit {limit}: {other:?}", case.name),
            }
            assert!(run.peak as u64 <= limit + SLACK as u64, "{}: peak {} over limit {limit}", case.name, run.peak);
            buffer = run.steps;
        }
        println!("{}: limits {first}..{largest}: {ok} finished, {failed} stopped", case.name);
        assert!(ok > 0 && failed > 0, "{}: {ok} {failed}", case.name);
    }
    println!("stages that hit a limit: {stages:?}");
    // The others cannot be hit by a limit above the first estimate on these scenes, as the
    // estimates by stage show: `Normalize` is largest at its first step (input and normalized
    // triangles, its sort buffer is no larger than the freed input), `Hash` adds 4 KiB to less than
    // that, `Merge` adds 4 bytes a span and the queue to spans that `Generate` held next to the
    // solid grid, `SpatialIndex` starts after the cells were freed, and `Validate` allocates
    // nothing.
    for stage in [BakeStage::Generate, BakeStage::Assemble] {
        assert!(stages.contains(&stage), "{stages:?}");
    }
}

/// Bake under `limits` and expect `what`, found in `stage`.
#[track_caller]
fn expect_limit(settings: GroundBakeSettings, limits: BakeLimits, what: &str, stage: BakeStage) {
    let run = bake(FLOORS, settings, limits, samples());
    match run.result {
        Err(BakeError::Limit { what: found, value, limit }) => {
            assert_eq!((found, run.stage), (what, stage));
            assert!(value > limit, "{value} > {limit}");
        }
        other => panic!("expected {what}, got {:?}", other.map(|map| map.mesh.region_count())),
    }
}

#[test]
fn the_other_limits_stop_the_phase_that_checks_them() {
    let _serial = serial();
    let s = GroundBakeSettings::indoor_default();
    let limits = open_limits();
    // Checked before any work: the job is not even created.
    expect_limit(s, BakeLimits { max_input_points: 100, ..limits }, "input_points", BakeStage::Normalize);
    expect_limit(s, BakeLimits { max_cells: 1000, ..limits }, "grid_cells", BakeStage::Generate);
    let one = GroundBakeSettings { max_spans_per_column: 1, ..s };
    expect_limit(one, limits, "spans_per_column", BakeStage::Generate);
    // `walk_spans` cannot be reached from here: a column holds at most `max_spans_per_column`
    // walk spans, and `grid_cells` stops the columns before their product passes the cap.
    expect_limit(s, BakeLimits { max_regions: 3, ..limits }, "regions", BakeStage::Assemble);
    expect_limit(s, BakeLimits { max_vertices: 12, ..limits }, "vertices", BakeStage::Assemble);
    expect_limit(s, BakeLimits { max_transitions: 5, ..limits }, "transitions", BakeStage::Assemble);
}

#[test]
fn no_allocation_is_large_except_the_input_and_the_final_arrays() {
    let _serial = serial();
    let run = bake(TERRAIN, terrain_settings(), open_limits(), samples());
    let map = run.result.expect("terrain");
    let (sizes, count) = (BIG_SIZES.get(), BIG_COUNT.get());
    assert!(count <= BIG, "{count} large allocations");
    let mesh = &map.mesh;
    let triangles = terrain_mesh().len();
    let allowed = [
        // The normalized triangles and their sort buffer.
        triangles * size_of::<NormalizedTri>(),
        std::mem::size_of_val(mesh.vertices()),
        std::mem::size_of_val(mesh.regions()),
        std::mem::size_of_val(mesh.transitions()),
        std::mem::size_of_val(mesh.portals()),
        std::mem::size_of_val(mesh.spatial().nodes()),
        std::mem::size_of_val(mesh.spatial().region_order()),
    ];
    println!("large allocations: {:?}, allowed: {allowed:?}", &sizes[..count]);
    for &size in &sizes[..count] {
        assert!(allowed.contains(&size), "an allocation of {size} bytes; allowed: {allowed:?}");
    }
}

#[test]
fn no_step_gives_back_a_big_piece_of_memory() {
    let _serial = serial();
    for case in [TERRAIN, FLOORS, FLAT] {
        let run = bake_by(1, case, (case.settings)(), open_limits(), Vec::new());
        run.result.expect(case.name);
        println!("{}: one step gives back at most {} bytes", case.name, run.freed);
        // A piece of a buffer, or the pool chunks and column heads of one solid tile.
        assert!(run.freed <= 2 * SLACK, "{}: one step freed {} bytes", case.name, run.freed);
    }
}

/// Closed boxes on a floor, across the borders of small storage tiles.
fn boxes_mesh() -> Vec<Triangle3> {
    let mut m = MeshBuilder::new();
    m.add_floor_slab(0.0, 0.0, 8.0, 8.0, 0.0, 0.2);
    for (x, z) in [(1.0, 1.0), (4.0, 1.5), (1.5, 4.5), (4.6, 4.6)] {
        m.add_box(x, 0.0, z, x + 2.1, 2.5, z + 2.1);
    }
    m.tris
}

/// The hollow filter reads the neighbor columns while the solid tiles are freed one by one: a
/// tile freed too early would read as empty and let floors inside a box stay.
#[test]
fn freeing_solid_tiles_early_does_not_change_the_hollow_filter() {
    let _serial = serial();
    let boxes = Case { name: "boxes", mesh: boxes_mesh, settings: GroundBakeSettings::indoor_default };
    let filtered = |tile_cells: u16| {
        let settings = GroundBakeSettings::indoor_default().with_tile_cells(tile_cells);
        let map = bake(boxes, settings, open_limits(), samples()).result.expect("boxes");
        map.diagnostics.iter().find(|d| d.message.ends_with("closed solid interiors")).map(|d| d.message.clone())
    };
    // One storage tile covers the 64 x 64 cells: nothing is freed before the extraction ends.
    let whole = filtered(64);
    assert!(whole.is_some(), "the boxes have floors inside");
    for tile_cells in [1, 2, 5, 16] {
        assert_eq!(filtered(tile_cells), whole, "tile_cells {tile_cells}");
    }
}
