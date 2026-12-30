//! A small made-up map for tests: three countries of 2 x 4 square provinces in one row.

use super::format::{Border, Country, Lod, MapData, NO_PROVINCE, Province};

const COLUMNS: usize = 6;
const ROWS: usize = 4;
const SIZE: f32 = 40.0;

/// `AA`, `BB`, `CC` from west to east, provinces `AA-01`..`AA-08`, 40 units wide, centred on the
/// origin. One level of detail.
pub fn demo() -> MapData {
    let origin = [-(COLUMNS as f32) * SIZE / 2.0, -(ROWS as f32) * SIZE / 2.0];
    let at = |c: usize, r: usize| [origin[0] + c as f32 * SIZE, origin[1] + r as f32 * SIZE];
    // Two columns per country, column by column, so that the ids come out sorted.
    let index = |c: usize, r: usize| (c * ROWS + r) as u16;
    let mut provinces = Vec::new();
    let mut lod = Lod { error: 0.0, positions: vec![], indices: vec![], ranges: vec![], borders: vec![] };
    let codes = ["AA", "BB", "CC"];
    for c in 0..COLUMNS {
        for r in 0..ROWS {
            let (low, high) = (at(c, r), at(c + 1, r + 1));
            let mut neighbours = Vec::new();
            let mut side = |inside: bool, other: (usize, usize), a: [f32; 2], b: [f32; 2]| {
                let me = index(c, r);
                let other = if inside { index(other.0, other.1) } else { NO_PROVINCE };
                if inside {
                    neighbours.push(other);
                }
                if !inside || me < other {
                    lod.borders.push(Border { left: me, right: other, points: vec![a, b] });
                }
            };
            // Counter-clockwise, so the province is on the left.
            side(r > 0, (c, r.wrapping_sub(1)), low, [high[0], low[1]]);
            side(c + 1 < COLUMNS, (c + 1, r), [high[0], low[1]], high);
            side(r + 1 < ROWS, (c, r + 1), high, [low[0], high[1]]);
            side(c > 0, (c.wrapping_sub(1), r), [low[0], high[1]], low);
            neighbours.sort_unstable();
            let first = lod.positions.len() as u32;
            lod.positions.extend([low, [high[0], low[1]], high, [low[0], high[1]]]);
            let start = lod.indices.len() as u32;
            lod.indices.extend([0, 1, 2, 0, 2, 3].map(|i| first + i));
            lod.ranges.push([start, start + 6]);
            let country = c / 2;
            let number = (c % 2) * ROWS + r + 1;
            provinces.push(Province {
                id: format!("{}-{number:02}", codes[country]),
                name: format!("Province {number}"),
                country: country as u16,
                center: [(low[0] + high[0]) / 2.0, (low[1] + high[1]) / 2.0],
                bounds: [low[0], low[1], high[0], high[1]],
                area_km2: 1000.0,
                neighbours,
            });
        }
    }
    let country = |code: &str, name: &str, color| Country { code: code.into(), name: name.into(), color };
    let [min, max] = [at(0, 0), at(COLUMNS, ROWS)];
    MapData {
        bounds: [min[0], min[1], max[0], max[1]],
        countries: vec![
            country("AA", "Aland", [200, 80, 70]),
            country("BB", "Beland", [80, 150, 90]),
            country("CC", "Celand", [70, 100, 190]),
        ],
        provinces,
        lods: vec![lod],
    }
}
