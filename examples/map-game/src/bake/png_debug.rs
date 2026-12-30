//! Software rasterizer writing debug PNG snapshots of a baked [`MapData`].

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use crate::bake::proj::{lat_to_y, lon_to_x};
use crate::map::{MapData, NO_PROVINCE};

const OCEAN: [u8; 3] = [38, 66, 98];
const PROV_LINE: [u8; 3] = [60, 60, 60];
const COAST_LINE: [u8; 3] = [20, 30, 42];
const COUNTRY_LINE: [u8; 3] = [18, 18, 18];

/// Renders `map`'s finest LOD to a PNG file. `bounds_deg = Some([west, south, east, north])` selects a geographic crop.
pub fn render_debug_png(map: &MapData, out_path: &Path, bounds_deg: Option<[f64; 4]>, max_size: u32) -> Result<(), String> {
    let [min_x, min_y, max_x, max_y] = if let Some([w, s, e, n]) = bounds_deg {
        [lon_to_x(w), lat_to_y(s), lon_to_x(e), lat_to_y(n)]
    } else {
        [map.bounds[0] as f64, map.bounds[1] as f64, map.bounds[2] as f64, map.bounds[3] as f64]
    };
    let span_x = (max_x - min_x).max(1e-6);
    let span_y = (max_y - min_y).max(1e-6);
    let (width, height) = if span_x >= span_y {
        let h = ((max_size as f64 * span_y / span_x).round() as u32).max(1);
        (max_size.max(1), h)
    } else {
        let w = ((max_size as f64 * span_x / span_y).round() as u32).max(1);
        (w, max_size.max(1))
    };

    let mut rgb = vec![0u8; (width * height * 3) as usize];
    for px in rgb.as_chunks_mut::<3>().0 {
        px.copy_from_slice(&OCEAN);
    }

    let to_px = |p: [f32; 2]| -> [f64; 2] {
        let u = (p[0] as f64 - min_x) / span_x * (width as f64 - 1.0);
        let v = (max_y - p[1] as f64) / span_y * (height as f64 - 1.0);
        [u, v]
    };

    let lod = &map.lods[0];
    for (p_idx, prov) in map.provinces.iter().enumerate() {
        let base = map.countries[prov.country as usize].color;
        // Subtle deterministic shade shift per province makes intra-country divisions visible.
        let shade = ((p_idx.wrapping_mul(2654435761) >> 24) as i32 % 25) - 12;
        let col = [
            (base[0] as i32 + shade).clamp(0, 255) as u8,
            (base[1] as i32 + shade).clamp(0, 255) as u8,
            (base[2] as i32 + shade).clamp(0, 255) as u8,
        ];
        let [start, end] = lod.ranges[p_idx];
        let mut i = start as usize;
        while i + 2 < end as usize {
            let a = to_px(lod.positions[lod.indices[i] as usize]);
            let b = to_px(lod.positions[lod.indices[i + 1] as usize]);
            let c = to_px(lod.positions[lod.indices[i + 2] as usize]);
            fill_tri(&mut rgb, width, height, a, b, c, col);
            i += 3;
        }
    }

    // Draw borders in increasing visual weight: province borders, coasts, then country borders.
    for pass in 0..3 {
        for b in &lod.borders {
            let is_coast = b.right == NO_PROVINCE;
            let is_country = !is_coast && map.provinces[b.left as usize].country != map.provinces[b.right as usize].country;
            let (draw, color, thick) = match pass {
                0 if !is_coast && !is_country => (true, PROV_LINE, 0i32),
                1 if is_coast => (true, COAST_LINE, 0i32),
                2 if is_country => (true, COUNTRY_LINE, 1i32),
                _ => (false, OCEAN, 0),
            };
            if !draw {
                continue;
            }
            for w in b.points.windows(2) {
                let p0 = to_px(w[0]);
                let p1 = to_px(w[1]);
                draw_line(&mut rgb, width, height, p0, p1, color, thick);
            }
        }
    }

    if let Some(parent) = out_path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    let file = File::create(out_path).map_err(|e| format!("create {}: {e}", out_path.display()))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgb);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().map_err(|e| format!("PNG header: {e}"))?;
    writer.write_image_data(&rgb).map_err(|e| format!("PNG write: {e}"))?;
    Ok(())
}

fn fill_tri(rgb: &mut [u8], w: u32, h: u32, a: [f64; 2], b: [f64; 2], c: [f64; 2], col: [u8; 3]) {
    let min_x = a[0].min(b[0]).min(c[0]).floor().max(0.0) as i32;
    let max_x = a[0].max(b[0]).max(c[0]).ceil().min(w as f64 - 1.0) as i32;
    let min_y = a[1].min(b[1]).min(c[1]).floor().max(0.0) as i32;
    let max_y = a[1].max(b[1]).max(c[1]).ceil().min(h as f64 - 1.0) as i32;
    if min_x > max_x || min_y > max_y {
        return;
    }
    let area = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    if area.abs() < 1e-6 {
        return;
    }
    let sign = if area > 0.0 { 1.0 } else { -1.0 };
    for y in min_y..=max_y {
        let py = y as f64 + 0.5;
        for x in min_x..=max_x {
            let px = x as f64 + 0.5;
            let e0 = ((b[0] - a[0]) * (py - a[1]) - (b[1] - a[1]) * (px - a[0])) * sign;
            let e1 = ((c[0] - b[0]) * (py - b[1]) - (c[1] - b[1]) * (px - b[0])) * sign;
            let e2 = ((a[0] - c[0]) * (py - c[1]) - (a[1] - c[1]) * (px - c[0])) * sign;
            if e0 >= -1e-6 && e1 >= -1e-6 && e2 >= -1e-6 {
                let idx = ((y as u32 * w + x as u32) * 3) as usize;
                rgb[idx..idx + 3].copy_from_slice(&col);
            }
        }
    }
}

fn draw_line(rgb: &mut [u8], w: u32, h: u32, p0: [f64; 2], p1: [f64; 2], col: [u8; 3], half_thick: i32) {
    let min_x = p0[0].min(p1[0]);
    let max_x = p0[0].max(p1[0]);
    let min_y = p0[1].min(p1[1]);
    let max_y = p0[1].max(p1[1]);
    if max_x < -2.0 || min_x > w as f64 + 1.0 || max_y < -2.0 || min_y > h as f64 + 1.0 {
        return;
    }
    let steps = (p1[0] - p0[0]).abs().max((p1[1] - p0[1]).abs()).ceil() as i32;
    let steps = steps.max(1);
    for s in 0..=steps {
        let t = s as f64 / steps as f64;
        let x = (p0[0] + (p1[0] - p0[0]) * t).round() as i32;
        let y = (p0[1] + (p1[1] - p0[1]) * t).round() as i32;
        for dy in -half_thick..=half_thick {
            let yy = y + dy;
            if yy < 0 || yy >= h as i32 {
                continue;
            }
            for dx in -half_thick..=half_thick {
                let xx = x + dx;
                if xx < 0 || xx >= w as i32 {
                    continue;
                }
                let idx = ((yy as u32 * w + xx as u32) * 3) as usize;
                rgb[idx..idx + 3].copy_from_slice(&col);
            }
        }
    }
}
