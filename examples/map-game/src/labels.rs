//! Pure country-label placement and zoom-aware sizing.
//!
//! Each country with at least one province gets one label placed on its largest connected
//! component, sized by the square root of that country's area, and hidden when the label would
//! not fit inside the component at the current zoom.

use std::collections::VecDeque;

use crate::map::MapData;

const MIN_FONT_PX: f32 = 10.0;
const MAX_FONT_PX: f32 = 28.0;
/// Estimated glyph width in ems for bold Inter uppercase/mixed country names.
const CHAR_WIDTH_EM: f32 = 0.58;
const WIDTH_FIT: f32 = 0.90;
const HEIGHT_FIT: f32 = 0.85;

/// Precomputed placement for one country's map label.
#[derive(Debug, Clone, PartialEq)]
pub struct CountryLabel {
    pub country: u16,
    pub name: String,
    pub position: [f32; 2],
    /// `[min_x, min_y, max_x, max_y]` of the country's largest connected component.
    pub component_bounds: [f32; 4],
    pub area_km2: f32,
    /// Linear RGBA text colour picked for contrast against the country fill.
    pub color: [f32; 4],
}

type BestComponent = (f32, [f32; 2], [f32; 4]);

/// Computes one label per country that owns at least one province.
pub fn compute_country_labels(map: &MapData, owners: &[u16]) -> Vec<CountryLabel> {
    let n = map.provinces.len().min(owners.len());
    let mut visited = vec![false; n];
    let mut best: Vec<Option<BestComponent>> = vec![None; map.countries.len()];
    let mut total_area = vec![0.0f32; map.countries.len()];
    let mut queue = VecDeque::new();
    let mut comp = Vec::new();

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
        if slot.as_ref().is_none_or(|(best_area, _, _)| comp_area > *best_area) {
            let centroid = [sum_x / comp_area, sum_y / comp_area];
            let pos = snap_if_far(map, &comp, centroid);
            *slot = Some((comp_area, pos, bounds));
        }
    }

    best.into_iter()
        .enumerate()
        .filter_map(|(i, slot)| {
            let (_, position, component_bounds) = slot?;
            let c = &map.countries[i];
            Some(CountryLabel {
                country: i as u16,
                name: c.name.clone(),
                position,
                component_bounds,
                area_km2: total_area[i],
                color: contrast_text_color(c.color),
            })
        })
        .collect()
}

/// Returns the label's logical font size at `logical_zoom`, or `None` when it would not fit.
pub fn label_font_size(label: &CountryLabel, logical_zoom: f32) -> Option<f32> {
    if !logical_zoom.is_finite() || logical_zoom <= 0.0 || label.name.is_empty() {
        return None;
    }
    let w_px = (label.component_bounds[2] - label.component_bounds[0]).max(0.0) * logical_zoom;
    let h_px = (label.component_bounds[3] - label.component_bounds[1]).max(0.0) * logical_zoom;
    let chars = label.name.chars().count().max(1) as f32;

    // Area-driven target size, gently growing as the player zooms closer.
    let area_scale = (label.area_km2.max(1.0).sqrt() * 0.025).clamp(0.75, 2.2);
    let desired = (10.0 * area_scale * logical_zoom.sqrt().clamp(0.75, 1.8)).clamp(MIN_FONT_PX, MAX_FONT_PX);

    let max_by_width = (w_px * WIDTH_FIT) / (chars * CHAR_WIDTH_EM);
    let max_by_height = h_px * HEIGHT_FIT / 1.1;
    let size = desired.min(max_by_width).min(max_by_height);
    (size >= MIN_FONT_PX).then_some(size)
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

fn contrast_text_color(rgb: [u8; 3]) -> [f32; 4] {
    let lum = 0.2126 * f32::from(rgb[0]) + 0.7152 * f32::from(rgb[1]) + 0.0722 * f32::from(rgb[2]);
    if lum > 155.0 { [0.08, 0.09, 0.11, 0.90] } else { [0.97, 0.96, 0.92, 0.90] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::map::demo;

    #[test]
    fn places_one_label_per_owned_country_and_hides_when_too_small() {
        let map = demo();
        let owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        let labels = compute_country_labels(&map, &owners);
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].name, "Aland");
        assert!(labels[0].position[0] < labels[1].position[0]);
        assert!(labels[1].position[0] < labels[2].position[0]);

        // Huge zoom fits; tiny zoom hides.
        assert!(label_font_size(&labels[0], 2.0).is_some());
        assert_eq!(label_font_size(&labels[0], 0.05), None);

        // Annexing all of Beland removes Beland's label.
        let mut owned_by_aa = owners;
        for o in &mut owned_by_aa {
            if *o == 1 {
                *o = 0;
            }
        }
        let labels = compute_country_labels(&map, &owned_by_aa);
        assert_eq!(labels.len(), 2);
        assert!(labels[0].area_km2 > labels[1].area_km2);
    }

    #[test]
    fn uses_largest_connected_component_and_scales_size_by_area() {
        let map = demo();
        let mut owners: Vec<u16> = map.provinces.iter().map(|p| p.country).collect();
        // Give AA one detached province inside CC while AA's main block stays in the west.
        let far = map.province_index("CC-08").unwrap() as usize;
        owners[far] = 0;
        let labels = compute_country_labels(&map, &owners);
        let aa = labels.iter().find(|l| l.country == 0).unwrap();
        let cc = labels.iter().find(|l| l.country == 2).unwrap();
        assert!(aa.position[0] < 0.0, "label stays on largest component: {:?}", aa.position);
        assert!(aa.area_km2 > cc.area_km2);
        let sa = label_font_size(aa, 1.5).unwrap();
        let sc = label_font_size(cc, 1.5).unwrap();
        assert!(sa >= sc, "larger country gets >= font size: {sa} vs {sc}");
    }
}
