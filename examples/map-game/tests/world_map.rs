//! Integration tests on the baked `assets/world.map` artifact.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use map_game::map::{MapData, NO_PROVINCE};

const MIN_BORDER_UNITS: f64 = 0.005;

fn load_world() -> MapData {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/world.map");
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
    MapData::from_bytes(&bytes).expect("world.map must load and validate")
}

fn tri_cross(a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> f64 {
    let ax = a[0] as f64;
    let ay = a[1] as f64;
    ((b[0] as f64 - ax) * (c[1] as f64 - ay)) - ((b[1] as f64 - ay) * (c[0] as f64 - ax))
}

fn point_in_tri(p: [f64; 2], a: [f32; 2], b: [f32; 2], c: [f32; 2]) -> bool {
    let o1 = (b[0] as f64 - a[0] as f64) * (p[1] - a[1] as f64) - (b[1] as f64 - a[1] as f64) * (p[0] - a[0] as f64);
    let o2 = (c[0] as f64 - b[0] as f64) * (p[1] - b[1] as f64) - (c[1] as f64 - b[1] as f64) * (p[0] - b[0] as f64);
    let o3 = (a[0] as f64 - c[0] as f64) * (p[1] - c[1] as f64) - (a[1] as f64 - c[1] as f64) * (p[0] - c[0] as f64);
    o1 >= -1e-6 && o2 >= -1e-6 && o3 >= -1e-6
}

fn country_neighbours(map: &MapData, code: &str) -> BTreeSet<String> {
    let ci = map.country_index(code).unwrap_or_else(|| panic!("missing country {code}"));
    let mut out = BTreeSet::new();
    for p in &map.provinces {
        if p.country != ci {
            continue;
        }
        for &nb in &p.neighbours {
            let nc = map.provinces[nb as usize].country;
            if nc != ci {
                out.insert(map.countries[nc as usize].code.clone());
            }
        }
    }
    out
}

#[test]
fn real_world_map_passes_all_invariants() {
    let map = load_world();
    map.validate().unwrap();
    assert_eq!(map.lods.len(), 3, "expected 3 LODs");
    let finest = &map.lods[0];

    // Unique province and country ids (validate() also checks sorted uniqueness).
    let ids: BTreeSet<&str> = map.provinces.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids.len(), map.provinces.len());

    // Exact signed polygon area of each province from the shared directed border arcs.
    let mut border_area = vec![0.0_f64; map.provinces.len()];
    let mut coast_union_area = 0.0_f64;
    let mut arc_len: HashMap<(u16, u16), f64> = HashMap::new();
    for b in &finest.borders {
        let mut len = 0.0_f64;
        for w in b.points.windows(2) {
            let cross = w[0][0] as f64 * w[1][1] as f64 - w[1][0] as f64 * w[0][1] as f64;
            border_area[b.left as usize] += 0.5 * cross;
            if b.right == NO_PROVINCE {
                coast_union_area += 0.5 * cross;
            } else {
                border_area[b.right as usize] -= 0.5 * cross;
            }
            let dx = w[1][0] as f64 - w[0][0] as f64;
            let dy = w[1][1] as f64 - w[0][1] as f64;
            len += (dx * dx + dy * dy).sqrt();
        }
        if b.right != NO_PROVINCE {
            let key = if b.left < b.right { (b.left, b.right) } else { (b.right, b.left) };
            *arc_len.entry(key).or_insert(0.0) += len;
        }
    }

    let mut sum_tri_area = 0.0_f64;
    let mut sum_poly_area = 0.0_f64;
    for (p_idx, p) in map.provinces.iter().enumerate() {
        let [start, end] = finest.ranges[p_idx];
        assert!(start < end, "province {} has no triangles in finest LOD", p.id);
        let mut p_area = 0.0_f64;
        let mut center_inside = false;
        let center = [p.center[0] as f64, p.center[1] as f64];
        let mut i = start as usize;
        while i + 2 < end as usize {
            let a = finest.positions[finest.indices[i] as usize];
            let b = finest.positions[finest.indices[i + 1] as usize];
            let c = finest.positions[finest.indices[i + 2] as usize];
            let cr = tri_cross(a, b, c);
            assert!(cr > 0.0, "non-CCW or degenerate triangle in {}", p.id);
            p_area += 0.5 * cr;
            if !center_inside && point_in_tri(center, a, b, c) {
                center_inside = true;
            }
            i += 3;
        }
        assert!(center_inside, "center of {} lies outside its triangles", p.id);
        let poly_area = border_area[p_idx];
        let diff = (p_area - poly_area).abs();
        assert!(diff <= 1e-3 || diff <= poly_area.abs() * 1e-3, "area mismatch in {}: tri={p_area} poly={poly_area}", p.id);
        sum_tri_area += p_area;
        sum_poly_area += poly_area;
    }

    // Sum of all province areas must equal the area enclosed by all coastlines (no overlap!).
    assert!(
        (sum_tri_area - coast_union_area).abs() < 1e-2 && (sum_poly_area - coast_union_area).abs() < 1e-2,
        "sum_tri_area={sum_tri_area} sum_poly_area={sum_poly_area} coast_union_area={coast_union_area}"
    );

    // Every pair of neighbours has a border arc >= MIN_BORDER_UNITS, and vice versa.
    for (p_idx, p) in map.provinces.iter().enumerate() {
        let me = p_idx as u16;
        for &nb in &p.neighbours {
            if me < nb {
                let len = arc_len.get(&(me, nb)).copied().unwrap_or(0.0);
                assert!(
                    len >= MIN_BORDER_UNITS,
                    "neighbour pair {} - {} has insufficient border arc length {len}",
                    p.id,
                    map.provinces[nb as usize].id
                );
            }
        }
    }
    for (&(a, b), &len) in &arc_len {
        if len >= MIN_BORDER_UNITS {
            assert!(
                map.provinces[a as usize].neighbours.contains(&b),
                "border arc {} - {} (len={len}) missing from neighbours",
                map.provinces[a as usize].id,
                map.provinces[b as usize].id
            );
        }
    }

    // Check small states and enclave provinces kept triangles.
    for code in ["SM", "MT", "SG", "HK"] {
        let ci = map.country_index(code).unwrap();
        let count = map.provinces.iter().filter(|p| p.country == ci).count();
        assert!(count > 0, "missing {code}");
    }
    for enclave in ["AZ-NV", "AZ-NA", "RU-MOW", "RU-SPE", "RU-AD"] {
        let idx = map.province_index(enclave).unwrap_or_else(|| panic!("missing enclave {enclave}")) as usize;
        let r = finest.ranges[idx];
        assert!(r[1] > r[0], "enclave {enclave} lost its triangles");
    }

    // Turkey: 81 provinces and exact neighbouring countries.
    let tr = map.country_index("TR").unwrap();
    let tr_count = map.provinces.iter().filter(|p| p.country == tr).count();
    assert_eq!(tr_count, 81, "Turkey must have 81 provinces");
    let expected_tr: BTreeSet<String> = ["GR", "BG", "GE", "AM", "AZ", "IR", "IQ", "SY"].into_iter().map(String::from).collect();
    assert_eq!(country_neighbours(&map, "TR"), expected_tr);

    // Belgium touches FR, LU, DE, NL.
    let expected_be: BTreeSet<String> = ["FR", "LU", "DE", "NL"].into_iter().map(String::from).collect();
    assert_eq!(country_neighbours(&map, "BE"), expected_be);

    // Known wide land gaps closed, real water straits kept open.
    for (a, b) in [("ET", "KE"), ("KE", "SS"), ("OM", "YE"), ("BI", "CD"), ("IR", "PK"), ("IQ", "IR"), ("IQ", "SA"), ("LA", "MM")] {
        assert!(country_neighbours(&map, a).contains(b), "expected {a} and {b} to touch");
    }
    for (a, b) in [("TR", "CY"), ("GB", "FR"), ("ES", "MA"), ("SG", "MY"), ("DK", "SE"), ("NG", "TD")] {
        assert!(!country_neighbours(&map, a).contains(b), "expected water between {a} and {b}");
    }

    // No tiny closed sea hole thinner than 2 km bounded by >= 2 countries in the coast border graph.
    let mut coast_adj: HashMap<(u32, u32), Vec<usize>> = HashMap::new();
    let key = |p: [f32; 2]| (p[0].to_bits(), p[1].to_bits());
    let coasts: Vec<_> = finest.borders.iter().filter(|b| b.right == NO_PROVINCE).collect();
    for (ci, b) in coasts.iter().enumerate() {
        if b.points.first() == b.points.last() {
            // Standalone closed ring: could be an island (positive area) or a lake/hole (negative area).
            let area: f64 = b.points.windows(2).map(|w| 0.5 * (w[0][0] as f64 * w[1][1] as f64 - w[1][0] as f64 * w[0][1] as f64)).sum();
            let _ = area; // Single-country lakes are allowed.
        } else {
            coast_adj.entry(key(*b.points.first().unwrap())).or_default().push(ci);
            coast_adj.entry(key(*b.points.last().unwrap())).or_default().push(ci);
        }
    }
    // Wait: allow tiny 100-m quadripoint slivers (e.g., Kazungula NA-ZM-ZW) or wider water bodies;
    // fail if any long multi-country seam remains thinner than the gap tolerance.
    let mut holes_found = Vec::new();
    let mut used = vec![false; coasts.len()];
    for start in 0..coasts.len() {
        if used[start] || coasts[start].points.first() == coasts[start].points.last() {
            continue;
        }
        let mut loop_pts: Vec<[f32; 2]> = Vec::new();
        let mut countries: BTreeSet<u16> = BTreeSet::new();
        let mut cur = start;
        let mut cur_end = *coasts[cur].points.last().unwrap();
        let start_pt = *coasts[cur].points.first().unwrap();
        let mut ok = true;
        loop {
            used[cur] = true;
            countries.insert(map.provinces[coasts[cur].left as usize].country);
            if key(*coasts[cur].points.last().unwrap()) == key(cur_end) {
                loop_pts.extend_from_slice(&coasts[cur].points[..coasts[cur].points.len() - 1]);
            } else {
                for &p in coasts[cur].points.iter().rev().take(coasts[cur].points.len() - 1) {
                    loop_pts.push(p);
                }
            }
            if key(cur_end) == key(start_pt) {
                break;
            }
            let Some(next) = coast_adj.get(&key(cur_end)).and_then(|v| v.iter().copied().find(|&ni| !used[ni])) else {
                ok = false;
                break;
            };
            let nf = *coasts[next].points.first().unwrap();
            let nl = *coasts[next].points.last().unwrap();
            cur_end = if key(nf) == key(cur_end) { nl } else { nf };
            cur = next;
        }
        if !ok || countries.len() < 2 || loop_pts.len() < 3 {
            continue;
        }
        let mut area = 0.0_f64;
        let mut perim = 0.0_f64;
        for i in 0..loop_pts.len() {
            let a = loop_pts[i];
            let b = loop_pts[(i + 1) % loop_pts.len()];
            area += 0.5 * (a[0] as f64 * b[1] as f64 - b[0] as f64 * a[1] as f64);
            perim += ((b[0] - a[0]) as f64).hypot((b[1] - a[1]) as f64);
        }
        // Negative area means an interior hole (water body) with land on the outside.
        if area < 0.0 && perim > 0.0 {
            let mean_half_width = 2.0 * (-area) / perim;
            if mean_half_width <= 0.10 && -area >= 0.02 {
                let codes: Vec<&str> = countries.iter().map(|&c| map.countries[c as usize].code.as_str()).collect();
                holes_found.push((mean_half_width, -area, perim, codes));
            }
        }
    }
    assert!(holes_found.is_empty(), "thin multi-country holes found: {holes_found:?}");
}
