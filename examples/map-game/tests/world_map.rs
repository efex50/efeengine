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

    // Check small states, disputed/independent countries, and key enclaves kept triangles.
    for code in ["SM", "MT", "SG", "HK", "XK", "CY-N", "SO-SL", "TW", "PS", "EH"] {
        let ci = map.country_index(code).unwrap_or_else(|| panic!("missing country {code}"));
        let count = map.provinces.iter().filter(|p| p.country == ci).count();
        assert!(count > 0, "missing {code}");
    }
    assert!(map.country_index("AQ").is_none(), "Antarctica must be excluded");
    assert_eq!(map.countries[map.country_index("CY-N").unwrap() as usize].name, "Northern Cyprus");
    assert_eq!(map.countries[map.country_index("CU").unwrap() as usize].name, "Cuba");
    assert_eq!(map.countries[map.country_index("CY").unwrap() as usize].name, "Cyprus");

    // Crimea and Sevastopol belong to Ukraine.
    let ua = map.country_index("UA").unwrap();
    for id in ["UA-40", "UA-43"] {
        let idx = map.province_index(id).unwrap_or_else(|| panic!("missing {id}")) as usize;
        assert_eq!(map.provinces[idx].country, ua, "{id} must belong to UA");
        assert!(finest.ranges[idx][1] > finest.ranges[idx][0], "{id} lost its triangles");
    }

    // Key enclaves and major kept capitals retain triangles.
    for enclave in ["AZ-nakhchivan", "RU-MOS", "RU-SPE", "HU-BU", "AT-9", "DE-BE", "BE-BRU", "CZ-PR", "RO-B", "BY-HM", "UA-30", "CN-BJ"] {
        let idx = map.province_index(enclave).unwrap_or_else(|| panic!("missing enclave {enclave}")) as usize;
        let r = finest.ranges[idx];
        assert!(r[1] > r[0], "enclave {enclave} lost its triangles");
    }

    // Palestine: exactly Gaza + West Bank (2).
    let ps = map.country_index("PS").unwrap();
    assert_eq!(map.provinces.iter().filter(|p| p.country == ps).count(), 2, "Palestine must have 2 provinces");

    // Hungary: 19 counties + Budapest = 20 (+/- 1).
    let hu = map.country_index("HU").unwrap();
    let hu_count = map.provinces.iter().filter(|p| p.country == hu).count();
    assert!((19..=21).contains(&hu_count), "Hungary expected 20 +/- 1 provinces, got {hu_count}");

    // Countries that lacked provinces in the old SVG sources now have more than 5.
    for code in ["AL", "TN", "LY", "DZ", "MN"] {
        let ci = map.country_index(code).unwrap();
        let count = map.provinces.iter().filter(|p| p.country == ci).count();
        assert!(count > 5, "{code} must have > 5 provinces, got {count}");
    }

    // Check key province counts and target-size balance.
    assert!((2500..=3400).contains(&map.provinces.len()), "expected 2500..=3400 provinces, got {}", map.provinces.len());

    // Germany: 38 government districts (Berlin, Hamburg, Bremen stay single).
    let de = map.country_index("DE").unwrap();
    let de_count = map.provinces.iter().filter(|p| p.country == de).count();
    assert_eq!(de_count, 38, "Germany must have 38 provinces, got {de_count}");
    for id in ["DE-BE", "DE-HH", "DE-HB", "DE-BY-oberbayern", "DE-HE-giessen"] {
        assert!(map.province_index(id).is_some(), "missing German province {id}");
    }

    // United Kingdom: ~50-62 ceremonial-scale provinces with Greater London kept as one.
    let gb = map.country_index("GB").unwrap();
    let gb_count = map.provinces.iter().filter(|p| p.country == gb).count();
    assert!((48..=65).contains(&gb_count), "UK expected 48..=65 provinces, got {gb_count}");
    assert!(map.province_index("GB-greater-london").is_some(), "missing GB-greater-london");

    // Target-size countries (avg ~4,000 km², hard min 2,000 km²).
    for (code, lo, hi) in [
        ("SI", 4, 6),
        ("MK", 5, 8),
        ("XK", 2, 4),
        ("ME", 3, 4),
        ("MD", 7, 10),
        ("CH", 8, 12),
        ("LV", 14, 18),
        ("AZ", 18, 24),
        ("NL", 8, 12),
        ("BE", 7, 11),
        ("IT", 65, 85),
        ("IE", 15, 20),
        ("LK", 15, 20),
        ("BG", 27, 29),
    ] {
        let ci = map.country_index(code).unwrap();
        let count = map.provinces.iter().filter(|p| p.country == ci).count();
        assert!((lo..=hi).contains(&count), "{code} expected {lo}..={hi} provinces, got {count}");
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

    // Bosporus (TR-34) and Dardanelles (TR-17) remain open water (separate European/Asian coast rings).
    for strait_prov in ["TR-34", "TR-17"] {
        let pidx = map.province_index(strait_prov).unwrap();
        let arcs: Vec<_> = finest.borders.iter().filter(|b| b.right == NO_PROVINCE && b.left == pidx).collect();
        let mut parent: Vec<usize> = (0..arcs.len()).collect();
        let find = |parent: &mut [usize], mut x: usize| {
            while parent[x] != x {
                parent[x] = parent[parent[x]];
                x = parent[x];
            }
            x
        };
        let mut pt_map: HashMap<(u32, u32), usize> = HashMap::new();
        for (ai, b) in arcs.iter().enumerate() {
            for pt in [b.points[0], *b.points.last().unwrap()] {
                let k = (pt[0].to_bits(), pt[1].to_bits());
                if let Some(&other) = pt_map.get(&k) {
                    let ra = find(&mut parent, ai);
                    let rb = find(&mut parent, other);
                    if ra != rb {
                        parent[ra] = rb;
                    }
                } else {
                    pt_map.insert(k, ai);
                }
            }
        }
        let comps: BTreeSet<usize> = (0..arcs.len()).map(|i| find(&mut parent, i)).collect();
        assert!(comps.len() >= 2, "{strait_prov} strait collapsed to {} coast component(s)", comps.len());
    }

    // No province strictly inside one other province of the same country unless on the keep list
    // or a large federal/autonomous enclave (>= 1,000 km²).
    let keep_enclaves: BTreeSet<&str> = [
        "AT-9",
        "AU-ACT",
        "BE-BRU",
        "BG-22",
        "BR-DF",
        "BY-HM",
        "CZ-PR",
        "DE-BE",
        "FR-75",
        "HU-BU",
        "KZ-ALA",
        "KZ-ALA-almaty",
        "MN-1",
        "RO-B",
        "UA-30",
        "UZ-TK",
    ]
    .into_iter()
    .collect();
    let has_coast: BTreeSet<u16> = finest.borders.iter().filter(|b| b.right == NO_PROVINCE).map(|b| b.left).collect();
    for (p_idx, p) in map.provinces.iter().enumerate() {
        let me = p_idx as u16;
        if !has_coast.contains(&me) && p.neighbours.len() == 1 && map.provinces[p.neighbours[0] as usize].country == p.country {
            assert!(
                keep_enclaves.contains(p.id.as_str()) || p.area_km2 >= 8000.0,
                "unexpected small enclosed province {} ({:.1} km²) inside {}",
                p.id,
                p.area_km2,
                map.provinces[p.neighbours[0] as usize].id
            );
        }
    }

    // Land borders closed (including Iraq-Saudi border), real sea straits kept open.
    // Note: Natural Earth includes Lake Chad's surface inside admin-1 units, so NG and TD share a lake line.
    for (a, b) in [("ET", "KE"), ("KE", "SS"), ("OM", "YE"), ("BI", "CD"), ("IR", "PK"), ("IQ", "IR"), ("IQ", "SA"), ("LA", "MM")] {
        assert!(country_neighbours(&map, a).contains(b), "expected {a} and {b} to touch");
    }
    for (a, b) in [("TR", "CY"), ("TR", "CY-N"), ("GB", "FR"), ("ES", "MA"), ("SG", "MY"), ("DK", "SE")] {
        assert!(!country_neighbours(&map, a).contains(b), "expected water between {a} and {b}");
    }

    // Round-trip of the real baked world map is exact and compact (<= 5 MB).
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/world.map");
    let raw_file = std::fs::read(&path).unwrap();
    assert!(raw_file.len() <= 5 * 1024 * 1024, "world.map too large: {} bytes", raw_file.len());
    assert_eq!(MapData::from_bytes(&raw_file).unwrap(), map);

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

    // Area limits: every province lies in [2000, 100000] km² or is an allowed exception
    // (keep_all_provinces, kept city >= 100 km², single-province country, exclave >= 500 km²,
    // isolated island with no same-country land neighbour, or [[sparse]] <= 600,000 km²).
    let keep_all_cc: BTreeSet<&str> = ["TR", "PS"].into_iter().collect();
    let keep_city_ids: BTreeSet<&str> = [
        "HU-BU",
        "AT-9",
        "DE-BE",
        "DE-HH",
        "DE-HB",
        "BE-BRU",
        "CZ-PR",
        "RO-B",
        "BY-HM",
        "RU-MOW",
        "RU-SPE",
        "UA-30",
        "CN-BJ",
        "CN-SH",
        "CN-TJ",
        "CN-CQ",
        "JP-13",
        "UA-40",
        "BG-22",
        "HR-21",
        "KZ-ALA",
        "UZ-TK",
        "FR-75",
        "TH-10",
        "GB-greater-london",
    ]
    .into_iter()
    .collect();
    let mut cc_counts: HashMap<u16, usize> = HashMap::new();
    for p in &map.provinces {
        *cc_counts.entry(p.country).or_insert(0) += 1;
    }
    let has_foreign_border: BTreeSet<u16> = finest
        .borders
        .iter()
        .filter(|b| b.right != NO_PROVINCE && map.provinces[b.left as usize].country != map.provinces[b.right as usize].country)
        .flat_map(|b| [b.left, b.right])
        .collect();
    let mut area_violations = Vec::new();
    for (p_idx, p) in map.provinces.iter().enumerate() {
        let cc = map.countries[p.country as usize].code.as_str();
        let a = p.area_km2 as f64;
        assert!(a <= 600_000.0, "province {} exceeds global sparse ceiling 600,000 km² ({a:.0})", p.id);
        let same_nbs = p.neighbours.iter().any(|&nb| map.provinces[nb as usize].country == p.country);
        if a < 2000.0 {
            let allowed = keep_all_cc.contains(cc)
                || (keep_city_ids.contains(p.id.as_str()) && a >= 100.0)
                || cc_counts[&p.country] <= 1
                || (!same_nbs && has_foreign_border.contains(&(p_idx as u16)) && a >= 500.0)
                || (!same_nbs && !has_foreign_border.contains(&(p_idx as u16)));
            if !allowed {
                area_violations.push((p.id.clone(), cc.to_owned(), a, "under 2000"));
            }
        } else if a > 100_000.0 {
            let is_sparse_prefix = [
                "RU-", "CA-", "US-AK", "GL-", "SE-BD", "DZ-", "LY-", "EG-", "ML-", "NE-", "TD-", "MR-", "SD-", "MA-14", "SA-", "OM-ZU",
                "YE-HD", "IQ-AN", "CN-XJ", "CN-XZ", "CN-NM", "CN-QH", "MN-", "KZ-", "TM-", "AU-", "BW-", "NA-", "ZA-NC", "BR-AM", "BR-PA",
                "BR-MT", "BR-RR", "BR-AC", "BR-AP", "PE-LOR", "PE-UCA", "CO-AMA", "VE-Z", "VE-F", "SR-SI", "BO-B", "AR-Z", "AR-U", "AR-R",
            ]
            .iter()
            .any(|pref| p.id.starts_with(pref));
            if !is_sparse_prefix {
                area_violations.push((p.id.clone(), cc.to_owned(), a, "over 100000 non-sparse"));
            }
        }
    }
    assert!(area_violations.is_empty(), "area limit violations found: {area_violations:?}");

    // Turkish names table parses cleanly and carries expected new/split entries.
    let tr_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/names_tr.ron");
    let tr_text = std::fs::read_to_string(&tr_path).unwrap();
    let tr_map: std::collections::BTreeMap<String, String> = ron::from_str(&tr_text).expect("names_tr.ron must parse");
    for (id, expected) in [
        ("DE-BY-oberbayern", "Yukarı Bavyera"),
        ("DE-BY-unterfranken", "Aşağı Frankonya"),
        ("GB-greater-london", "Büyük Londra"),
        ("AZ-nakhchivan", "Nahçıvan"),
        ("RU-KYA-1", "Krasnoyarsk (Kuzey)"),
        ("RU-SA-1", "Yakutistan (Kuzeybatı)"),
    ] {
        assert_eq!(tr_map.get(id).map(String::as_str), Some(expected), "bad Turkish name for {id}");
    }
}
