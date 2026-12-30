//! Minimal SVG reader and path parser for `mapsvg` files (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `Z/z`).

use crate::bake::proj::GeoViewBox;

/// One parsed `<path>` element in raw SVG coordinates.
#[derive(Debug, Clone)]
pub struct SvgPath {
    pub id: String,
    pub title: String,
    /// Closed subpaths (last point is not duplicated to equal first point).
    pub rings: Vec<Vec<[f64; 2]>>,
}

/// Parsed SVG document with its coordinate box and optional `geoViewBox`.
#[derive(Debug, Clone)]
pub struct SvgDoc {
    pub view_box: [f64; 4],
    pub geo_view_box: Option<GeoViewBox>,
    pub paths: Vec<SvgPath>,
}

/// Parses an SVG XML string, flattening cubic Beziers with `curve_tol` (in raw SVG units).
pub fn parse_svg(xml: &str, curve_tol: f64) -> Result<SvgDoc, String> {
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("XML parse error: {e}"))?;
    let root = doc.root_element();
    let view_box = parse_view_box(root)?;
    let geo_view_box = root.attributes().find(|a| a.name() == "geoViewBox").map(|a| parse_geo_view_box(a.value())).transpose()?;

    let mut paths = Vec::new();
    for node in root.descendants() {
        if node.is_element() && node.tag_name().name() == "path" {
            let Some(d) = node.attribute("d") else { continue };
            let id = node.attribute("id").unwrap_or("").trim().to_owned();
            let title = node.attribute("title").unwrap_or("").trim().to_owned();
            let rings = parse_path_data(d, curve_tol).map_err(|e| format!("path {id:?}: {e}"))?;
            if !rings.is_empty() {
                paths.push(SvgPath { id, title, rings });
            }
        }
    }
    Ok(SvgDoc { view_box, geo_view_box, paths })
}

fn parse_view_box(root: roxmltree::Node<'_, '_>) -> Result<[f64; 4], String> {
    if let Some(vb) = root.attribute("viewBox") {
        let nums: Vec<f64> = vb
            .split(|c: char| c.is_ascii_whitespace() || c == ',')
            .filter(|s| !s.is_empty())
            .map(|s| s.parse::<f64>().map_err(|e| format!("bad viewBox number {s:?}: {e}")))
            .collect::<Result<_, _>>()?;
        if nums.len() == 4 && nums[2] > 0.0 && nums[3] > 0.0 {
            return Ok([nums[0], nums[1], nums[2], nums[3]]);
        }
        return Err(format!("invalid viewBox {vb:?}"));
    }
    let w = parse_svg_len(root.attribute("width").ok_or("missing viewBox and width")?)?;
    let h = parse_svg_len(root.attribute("height").ok_or("missing viewBox and height")?)?;
    if w <= 0.0 || h <= 0.0 {
        return Err(format!("non-positive svg dimensions {w}x{h}"));
    }
    Ok([0.0, 0.0, w, h])
}

fn parse_svg_len(raw: &str) -> Result<f64, String> {
    let trimmed = raw.trim().trim_end_matches(|c: char| c.is_ascii_alphabetic());
    trimmed.parse::<f64>().map_err(|e| format!("bad SVG length {raw:?}: {e}"))
}

fn parse_geo_view_box(raw: &str) -> Result<GeoViewBox, String> {
    let nums: Vec<f64> = raw
        .split_ascii_whitespace()
        .map(|s| s.parse::<f64>().map_err(|e| format!("bad geoViewBox number {s:?}: {e}")))
        .collect::<Result<_, _>>()?;
    if nums.len() != 4 {
        return Err(format!("geoViewBox needs 4 numbers, got {:?}", nums));
    }
    Ok(GeoViewBox { west: nums[0], north: nums[1], east: nums[2], south: nums[3] })
}

/// Parses an SVG path `d` attribute into rings of raw coordinates.
pub fn parse_path_data(d: &str, curve_tol: f64) -> Result<Vec<Vec<[f64; 2]>>, String> {
    let mut lex = PathLexer::new(d);
    let mut rings: Vec<Vec<[f64; 2]>> = Vec::new();
    let mut cur: Vec<[f64; 2]> = Vec::new();
    let mut cx = 0.0_f64;
    let mut cy = 0.0_f64;
    let mut sx = 0.0_f64;
    let mut sy = 0.0_f64;
    let mut cmd: Option<u8> = None;

    while !lex.eof() {
        if let Some(c) = lex.next_cmd() {
            cmd = Some(c);
            if c == b'Z' || c == b'z' {
                if !cur.is_empty() {
                    rings.push(std::mem::take(&mut cur));
                }
                cx = sx;
                cy = sy;
            }
            continue;
        }
        let active = cmd.ok_or("number before path command")?;
        match active {
            b'M' => {
                if !cur.is_empty() {
                    rings.push(std::mem::take(&mut cur));
                }
                cx = lex.next_num()?;
                cy = lex.next_num()?;
                sx = cx;
                sy = cy;
                cur.push([cx, cy]);
                cmd = Some(b'L');
            }
            b'm' => {
                if !cur.is_empty() {
                    rings.push(std::mem::take(&mut cur));
                }
                cx += lex.next_num()?;
                cy += lex.next_num()?;
                sx = cx;
                sy = cy;
                cur.push([cx, cy]);
                cmd = Some(b'l');
            }
            b'L' => {
                cx = lex.next_num()?;
                cy = lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'l' => {
                cx += lex.next_num()?;
                cy += lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'H' => {
                cx = lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'h' => {
                cx += lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'V' => {
                cy = lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'v' => {
                cy += lex.next_num()?;
                cur.push([cx, cy]);
            }
            b'C' => {
                let p0 = [cx, cy];
                let p1 = [lex.next_num()?, lex.next_num()?];
                let p2 = [lex.next_num()?, lex.next_num()?];
                let p3 = [lex.next_num()?, lex.next_num()?];
                flatten_cubic(p0, p1, p2, p3, curve_tol.max(1e-4), 0, &mut cur);
                cx = p3[0];
                cy = p3[1];
            }
            b'c' => {
                let p0 = [cx, cy];
                let p1 = [cx + lex.next_num()?, cy + lex.next_num()?];
                let p2 = [cx + lex.next_num()?, cy + lex.next_num()?];
                let p3 = [cx + lex.next_num()?, cy + lex.next_num()?];
                flatten_cubic(p0, p1, p2, p3, curve_tol.max(1e-4), 0, &mut cur);
                cx = p3[0];
                cy = p3[1];
            }
            b'Z' | b'z' => return Err("unexpected number after closepath".into()),
            other => return Err(format!("unsupported path command '{}'", other as char)),
        }
    }
    if !cur.is_empty() {
        rings.push(cur);
    }
    Ok(rings)
}

fn flatten_cubic(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], tol: f64, depth: u8, out: &mut Vec<[f64; 2]>) {
    if depth >= 10 || cubic_flat_enough(p0, p1, p2, p3, tol) {
        out.push(p3);
        return;
    }
    let mid = |a: [f64; 2], b: [f64; 2]| [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
    let p01 = mid(p0, p1);
    let p12 = mid(p1, p2);
    let p23 = mid(p2, p3);
    let p012 = mid(p01, p12);
    let p123 = mid(p12, p23);
    let p0123 = mid(p012, p123);
    flatten_cubic(p0, p01, p012, p0123, tol, depth + 1, out);
    flatten_cubic(p0123, p123, p23, p3, tol, depth + 1, out);
}

fn cubic_flat_enough(p0: [f64; 2], p1: [f64; 2], p2: [f64; 2], p3: [f64; 2], tol: f64) -> bool {
    let dx = p3[0] - p0[0];
    let dy = p3[1] - p0[1];
    let len_sq = dx * dx + dy * dy;
    let tol_sq = tol * tol;
    if len_sq < 1e-18 {
        let d1 = (p1[0] - p0[0]).powi(2) + (p1[1] - p0[1]).powi(2);
        let d2 = (p2[0] - p0[0]).powi(2) + (p2[1] - p0[1]).powi(2);
        return d1.max(d2) <= tol_sq;
    }
    let d1 = ((p1[0] - p0[0]) * dy - (p1[1] - p0[1]) * dx).powi(2) / len_sq;
    let d2 = ((p2[0] - p0[0]) * dy - (p2[1] - p0[1]) * dx).powi(2) / len_sq;
    d1.max(d2) <= tol_sq
}

struct PathLexer<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> PathLexer<'a> {
    fn new(s: &'a str) -> Self {
        Self { bytes: s.as_bytes(), pos: 0 }
    }

    fn skip_sep(&mut self) {
        while self.pos < self.bytes.len() && matches!(self.bytes[self.pos], b' ' | b'\t' | b'\r' | b'\n' | b',') {
            self.pos += 1;
        }
    }

    fn eof(&mut self) -> bool {
        self.skip_sep();
        self.pos >= self.bytes.len()
    }

    fn next_cmd(&mut self) -> Option<u8> {
        self.skip_sep();
        let b = *self.bytes.get(self.pos)?;
        if b.is_ascii_alphabetic() {
            self.pos += 1;
            Some(b)
        } else {
            None
        }
    }

    fn next_num(&mut self) -> Result<f64, String> {
        self.skip_sep();
        let start = self.pos;
        if let Some(b'+' | b'-') = self.bytes.get(self.pos) {
            self.pos += 1;
        }
        let mut saw_dot = false;
        let mut saw_digit = false;
        while let Some(&b) = self.bytes.get(self.pos) {
            if b.is_ascii_digit() {
                saw_digit = true;
                self.pos += 1;
            } else if b == b'.' && !saw_dot {
                saw_dot = true;
                self.pos += 1;
            } else {
                break;
            }
        }
        if !saw_digit {
            let tail = std::str::from_utf8(&self.bytes[start..self.bytes.len().min(start + 16)]).unwrap_or("");
            return Err(format!("expected number at {tail:?}"));
        }
        if let Some(b'e' | b'E') = self.bytes.get(self.pos) {
            self.pos += 1;
            if let Some(b'+' | b'-') = self.bytes.get(self.pos) {
                self.pos += 1;
            }
            while let Some(&b) = self.bytes.get(self.pos) {
                if b.is_ascii_digit() {
                    self.pos += 1;
                } else {
                    break;
                }
            }
        }
        let token = std::str::from_utf8(&self.bytes[start..self.pos]).map_err(|e| e.to_string())?;
        token.parse::<f64>().map_err(|e| format!("bad number {token:?}: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_compact_commands_and_scientific_notation() {
        let rings = parse_path_data("M1-2l.5.5h2v-1e0L4,5H1V-2z", 0.1).unwrap();
        assert_eq!(rings.len(), 1);
        let pts = &rings[0];
        assert!((pts[0][0] - 1.0).abs() < 1e-12 && (pts[0][1] + 2.0).abs() < 1e-12);
        assert!((pts[1][0] - 1.5).abs() < 1e-12 && (pts[1][1] + 1.5).abs() < 1e-12);
        assert!((pts[2][0] - 3.5).abs() < 1e-12 && (pts[2][1] + 1.5).abs() < 1e-12);
        assert!((pts[3][0] - 3.5).abs() < 1e-12 && (pts[3][1] + 2.5).abs() < 1e-12);
        assert!((pts[4][0] - 4.0).abs() < 1e-12 && (pts[4][1] - 5.0).abs() < 1e-12);
    }

    #[test]
    fn flattens_cubic_beziers_and_handles_multiple_subpaths() {
        let rings = parse_path_data("M0 0C0 10 10 10 10 0z m20 0l10 0 0 10-10 0Z", 0.25).unwrap();
        assert_eq!(rings.len(), 2);
        assert!(rings[0].len() > 4, "curve should flatten into multiple segments");
        assert_eq!(rings[0][0], [0.0, 0.0]);
        assert_eq!(*rings[0].last().unwrap(), [10.0, 0.0]);
        assert_eq!(rings[1], vec![[20.0, 0.0], [30.0, 0.0], [30.0, 10.0], [20.0, 10.0]]);
    }

    #[test]
    fn parses_svg_with_width_height_fallback_and_geoviewbox() {
        let xml = r#"<svg xmlns:mapsvg="http://mapsvg.com" width="100px" height="50px" mapsvg:geoViewBox="-10 20 30 -5">
            <g><path id=" XX-1 " title=" Test " d="M0 0L10 0L10 10Z"/></g></svg>"#;
        let doc = parse_svg(xml, 0.1).unwrap();
        assert_eq!(doc.view_box, [0.0, 0.0, 100.0, 50.0]);
        assert_eq!(doc.geo_view_box, Some(GeoViewBox { west: -10.0, north: 20.0, east: 30.0, south: -5.0 }));
        assert_eq!(doc.paths.len(), 1);
        assert_eq!(doc.paths[0].id, "XX-1");
        assert_eq!(doc.paths[0].title, "Test");
    }
}
