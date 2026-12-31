//! Country-label placement, shape fitting, zoom-aware sizing, and collision culling.
//!
//! Each country with at least one province gets one label placed inside its largest connected
//! component (using horizontal/vertical cross-spans over the coarsest LOD triangles so curved or
//! concave countries like Norway, Chile, Algeria, and Morocco keep labels inside their shape).
//! Labels are sorted by country area descending so larger countries win overlap conflicts, clipped
//! clear of the viewport edges and top bar panel, and drawn with consistent readable ink.

use std::collections::VecDeque;

use crate::camera::MapCamera;
use crate::country_names::country_display_name;
use crate::map::{Lod, MapData};
use crate::text::Lang;

const MIN_FONT_PX: f32 = 10.0;
const MAX_FONT_PX: f32 = 24.0;
/// Conservative average glyph width in ems for bold Inter (covers Turkish diacritics and caps).
const CHAR_WIDTH_EM: f32 = 0.62;
const LINE_HEIGHT_EM: f32 = 1.28;
const WIDTH_FIT: f32 = 0.88;
const HEIGHT_FIT: f32 = 0.84;
const LABEL_PAD_X_PX: f32 = 6.0;
const LABEL_PAD_Y_PX: f32 = 4.0;
/// Consistent readable warm off-white ink paired with a dark drop shadow.
pub const LABEL_COLOR: [f32; 4] = [0.97, 0.96, 0.92, 0.95];
pub const LABEL_SHADOW_COLOR: [f32; 4] = [0.04, 0.06, 0.09, 0.78];

/// Precomputed placement for one country's map label (sorted by `area_km2` descending).
#[derive(Debug, Clone, PartialEq)]
pub struct CountryLabel {
    pub country: u16,
    pub name: String,
    pub position: [f32; 2],
    /// `[min_x, min_y, max_x, max_y]` of the country's largest connected component.
    pub component_bounds: [f32; 4],
    /// Interior horizontal span available around `position` in world units.
    pub fit_width: f32,
    /// Interior vertical span available around `position` in world units.
    pub fit_height: f32,
    pub area_km2: f32,
    /// Linear RGBA text colour.
    pub color: [f32; 4],
}

/// One label selected for drawing at the current camera state.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VisibleLabel {
    pub label_index: usize,
    pub country: u16,
    pub size: f32,
}

#[derive(Clone, Copy)]
struct BestComponent {
    area_km2: f32,
    position: [f32; 2],
    bounds: [f32; 4],
    fit_width: f32,
    fit_height: f32,
}

/// Computes the bounding box `[min_x, min_y, max_x, max_y]` of `country`'s largest connected
/// land component (by area), ignoring far islands and detached enclaves.
pub fn main_component_bounds(map: &MapData, owners: &[u16], country: u16) -> Option<[f32; 4]> {
    let n = map.provinces.len().min(owners.len());
    let mut visited = vec![false; n];
    let mut queue = VecDeque::new();
    let mut best: Option<(f32, [f32; 4])> = None;

    for start in 0..n {
        if visited[start] || owners[start] != country {
            continue;
        }
        visited[start] = true;
        queue.push_back(start);
        let mut comp_area = 0.0f32;
        let mut bounds = map.provinces[start].bounds;

        while let Some(u) = queue.pop_front() {
            let p = &map.provinces[u];
            comp_area += p.area_km2.max(1e-3);
            bounds[0] = bounds[0].min(p.bounds[0]);
            bounds[1] = bounds[1].min(p.bounds[1]);
            bounds[2] = bounds[2].max(p.bounds[2]);
            bounds[3] = bounds[3].max(p.bounds[3]);
            for &nb in &p.neighbours {
                let ni = nb as usize;
                if ni < n && !visited[ni] && owners[ni] == country {
                    visited[ni] = true;
                    queue.push_back(ni);
                }
            }
        }

        if best.is_none_or(|(a, _)| comp_area > a) {
            best = Some((comp_area, bounds));
        }
    }
    best.map(|(_, b)| b)
}

/// Computes one label per country that owns at least one province, localized for `lang` and
/// sorted by total country area descending so larger countries win collision resolution.
pub fn compute_country_labels(map: &MapData, owners: &[u16], lang: Lang) -> Vec<CountryLabel> {
    let n = map.provinces.len().min(owners.len());
    let lod = map.lods.last();
    let mut visited = vec![false; n];
    let mut best: Vec<Option<BestComponent>> = vec![None; map.countries.len()];
    let mut total_area = vec![0.0f32; map.countries.len()];
    let mut queue = VecDeque::new();
    let mut comp = Vec::new();
    let mut hits = Vec::new();

    for start in 0..n {
        let country = owners[start];
        if country as usize >= map.countries.len() {
            continue;
        }
        total_area[country as usize] += map.provinces[start].area_km2.max(0.0);
        if visited[start] {
            continue;
        }
        visited[start] = true;
        queue.push_back(start);
        comp.clear();
        let mut comp_area = 0.0f32;
        let mut sum_x = 0.0f32;
        let mut sum_y = 0.0f32;
        let mut bounds = map.provinces[start].bounds;

        while let Some(u) = queue.pop_front() {
            let p = &map.provinces[u];
            let w = p.area_km2.max(1e-3);
            comp.push(u);
            comp_area += w;
            sum_x += p.center[0] * w;
            sum_y += p.center[1] * w;
            bounds[0] = bounds[0].min(p.bounds[0]);
            bounds[1] = bounds[1].min(p.bounds[1]);
            bounds[2] = bounds[2].max(p.bounds[2]);
            bounds[3] = bounds[3].max(p.bounds[3]);
            for &nb in &p.neighbours {
                let ni = nb as usize;
                if ni < n && !visited[ni] && owners[ni] == country {
                    visited[ni] = true;
                    queue.push_back(ni);
                }
            }
        }

        let slot = &mut best[country as usize];
        if slot.is_none_or(|b| comp_area > b.area_km2) {
            let centroid = [sum_x / comp_area, sum_y / comp_area];
            let (position, fit_width, fit_height) = fit_in_component(map, lod, &comp, centroid, bounds, &mut hits);
            *slot = Some(BestComponent { area_km2: comp_area, position, bounds, fit_width, fit_height });
        }
    }

    let mut out: Vec<CountryLabel> = best
        .into_iter()
        .enumerate()
        .filter_map(|(i, slot)| {
            let b = slot?;
            let c = &map.countries[i];
            let name = country_display_name(lang, &c.code, &c.name).to_string();
            Some(CountryLabel {
                country: i as u16,
                name,
                position: b.position,
                component_bounds: b.bounds,
                fit_width: b.fit_width,
                fit_height: b.fit_height,
                area_km2: total_area[i],
                color: LABEL_COLOR,
            })
        })
        .collect();

    out.sort_unstable_by(|a, b| b.area_km2.total_cmp(&a.area_km2).then_with(|| a.country.cmp(&b.country)));
    out
}

/// Returns the label's logical font size at `logical_zoom`, or `None` when it would not fit inside
/// the country's interior shape. Mini-states naturally return `None` until zoomed in close.
pub fn label_font_size(label: &CountryLabel, logical_zoom: f32) -> Option<f32> {
    if !logical_zoom.is_finite() || logical_zoom <= 0.0 || label.name.is_empty() {
        return None;
    }
    let w_px = label.fit_width.max(0.0) * logical_zoom;
    let h_px = label.fit_height.max(0.0) * logical_zoom;
    let chars = label.name.chars().count().max(1) as f32;

    let area_scale = (label.area_km2.max(1.0).sqrt() * 0.022).clamp(0.75, 1.9);
    let desired = (10.0 * area_scale * logical_zoom.sqrt().clamp(0.78, 1.6)).clamp(MIN_FONT_PX, MAX_FONT_PX);

    let max_by_width = (w_px * WIDTH_FIT) / (chars * CHAR_WIDTH_EM);
    let max_by_height = (h_px * HEIGHT_FIT) / LINE_HEIGHT_EM;
    let size = desired.min(max_by_width).min(max_by_height);
    (size >= MIN_FONT_PX).then_some(size)
}

/// Picks the visible, non-overlapping labels for the current camera and viewport.
/// `labels` should come from [`compute_country_labels`] (sorted largest-area-first).
/// Labels that touch viewport edges or the top bar (`y < top_inset_px`) are dropped.
pub fn layout_visible_labels(
    labels: &[CountryLabel],
    camera: &MapCamera,
    scale_factor: f32,
    top_inset_px: f32,
    edge_margin_px: f32,
) -> Vec<VisibleLabel> {
    let scale = if scale_factor.is_finite() && scale_factor > 0.0 { scale_factor } else { 1.0 };
    let logical_zoom = camera.logical_zoom(scale);
    let (vp_w, vp_h) = camera.viewport();
    let log_w = vp_w as f32 / scale;
    let log_h = vp_h as f32 / scale;
    let min_x = edge_margin_px;
    let max_x = log_w - edge_margin_px;
    let min_y = top_inset_px.max(edge_margin_px);
    let max_y = log_h - edge_margin_px;
    if max_x <= min_x || max_y <= min_y {
        return Vec::new();
    }

    let mut accepted: Vec<[f32; 4]> = Vec::new();
    let mut visible: Vec<VisibleLabel> = Vec::new();
    for (idx, label) in labels.iter().enumerate() {
        let Some(size) = label_font_size(label, logical_zoom) else { continue };
        let screen = camera.world_to_screen(label.position);
        let sx = screen[0] / scale;
        let sy = screen[1] / scale;
        let chars = label.name.chars().count().max(1) as f32;
        let half_w = chars * size * CHAR_WIDTH_EM * 0.5 + LABEL_PAD_X_PX * 0.5;
        let half_h = size * LINE_HEIGHT_EM * 0.5 + LABEL_PAD_Y_PX * 0.5;
        let rect = [sx - half_w, sy - half_h, sx + half_w, sy + half_h];

        if rect[0] < min_x || rect[2] > max_x || rect[1] < min_y || rect[3] > max_y {
            continue;
        }
        if accepted.iter().any(|r| rects_overlap(rect, *r)) {
            continue;
        }
        accepted.push(rect);
        visible.push(VisibleLabel { label_index: idx, country: label.country, size });
    }
    visible
}

#[inline]
fn rects_overlap(a: [f32; 4], b: [f32; 4]) -> bool {
    a[0] < b[2] && a[2] > b[0] && a[1] < b[3] && a[3] > b[1]
}

/// Evaluates candidate interior points inside `comp` using cross-spans against `lod` triangles,
/// returning `(position, fit_width, fit_height)`.
fn fit_in_component(
    map: &MapData,
    lod: Option<&Lod>,
    comp: &[usize],
    centroid: [f32; 2],
    bounds: [f32; 4],
    hits: &mut Vec<f32>,
) -> ([f32; 2], f32, f32) {
    let bw = (bounds[2] - bounds[0]).max(0.0);
    let bh = (bounds[3] - bounds[1]).max(0.0);
    let Some(lod) = lod else {
        let pos = snap_if_far(map, comp, centroid);
        return (pos, bw, bh);
    };

    let pad = lod.error + 0.5;
    let eval_pt = |pt: [f32; 2], hits: &mut Vec<f32>| -> Option<([f32; 2], f32, f32)> {
        let (x0, x1) = ray_span(map, lod, comp, Ray { fixed: pt[1], target: pt[0], horizontal: true, pad }, hits)?;
        let xm = (x0 + x1) * 0.5;
        let (y0, y1) = ray_span(map, lod, comp, Ray { fixed: xm, target: pt[1], horizontal: false, pad }, hits)?;
        let ym = (y0 + y1) * 0.5;
        Some(([xm, ym], x1 - x0, y1 - y0))
    };

    let mut best: Option<(f32, [f32; 2], f32, f32)> = None;
    let consider = |best: &mut Option<(f32, [f32; 2], f32, f32)>, res: ([f32; 2], f32, f32)| {
        let (pos, w, h) = res;
        let score = w.min(h * 3.0) * (1.0 + 0.05 * w.min(bw));
        if best.is_none_or(|(s, _, _, _)| score > s) {
            *best = Some((score, pos, w, h));
        }
    };

    // Fast path: most countries fit cleanly around their area-weighted centroid.
    let mut centroid_ok = false;
    if let Some(res) = eval_pt(centroid, hits) {
        centroid_ok = res.1 >= 0.42 * bw && res.2 >= 0.42 * bh;
        consider(&mut best, res);
    }

    // Concave/curved countries (Norway, Chile, Croatia, etc.) also sample up to 4 largest provinces.
    if !centroid_ok && comp.len() > 1 {
        let mut top: Vec<(f32, usize)> = comp.iter().map(|&i| (map.provinces[i].area_km2, i)).collect();
        if top.len() > 4 {
            top.select_nth_unstable_by(4, |a, b| b.0.total_cmp(&a.0));
            top.truncate(4);
        }
        for (_, i) in top {
            if let Some(res) = eval_pt(map.provinces[i].center, hits) {
                consider(&mut best, res);
            }
        }
    }

    if let Some((_, pos, mut w, h)) = best {
        // Re-check horizontal span at a slight vertical band around the winning position so wedge
        // or curved shapes do not let wide labels spill into neighbours.
        for dy in [-0.14 * h, 0.14 * h] {
            let ray = Ray { fixed: pos[1] + dy, target: pos[0], horizontal: true, pad };
            if let Some((bx0, bx1)) = ray_span(map, lod, comp, ray, hits) {
                w = w.min(bx1 - bx0);
            }
        }
        return (pos, w.min(bw), h.min(bh));
    }

    let pos = snap_if_far(map, comp, centroid);
    (pos, bw * 0.5, bh * 0.5)
}

#[derive(Clone, Copy)]
struct Ray {
    fixed: f32,
    target: f32,
    horizontal: bool,
    pad: f32,
}

/// Computes the contiguous interval `[lo, hi]` containing `ray.target` along an axis-aligned line
/// (`horizontal`: fixed `y = ray.fixed`, sweeping `x`; otherwise fixed `x = ray.fixed`, sweeping `y`)
/// over all triangles of `comp`, skipping provinces whose bounds do not cross `ray.fixed`.
fn ray_span(map: &MapData, lod: &Lod, comp: &[usize], ray: Ray, hits: &mut Vec<f32>) -> Option<(f32, f32)> {
    hits.clear();
    let (a_i, s_i, b_lo, b_hi) = if ray.horizontal { (1, 0, 1, 3) } else { (0, 1, 0, 2) };
    let fixed = ray.fixed;
    let target = ray.target;
    let pad = ray.pad;
    let positions = &lod.positions;
    let indices = &lod.indices;

    for &prov in comp {
        let pb = map.provinces[prov].bounds;
        if pb[b_lo] - pad > fixed || pb[b_hi] + pad < fixed {
            continue;
        }
        let [start, end] = lod.ranges[prov];
        let mut idx = start as usize;
        let stop = end as usize;
        while idx + 2 < stop {
            let p0 = positions[indices[idx] as usize];
            let p1 = positions[indices[idx + 1] as usize];
            let p2 = positions[indices[idx + 2] as usize];
            let tri = [(p0, p1), (p1, p2), (p2, p0)];
            for (u, v) in tri {
                let ua = u[a_i];
                let va = v[a_i];
                if (ua <= fixed && va > fixed) || (va <= fixed && ua > fixed) {
                    let t = (fixed - ua) / (va - ua);
                    hits.push(u[s_i] + t * (v[s_i] - u[s_i]));
                }
            }
            idx += 3;
        }
    }

    if hits.len() < 2 {
        return None;
    }
    hits.sort_unstable_by(f32::total_cmp);
    // Neighbouring provinces share internal edges crossed twice, so odd-multiplicity crossings
    // isolate the outer shell of the connected component.
    let mut open_x: Option<f32> = None;
    let mut i = 0usize;
    let eps = 1e-4_f32;
    while i < hits.len() {
        let mut j = i + 1;
        while j < hits.len() && (hits[j] - hits[i]).abs() <= eps {
            j += 1;
        }
        if (j - i) % 2 == 1 {
            let x = hits[i];
            if let Some(lo) = open_x {
                if lo <= target && target <= x {
                    return Some((lo, x));
                }
                open_x = None;
            } else {
                open_x = Some(x);
            }
        }
        i = j;
    }
    None
}

/// Keeps the centroid when it lies inside one of the component's province boxes; otherwise snaps
/// to the closest province center so concave countries don't place labels over neighbours or sea.
fn snap_if_far(map: &MapData, comp: &[usize], centroid: [f32; 2]) -> [f32; 2] {
    let inside_any = comp.iter().any(|&i| {
        let b = map.provinces[i].bounds;
        centroid[0] >= b[0] && centroid[0] <= b[2] && centroid[1] >= b[1] && centroid[1] <= b[3]
    });
    if inside_any {
        return centroid;
    }
    comp.iter()
        .map(|&i| map.provinces[i].center)
        .min_by(|a, b| {
            let da = (a[0] - centroid[0]).powi(2) + (a[1] - centroid[1]).powi(2);
            let db = (b[0] - centroid[0]).powi(2) + (b[1] - centroid[1]).powi(2);
            da.total_cmp(&db)
        })
        .unwrap_or(centroid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;

    #[test]
    fn places_one_label_per_owned_country_and_hides_when_too_small() {
        let map = demo();
        let owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        let labels = compute_country_labels(&map, &owners, Lang::En);
        assert_eq!(labels.len(), 3);
        let aa = labels.iter().find(|l| l.country == 0).unwrap();
        let bb = labels.iter().find(|l| l.country == 1).unwrap();
        let cc = labels.iter().find(|l| l.country == 2).unwrap();
        assert_eq!(aa.name, "Aland");
        assert!(aa.position[0] < bb.position[0]);
        assert!(bb.position[0] < cc.position[0]);
        assert!((aa.fit_width - 80.0).abs() < 1.0, "fit_width={}", aa.fit_width);
        assert!((aa.fit_height - 160.0).abs() < 1.0, "fit_height={}", aa.fit_height);

        // Huge zoom fits; tiny zoom hides.
        assert!(label_font_size(aa, 2.0).is_some());
        assert_eq!(label_font_size(aa, 0.05), None);

        // Annexing all of Beland removes Beland's label and sorts Aland first.
        let mut owned_by_aa = owners;
        for o in &mut owned_by_aa {
            if *o == 1 {
                *o = 0;
            }
        }
        let labels = compute_country_labels(&map, &owned_by_aa, Lang::En);
        assert_eq!(labels.len(), 2);
        assert_eq!(labels[0].country, 0);
        assert!(labels[0].area_km2 > labels[1].area_km2);
    }

    #[test]
    fn uses_largest_connected_component_and_scales_size_by_area() {
        let map = demo();
        let mut owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        let far = map.province_index("CC-08").unwrap() as usize;
        owners[far] = 0;
        let labels = compute_country_labels(&map, &owners, Lang::En);
        let aa = labels.iter().find(|l| l.country == 0).unwrap();
        let cc = labels.iter().find(|l| l.country == 2).unwrap();
        assert!(aa.position[0] < 0.0, "label stays on largest component: {:?}", aa.position);
        assert!(aa.area_km2 > cc.area_km2);
        let sa = label_font_size(aa, 1.5).unwrap();
        let sc = label_font_size(cc, 1.5).unwrap();
        assert!(sa >= sc, "larger country gets >= font size: {sa} vs {sc}");
    }

    #[test]
    fn drops_smaller_label_on_overlap_and_respects_top_bar() {
        let labels = vec![
            CountryLabel {
                country: 0,
                name: "Bigland".into(),
                position: [0.0, 0.0],
                component_bounds: [-100.0, -50.0, 100.0, 50.0],
                fit_width: 200.0,
                fit_height: 100.0,
                area_km2: 1000.0,
                color: LABEL_COLOR,
            },
            CountryLabel {
                country: 1,
                name: "Small".into(),
                position: [5.0, 2.0],
                component_bounds: [-40.0, -20.0, 50.0, 20.0],
                fit_width: 90.0,
                fit_height: 40.0,
                area_km2: 200.0,
                color: LABEL_COLOR,
            },
            CountryLabel {
                country: 2,
                name: "Topped".into(),
                position: [0.0, 48.0],
                component_bounds: [-60.0, 35.0, 60.0, 60.0],
                fit_width: 120.0,
                fit_height: 25.0,
                area_km2: 500.0,
                color: LABEL_COLOR,
            },
        ];
        let cam = MapCamera::new([-100.0, -60.0, 100.0, 60.0], (800, 480));
        let vis = layout_visible_labels(&labels, &cam, 1.0, 80.0, 6.0);
        let ids: Vec<u16> = vis.iter().map(|v| v.country).collect();
        assert_eq!(ids, vec![0], "expected only Bigland (Small collides, Topped sits under top bar)");
    }

    #[test]
    fn uses_turkish_country_names_when_lang_is_tr() {
        let mut map = demo();
        map.countries[0].code = "TR".into();
        map.countries[0].name = "Turkey".into();
        map.countries.sort_by(|a, b| a.code.cmp(&b.code));
        let owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        let tr_labels = compute_country_labels(&map, &owners, Lang::Tr);
        let en_labels = compute_country_labels(&map, &owners, Lang::En);
        assert!(tr_labels.iter().any(|l| l.name == "Türkiye"));
        assert!(en_labels.iter().any(|l| l.name == "Turkey"));
    }

    #[test]
    fn main_component_bounds_ignores_far_island() {
        let map = demo();
        let mut owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        let base = main_component_bounds(&map, &owners, 0).unwrap();
        let far = map.province_index("CC-08").unwrap() as usize;
        owners[far] = 0;
        let with_island = main_component_bounds(&map, &owners, 0).unwrap();
        assert_eq!(base, with_island, "detached province must not stretch main land mass bounds");
        assert!(main_component_bounds(&map, &owners, 99).is_none());
    }
}
