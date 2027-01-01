# `.efnav` Navigation Asset Format (Version 1.0)

This document freezes the binary specification for `.efnav` navigation assets used by
`efeengine-navigation` and `efe-nav-bake`.

All multi-byte integers and IEEE-754 floating-point bit patterns are **little-endian**.
Version 1.0 files are **uncompressed**; transport compression belongs to asset packaging or HTTP.
Rust struct layouts and enum discriminants are never written directly to disk.

One `.efnav` file stores one navigation mode and one physical agent profile. Suggested paths:

```text
assets/navigation/warehouse-standing.efnav
assets/navigation/warehouse-crouched.efnav
assets/navigation/market-topdown.efnav
assets/navigation/caves-platformer.efnav
```

## Differences from Design Report Section 13

- **Header origin (offset 100):** Stored as three normalized IEEE-754 little-endian `f32` bit
  patterns (`[u32; 3]`, `-0.0` normalized to `+0.0`) rather than `[i32; 3]`, so
  `Quantizer::origin() -> Vec3` round-trips losslessly.
- **Section `PRTL`:** Added to store directed `PortalEdge` records (`edge_index`, `right`, `left`,
  `reciprocal`), which `NavMesh` uses directly for polygon portal traversal and funnel smoothing.
- **Profile field `max_clearance_loss`:** Stored in `PROF` so `BakedMap::max_clearance_loss`
  survives serialization. Caller-assigned `input_revision` and build-time `diagnostics` are not
  stored, so identical maps always encode to identical bytes.
- **Derived fields:** `NavMesh::bounds_q`, `present_areas_mask`, `shortcut_links`, `spatial`
  (BVH), region `id`, transition `id`, `exit_point`, and `arrival_point` are omitted from the
  file and recomputed deterministically during decode and validation.

## 1. Header (128 bytes, offset `0..128`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `[u8; 4]` | `magic` | Must equal `EFNV` (`[0x45, 0x46, 0x4E, 0x56]`). |
| 4 | 2 | `u16` | `major` | Must equal `1`. Any other value fails with `UnsupportedVersion`. |
| 6 | 2 | `u16` | `minor` | Must equal `0`. Any other value fails with `UnsupportedVersion`. |
| 8 | 4 | `u32` | `flags` | Reserved bitfield; must equal `0` in version 1.0. Any non-zero bit fails with `UnsupportedFlags`. |
| 12 | 1 | `u8` | `mode` | `0 = Ground3D`, `1 = TopDown2D`, `2 = Platform2D`. |
| 13 | 1 | `i8` | `quantum_exp` | Quantum size is `2^quantum_exp`, so `quanta_per_unit = 2^(-quantum_exp)`. Must be in `-20..=0` (`1..=1_048_576`). |
| 14 | 2 | `u16` | `reserved0` | Must be `0`. |
| 16 | 8 | `u64` | `file_length` | Exact byte length of the entire file (`128 <= file_length <= max_file_bytes`). |
| 24 | 4 | `u32` | `algorithm_revision` | Baker algorithm revision (`0` for authored graphs, `1` for current baker; values `> ALGORITHM_REVISION` are rejected). |
| 28 | 4 | `u32` | `section_count` | Number of 32-byte directory entries (`6 <= section_count <= max_sections`). |
| 32 | 32 | `[u8; 32]` | `input_hash` | Domain-separated BLAKE3 digest of canonical source input (`"efeengine-navigation-input-v1"`). |
| 64 | 32 | `[u8; 32]` | `integrity_hash` | BLAKE3 digest of the entire file with bytes `64..96` replaced by zeroes. |
| 96 | 4 | `u32` | `tile_side_q` | Tile side length in quanta (`0` for untiled/single-tile meshes, else `1..=2^28`). |
| 100 | 12 | `[u32; 3]` | `origin_bits` | Finite IEEE-754 `f32` origin `(x, y, z)` with `-0.0` normalized to `+0.0`. |
| 112 | 16 | `[u8; 16]` | `reserved1` | Must be all zero bytes. |

Coordinate decoding:

```text
world = origin + q * 2^(quantum_exp) = origin + q / quanta_per_unit
```

## 2. Section Directory (offset `128 .. 128 + section_count * 32`)

Each directory entry occupies 32 bytes:

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `[u8; 4]` | `tag` | Four ASCII bytes. |
| 4 | 4 | `u32` | `record_count` | Number of records in this section. |
| 8 | 4 | `u32` | `record_stride` | Exact byte size of one record. |
| 12 | 4 | `u32` | `flags` | Bit `0` (`0x1`) = `OPTIONAL`. Bits `1..31` must be `0`. |
| 16 | 8 | `u64` | `offset` | Byte offset from start of file. Must be 8-byte aligned and `>= align_up_8(128 + section_count * 32)`. |
| 24 | 8 | `u64` | `length` | Byte length. Must equal `record_count * record_stride` (checked overflow) and satisfy `offset + length <= file_length`. |

Directory rules:

- Entries must be strictly sorted by `tag` ascending (duplicates are rejected).
- Sorting entries by `offset`, no two sections may overlap (`prev_offset + prev_length <= next_offset`).
- All padding bytes between directory end and the first section, between adjacent sections, and
  between the last section and `file_length` must be `0`.
- Required sections in version 1.0 (must all be present with `flags == 0`):
  `ACTN`, `EDGE`, `PROF`, `PRTL`, `REGN`, `VERT`.
- Known optional sections in version 1.0: `PLNK` (sparse platformer action metadata: `support_id`
  and optional `takeoff_interval`; omitted when empty) and `TILE` (omitted when empty by the v1.0
  encoder; validated when present). Old v1.0 files without `PLNK` decode cleanly with
  `support_id = 0` and `takeoff_interval = None`.
- Unknown sections without `OPTIONAL` (`flags & 0x1 == 0`) are rejected as
  `UnknownMandatorySection`. Unknown sections with `OPTIONAL` (`flags & 0x1 == 1`) are verified for
  alignment, bounds, non-overlap and zero padding, then skipped.

Canonical encoder layout: sections are written in tag-sorted order immediately after the
8-byte-aligned directory end. Each non-empty section is padded with zero bytes to the next 8-byte
boundary. Empty sections (`length == 0`) use the current aligned cursor and consume zero bytes.

## 3. Section Record Layouts

### `ACTN` — Action descriptors (required, stride `56`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 1 | `u8` | `kind` | `0=Step`, `1=Jump`, `2=Drop`, `3=DropThrough`, `4=Ladder`, `5=Door`, `6=Lift`, `7=Teleport`, `8=Custom`. |
| 1 | 1 | `u8` | `flags` | Bit `0` = `has_initial_velocity`. Bits `1..7` must be `0`. |
| 2 | 2 | `u16` | `reserved` | Must be `0`. |
| 4 | 4 | `u32` | `duration_ticks` | Expected traversal duration in fixed simulation ticks. |
| 8 | 8 | `u64` | `link_id` | Persistent authored link identifier (`0` if unassigned). |
| 16 | 12 | `[i32; 3]` | `takeoff` | Quantized takeoff point (`z == 0` in 2D, each axis in `[-2^28, 2^28]`). |
| 28 | 12 | `[i32; 3]` | `landing` | Quantized landing point (`z == 0` in 2D, each axis in `[-2^28, 2^28]`). |
| 40 | 12 | `[u32; 3]` | `velocity_bits` | Normalized `f32` velocity `(vx, vy, vz)`. Must be all `0` when `has_initial_velocity == 0`; `vz == 0` in 2D; all finite when present. |
| 52 | 4 | `u32` | `user_tag` | Opaque game tag. |

### `EDGE` — Directed transitions (required, stride `40`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `u32` | `from` | Source region index (`< REGN.record_count`). |
| 4 | 4 | `u32` | `to` | Destination region index (`< REGN.record_count`). |
| 8 | 1 | `u8` | `kind` | `0=Portal`, `1=WaypointEdge`, `2=Link`. |
| 9 | 1 | `u8` | `area` | Area ID in `0..32`. |
| 10 | 1 | `u8` | `flags` | Bit `0` = `enabled`. Bits `1..7` must be `0`. |
| 11 | 1 | `u8` | `reserved` | Must be `0`. |
| 12 | 4 | `u32` | `portal_or_action` | Index into `PRTL` (`Portal`), `ACTN` (`Link`), or `u32::MAX` (`WaypointEdge`). |
| 16 | 4 | `u32` | `required_capabilities` | Required capability bitmask. |
| 20 | 4 | `u32` | `reserved2` | Must be `0`. |
| 24 | 8 | `u64` | `traversal_cost` | Explicit transition cost. |
| 32 | 8 | `u64` | `link_id` | Persistent authored link identifier (`0` if unassigned). |

Derived fields:
- `id`: record index.
- `Portal`: `exit_point = arrival_point = midpoint_doubled(portal.right, portal.left)`.
- `WaypointEdge`: `exit_point = arrival_point = vertices[regions[to].vertex_start].to_doubled()`.
- `Link`: `exit_point = action.takeoff.to_doubled()`, `arrival_point = action.landing.to_doubled()`.

### `PLNK` — Platformer action metadata (optional, sparse, stride `40`)

Emitted with `flags == SECTION_FLAG_OPTIONAL (0x1)` only when at least one `ACTN` record has
`support_id != 0` or `takeoff_interval.is_some()`. Sorted between `EDGE` and `PROF`.

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `u32` | `action_index` | Index into `ACTN` (`< ACTN.record_count`), strictly ascending. |
| 4 | 1 | `u8` | `flags` | Bit `0` = `has_takeoff_interval`. Bits `1..7` must be `0`. |
| 5 | 3 | `[u8; 3]` | `reserved` | Must be all zero bytes. |
| 8 | 8 | `u64` | `support_id` | Stable platform support identifier (`0` if unused). |
| 16 | 12 | `[i32; 3]` | `takeoff_min` | Quantized left endpoint (`[0; 3]` when flag `0`; `z == 0` in 2D). |
| 28 | 12 | `[i32; 3]` | `takeoff_max` | Quantized right endpoint (`[0; 3]` when flag `0`; `min.x <= max.x`). |

### `PROF` — Profile and bake settings (required, `record_count == 1`, stride `48`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `u32` | `radius_bits` | Finite `f32 > 0`, normalized. |
| 4 | 4 | `u32` | `height_bits` | Finite `f32 >= 2 * radius` (`Ground3D`/`Platform2D`) or `>= 0` (`TopDown2D`), normalized. |
| 8 | 4 | `u32` | `max_step_bits` | Finite `f32 >= 0`, normalized. |
| 12 | 4 | `u32` | `min_step_width_bits` | Finite `f32 >= 0`, normalized. |
| 16 | 4 | `u32` | `max_slope_radians_bits` | Finite `f32` in `[0, PI / 2)`, normalized. |
| 20 | 4 | `u32` | `max_drop_bits` | Finite `f32 >= 0`, normalized. |
| 24 | 4 | `u32` | `skin_bits` | Finite `f32 >= 0`, normalized. |
| 28 | 4 | `u32` | `max_clearance_loss_bits` | Finite `f32 >= 0`, normalized. |
| 32 | 4 | `u32` | `movement_model_revision` | Must be `0` in version 1.0. |
| 36 | 12 | `[u8; 12]` | `reserved` | Must be all zero bytes. |

### `PRTL` — Directed portal edges (required, stride `32`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 1 | `u8` | `edge_index` | Edge index on source polygon (`< from_region.vertex_count`). |
| 1 | 3 | `[u8; 3]` | `reserved` | Must be all zero bytes. |
| 4 | 4 | `u32` | `reciprocal` | Transition index of the opposite portal, or `u32::MAX` for one-way portals. |
| 8 | 12 | `[i32; 3]` | `right` | Right endpoint when facing `from -> to` (`z == 0` in 2D, in range). |
| 20 | 12 | `[i32; 3]` | `left` | Left endpoint when facing `from -> to` (`z == 0` in 2D, in range). |

### `REGN` — Navigable regions (required, stride `56`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `u32` | `tile` | Tile index (`0` for untiled/single-tile meshes). |
| 4 | 1 | `u8` | `kind` | `0=ConvexPolygon`, `1=SurfaceInterval`, `2=Waypoint`. |
| 5 | 1 | `u8` | `area` | Area ID in `0..32`. |
| 6 | 1 | `u8` | `vertex_count` | `1` (`Waypoint`), `2` (`SurfaceInterval`), `3..=max_vertices_per_polygon` (`ConvexPolygon`). |
| 7 | 1 | `u8` | `reserved` | Must be `0`. |
| 8 | 4 | `u32` | `vertex_start` | Must equal running contiguous vertex cursor; sum covers `VERT` completely. |
| 12 | 4 | `u32` | `transition_start` | Must equal running contiguous transition cursor; sum covers `EDGE` completely. |
| 16 | 4 | `u32` | `transition_count` | Must be `<= max_outgoing_per_region`. |
| 20 | 4 | `u32` | `reserved2` | Must be `0`. |
| 24 | 8 | `u64` | `support` | Platform support identifier (`0` when unused). |
| 32 | 12 | `[i32; 3]` | `bounds_min` | Must exactly match min corner of the region's vertices. |
| 44 | 12 | `[i32; 3]` | `bounds_max` | Must exactly match max corner of the region's vertices. |

### `TILE` — Tile descriptors (optional, stride `40`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `i32` | `tx` | Tile X index. |
| 4 | 4 | `i32` | `ty` | Tile Y index. |
| 8 | 4 | `u32` | `region_start` | Contiguous range start in `REGN` (`region_start + region_count <= REGN.record_count`). |
| 12 | 4 | `u32` | `region_count` | Number of regions in this tile (`> 0` or empty range). |
| 16 | 12 | `[i32; 3]` | `bounds_min` | Lower corner enclosing the tile's regions. |
| 28 | 12 | `[i32; 3]` | `bounds_max` | Upper corner enclosing the tile's regions. |

### `VERT` — Quantized vertices (required, stride `12`)

| Offset | Size | Type | Field | Validation rule |
|---:|---:|---|---|---|
| 0 | 4 | `i32` | `x` | `[-2^28, 2^28]`. |
| 4 | 4 | `i32` | `y` | `[-2^28, 2^28]`. |
| 8 | 4 | `i32` | `z` | `0` in 2D modes; `[-2^28, 2^28]` in `Ground3D`. |

## 4. Hashes

- **Canonical input hash (`input_hash`, header `32..64`):** Domain-separated BLAKE3 digest over
  `"efeengine-navigation-input-v1"`, `ALGORITHM_REVISION`, mode, quantizer, settings, sorted
  geometry, zones and authored links (see `crates/navigation/src/bake/canonical.rs`). Detects stale
  assets when compared against a caller-supplied expected hash.
- **File integrity hash (`integrity_hash`, header `64..96`):** BLAKE3 digest over the complete file
  with bytes `64..96` substituted by 32 zero bytes. Detects corruption or truncation.
- Neither hash grants authenticity by itself. Untrusted mod files must never replace a server's
  authoritative map solely because they parse cleanly.

## 5. Default Limits (`AssetLimits`)

| Resource | Default limit |
|---|---:|
| File size (`max_file_bytes`) | 64 MiB |
| Sections (`max_sections`) | 16 |
| Tiles (`max_tiles`) | 4,096 |
| Vertices (`max_vertices`) | 1,000,000 |
| Regions (`max_regions`) | 250,000 |
| Directed transitions (`max_transitions`) | 1,000,000 |
| Action records (`max_actions`) | 65,536 |
| Vertices per convex polygon (`max_vertices_per_polygon`) | 8 |
| Outgoing transitions per region (`max_outgoing_per_region`) | 64 |
| Estimated decode + index memory (`max_memory_bytes`) | 128 MiB |

All counts, strides, offsets and memory estimates are checked with overflow-safe arithmetic before
any heap allocation, and every buffer reserves fallibly (`try_reserve_exact`).

## 6. Untrusted-File Validation Stages

1. Validate header magic, major/minor version, flags, reserved bytes, mode, quantum exponent,
   `algorithm_revision`, `file_length`, `section_count`, `tile_side_q` and `origin_bits`.
2. Stream/hash the file incrementally in bounded chunks, rejecting early when `bytes_read` exceeds
   `header.file_length` or `limits.max_file_bytes`.
3. Verify `integrity_hash`, then compare `input_hash` against the caller's optional `expected_hash`.
4. Validate section directory ordering, uniqueness, flags, required tags, unknown mandatory tags,
   alignment, non-overlap, exact `record_count * record_stride`, and zero padding bytes.
5. Check every individual limit and the combined memory estimate before allocating decode buffers
   with `try_reserve_exact`.
6. Decode records in bounded steps.
7. Validate regions (vertex slices, coordinate ranges, `ConvexPolygon` strict CCW convexity and
   `SurfaceInterval` non-degeneracy, exact bounds, contiguous sorted outgoing transition ranges),
   transitions (endpoint bounds, areas, self-loops, kind compatibility, portal edge alignment and
   winding, reciprocal portal consistency, action references/velocity, duplicate non-zero `link_id`
   detection in `O(n log n)` total with `O(log n)` per step), and optional `TILE` descriptors.
8. Rebuild `bounds_q`, `present_areas_mask`, `shortcut_links`, and the flat BVH (`SpatialBuildJob`)
   in bounded steps.
9. Publish only after all stages succeed.


## 7. `.navsrc` Platformer Schema (`mode: Platform2D`)

Used by `efe-nav-bake` (see `crates/navigation/tests/fixtures/platformer/sample.navsrc`).

| Field | Unit | Default | Range |
|---|---|---:|---|
| `radius` | world units | required | finite, `> 0` |
| `height` | world units | required | finite, `>= 2 * radius` |
| `max_walk_speed` | world units/s | required | finite, `>= 0` |
| `max_air_speed` | world units/s | required | finite, `>= 0` |
| `jump_height` | world units | required | finite, `>= 0` |
| `gravity` | world units/s² | required | finite, `> 0` |
| `safe_fall` | world units | required | finite, `>= 0` |
| `max_step` | world units | required | finite, `>= 0` |
| `min_step_width` | world units | required | finite, `>= 0` |
| `max_slope_radians` | radians | required | finite, `[0, PI/2)` |
| `skin` | world units | required | finite, `>= 0` |
| `fixed_dt` | seconds | required | finite, `[0.001, 0.25]` |
| `allow_drop_through` | bool | `false` | `true` or `false` |
| `ladder_speed` | world units/s | required | finite, `>= 0` (`> 0` with ladders) |
| `length_unit` | world units | `1.0` | finite, `> 0` |
| `samples_per_interval` | count | `4` | `1..=64` |
| `max_links_per_pair` | count | `2` | `1..=16` |
| `limits.max_surfaces` | count | `16384` | `> 0` |
| `limits.max_solids` | count | `16384` | `> 0` |
| `limits.max_solid_vertices` | count | `65536` | `> 0` |
| `limits.max_ladders` | count | `2048` | `> 0` |
| `limits.max_zones` | count | `4096` | `> 0` |
| `limits.max_links` | count | `4096` | `> 0` |
| `limits.max_candidates` | count | `250000` | `> 0` |
| `limits.max_arc_ticks` | ticks | `240` | `> 0` |
| `limits.max_sweep_nodes` | nodes | `65536` | `> 0` |
