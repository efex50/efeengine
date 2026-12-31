//! Native tests for the `flat2d` cross-platform showcase (`colour_check::flat2d`):
//! - Vulkan and GL offscreen renders compile both sprite shaders to `Ready`, draw particles and
//!   `WorldText`, and are byte-deterministic.
//! - Every feature mutant (`layers`, `nineslice`, `shader`, `shadertex`, `particles`, `text2d`,
//!   `textshift`, `worldui9`) fails the shared pixel tolerance (`text2d` and `textshift` also fail
//!   the 4A.16 text placement check).
//! - Vulkan matches GL at both scale 1 (`640x480`) and scale 2 (`1280x960`) within tolerance and
//!   text bounding-box / centroid limits.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;

use colour_check::controls::{Controls, Mutant, Scene};
use colour_check::flat2d::{CAMERA_ZOOM, Flat2dTelemetry, TEXT_ROI_MAIN, TEXT_ROI_WRAP};
use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::input::{InputEvent, InputEventKind, WindowEvent, WindowId};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;
use efeengine_shaders::ShaderStatus;

const CHILD: &str = "EFE_FLAT2D_CHILD";
const SIZE_1X: (u32, u32) = (640, 480);
const SIZE_2X: (u32, u32) = (1280, 960);

/// Tolerance shared with `tests/xplat.rs` and `tests/web/flat2d.mjs`.
const CHANNEL_LIMIT: u8 = 4;
const MAX_NON_EDGE_SHARE: f64 = 0.0002;
const MAX_RAW_SHARE: f64 = 0.01;
const MAX_MEAN_DIFF: f64 = 1.0;

/// Text placement limits (4A.16) shared with `tests/web/flat2d.mjs`.
const TEXT_INK_THRESHOLD: u8 = 120;
const MIN_TEXT_INK_PIXELS: usize = 20;
const MAX_TEXT_EDGE_SHIFT: u32 = 1;
const MAX_TEXT_CENTROID_SHIFT: f64 = 1.5;

const ALL_MUTANTS: &[(&str, Mutant)] = &[
    ("layers", Mutant::Layers),
    ("nineslice", Mutant::NineSlice),
    ("shader", Mutant::Shader),
    ("shadertex", Mutant::ShaderTex),
    ("particles", Mutant::Particles),
    ("text2d", Mutant::Text2d),
    ("textshift", Mutant::TextShift),
    ("worldui9", Mutant::WorldUi9),
];

#[derive(Debug, Clone)]
struct DiffStats {
    mean: f64,
    max_diff: u8,
    raw_count: usize,
    raw_share: f64,
    non_edge_count: usize,
    non_edge_share: f64,
    non_edge_max: u8,
    worst: Option<(usize, usize, [u8; 3], [u8; 3])>,
}

impl DiffStats {
    fn passes(&self) -> bool {
        self.mean <= MAX_MEAN_DIFF && self.raw_share <= MAX_RAW_SHARE && self.non_edge_share <= MAX_NON_EDGE_SHARE
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct InkBox {
    count: usize,
    min_x: u32,
    min_y: u32,
    max_x: u32,
    max_y: u32,
    cx: f64,
    cy: f64,
}

#[derive(Debug, Clone)]
struct TextDiff {
    actual: Option<InkBox>,
    expected: Option<InkBox>,
    edge_dx_min: u32,
    edge_dy_min: u32,
    edge_dx_max: u32,
    edge_dy_max: u32,
    centroid_dx: f64,
    centroid_dy: f64,
    passes: bool,
}

fn channel_max_diff(a: &[u8], i: usize, b: &[u8], j: usize) -> u8 {
    a[i].abs_diff(b[j]).max(a[i + 1].abs_diff(b[j + 1])).max(a[i + 2].abs_diff(b[j + 2]))
}

fn compare_rgba(w: u32, h: u32, actual: &[u8], expected: &[u8]) -> DiffStats {
    assert_eq!(actual.len(), (w * h * 4) as usize);
    assert_eq!(expected.len(), (w * h * 4) as usize);
    let mut sum = 0u64;
    let mut max_diff = 0u8;
    let mut raw_count = 0usize;
    let mut non_edge_count = 0usize;
    let mut non_edge_max = 0u8;
    let mut worst = None;
    for y in 0..h as usize {
        for x in 0..w as usize {
            let i = (y * w as usize + x) * 4;
            for c in 0..3 {
                sum += actual[i + c].abs_diff(expected[i + c]) as u64;
            }
            let d = channel_max_diff(actual, i, expected, i);
            if d > max_diff {
                max_diff = d;
                worst = Some((x, y, [actual[i], actual[i + 1], actual[i + 2]], [expected[i], expected[i + 1], expected[i + 2]]));
            }
            if d <= CHANNEL_LIMIT {
                continue;
            }
            raw_count += 1;
            let mut near = false;
            for dy in -1i32..=1 {
                for dx in -1i32..=1 {
                    let u = x as i32 + dx;
                    let v = y as i32 + dy;
                    if u >= 0 && v >= 0 && u < w as i32 && v < h as i32 {
                        let j = (v as usize * w as usize + u as usize) * 4;
                        if channel_max_diff(actual, i, expected, j) <= CHANNEL_LIMIT {
                            near = true;
                            break;
                        }
                    }
                }
                if near {
                    break;
                }
            }
            if !near {
                non_edge_count += 1;
                non_edge_max = non_edge_max.max(d);
            }
        }
    }
    let pixels = (w * h) as f64;
    DiffStats {
        mean: sum as f64 / pixels / 3.0,
        max_diff,
        raw_count,
        raw_share: raw_count as f64 / pixels,
        non_edge_count,
        non_edge_share: non_edge_count as f64 / pixels,
        non_edge_max,
        worst,
    }
}

fn roi_pixels(w: u32, h: u32, roi: [f32; 4]) -> (u32, u32, u32, u32) {
    let hw = w as f32 * 0.5;
    let hh = h as f32 * 0.5;
    let x0 = (hw + roi[0] * CAMERA_ZOOM).floor().max(0.0) as u32;
    let x1 = (hw + roi[2] * CAMERA_ZOOM).ceil().min(w as f32) as u32;
    let y0 = (hh - roi[3] * CAMERA_ZOOM).floor().max(0.0) as u32;
    let y1 = (hh - roi[1] * CAMERA_ZOOM).ceil().min(h as f32) as u32;
    (x0, y0, x1, y1)
}

fn measure_ink(w: u32, h: u32, rgba: &[u8], roi: [f32; 4]) -> Option<InkBox> {
    let (x0, y0, x1, y1) = roi_pixels(w, h, roi);
    let mut count = 0usize;
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (u32::MAX, u32::MAX, 0u32, 0u32);
    let (mut wsum, mut sx, mut sy) = (0.0f64, 0.0f64, 0.0f64);
    for y in y0..y1 {
        for x in x0..x1 {
            let i = ((y * w + x) * 4) as usize;
            let lum = rgba[i].max(rgba[i + 1]).max(rgba[i + 2]);
            if lum >= TEXT_INK_THRESHOLD {
                count += 1;
                min_x = min_x.min(x);
                min_y = min_y.min(y);
                max_x = max_x.max(x);
                max_y = max_y.max(y);
                let wt = f64::from(lum.saturating_sub(60));
                wsum += wt;
                sx += f64::from(x) * wt;
                sy += f64::from(y) * wt;
            }
        }
    }
    if count == 0 || wsum <= 0.0 {
        return None;
    }
    Some(InkBox { count, min_x, min_y, max_x, max_y, cx: sx / wsum, cy: sy / wsum })
}

fn compare_text_roi(w: u32, h: u32, actual: &[u8], expected: &[u8], roi: [f32; 4]) -> TextDiff {
    let a = measure_ink(w, h, actual, roi);
    let b = measure_ink(w, h, expected, roi);
    match (a, b) {
        (Some(ab), Some(eb)) => {
            let edge_dx_min = ab.min_x.abs_diff(eb.min_x);
            let edge_dy_min = ab.min_y.abs_diff(eb.min_y);
            let edge_dx_max = ab.max_x.abs_diff(eb.max_x);
            let edge_dy_max = ab.max_y.abs_diff(eb.max_y);
            let centroid_dx = (ab.cx - eb.cx).abs();
            let centroid_dy = (ab.cy - eb.cy).abs();
            let passes = ab.count >= MIN_TEXT_INK_PIXELS
                && eb.count >= MIN_TEXT_INK_PIXELS
                && edge_dx_min <= MAX_TEXT_EDGE_SHIFT
                && edge_dy_min <= MAX_TEXT_EDGE_SHIFT
                && edge_dx_max <= MAX_TEXT_EDGE_SHIFT
                && edge_dy_max <= MAX_TEXT_EDGE_SHIFT
                && centroid_dx <= MAX_TEXT_CENTROID_SHIFT
                && centroid_dy <= MAX_TEXT_CENTROID_SHIFT;
            TextDiff { actual: a, expected: b, edge_dx_min, edge_dy_min, edge_dx_max, edge_dy_max, centroid_dx, centroid_dy, passes }
        }
        _ => TextDiff {
            actual: a,
            expected: b,
            edge_dx_min: u32::MAX,
            edge_dy_min: u32::MAX,
            edge_dx_max: u32::MAX,
            edge_dy_max: u32::MAX,
            centroid_dx: f64::INFINITY,
            centroid_dy: f64::INFINITY,
            passes: false,
        },
    }
}

fn flat2d_controls(mutant: Mutant, telemetry: bool, scale: f64) -> Controls {
    Controls { scene: Scene::Flat2d, time: None, mutant, telemetry, scale }
}

fn capture_shot(size: (u32, u32), controls: &Controls) -> (String, (u32, u32, Vec<u8>), Option<Flat2dTelemetry>) {
    let mut e = Engine::with_config(EngineConfig { offscreen: true, size, ..EngineConfig::new("flat2d") }).unwrap();
    colour_check::setup_with(&mut e, controls).unwrap();
    pollster::block_on(e.init_graphics());
    if controls.scale != 1.0 {
        e.frame(0.0);
        e.inject(InputEvent::with_time(
            InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale: controls.scale }),
            0,
            WindowId::MAIN,
        ));
    }
    let dir = std::env::temp_dir().join(format!(
        "efe-flat2d-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let report = capture::run(&mut e, &CaptureConfig { seconds: 0.2, fps: 30, ..CaptureConfig::new(&dir) }).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    let tel = e.resources().get::<Flat2dTelemetry>().as_deref().cloned();
    let shot = capture::screenshot(&e).unwrap();
    (report.adapter, shot, tel)
}

fn run_child(backend: &str, test: &str, dumps: Option<(&std::path::Path, &std::path::Path)>) -> (String, std::process::Output) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([test, "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    match dumps {
        Some((p1, p2)) => {
            cmd.env("EFE_FLAT2D_DUMP_1X", p1).env("EFE_FLAT2D_DUMP_2X", p2);
        }
        None => {
            cmd.env_remove("EFE_FLAT2D_DUMP_1X").env_remove("EFE_FLAT2D_DUMP_2X");
        }
    }
    let out = cmd.output().unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (log, out)
}

fn run_on_backend(backend: &str, test: &str, body: impl FnOnce(&str)) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        if let Err(e) = OffscreenGpu::new((4, 4)) {
            println!("no {backend} adapter here, skipped: {e}");
            return;
        }
        body(backend);
        return;
    }
    let (log, out) = run_child(backend, test, None);
    assert!(out.status.success(), "{log}");
    for line in log.lines().filter(|l| l.starts_with("flat2d ") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

fn check_backend_suite(backend: &str) {
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    let clean_1x = flat2d_controls(Mutant::None, true, 1.0);
    let (adapter, (w, h, base), tel) = capture_shot(SIZE_1X, &clean_1x);
    assert!(adapter.ends_with(wanted), "asked for {backend}, got {adapter}");
    assert_eq!((w, h), SIZE_1X);

    let t = tel.expect("telemetry enabled");
    assert_eq!(t.interleave_status, Some(ShaderStatus::Ready), "{backend}: interleave shader: {t:?}");
    assert_eq!(t.textured_status, Some(ShaderStatus::Ready), "{backend}: textured shader: {t:?}");
    assert_eq!(t.failed_count, 0, "{backend}: unexpected failed shaders: {t:?}");
    assert!(t.shared_error.is_none(), "{backend}: unexpected shared shader error: {t:?}");
    assert!(t.drawn_quads >= 2, "{backend}: expected both shader quads drawn: {t:?}");
    assert!(t.particles_live > 0, "{backend}: expected live particles: {t:?}");
    assert_eq!(t.text_labels, 3, "{backend}: expected 3 visible WorldText labels: {t:?}");
    assert!(t.text_quads > 0, "{backend}: expected WorldText glyph quads: {t:?}");

    // Determinism: a second render at the same settings is byte-identical.
    let (_, (_, _, again), _) = capture_shot(SIZE_1X, &clean_1x);
    assert_eq!(base, again, "{backend}: flat2d render is not deterministic");

    // Text ROIs must contain clear ink on both labels.
    for (label, roi) in [("main", TEXT_ROI_MAIN), ("wrap", TEXT_ROI_WRAP)] {
        let ink = measure_ink(w, h, &base, roi).unwrap_or_else(|| panic!("{backend}: no ink found in text ROI {label}"));
        assert!(ink.count >= MIN_TEXT_INK_PIXELS, "{backend}: too few ink pixels in {label}: {ink:?}");
    }

    // Every feature mutant must FAIL the shared pixel tolerance; text mutants must fail text ROI too.
    let mut summary = Vec::new();
    for &(name, mutant) in ALL_MUTANTS {
        let (_, (_, _, mutated), _) = capture_shot(SIZE_1X, &flat2d_controls(mutant, false, 1.0));
        let diff = compare_rgba(w, h, &mutated, &base);
        assert!(!diff.passes(), "{backend}: mutant `{name}` unexpectedly passed: {diff:?}");
        if matches!(mutant, Mutant::Text2d | Mutant::TextShift) {
            let td = compare_text_roi(w, h, &mutated, &base, TEXT_ROI_MAIN);
            assert!(!td.passes, "{backend}: mutant `{name}` unexpectedly passed main text ROI: {td:?}");
        }
        summary.push(format!("{name}:raw={},ne={}", diff.raw_count, diff.non_edge_count));
    }

    // Scale 2 (1280x960) must also render cleanly with shaders Ready and scale_factor == 2.0.
    let clean_2x = flat2d_controls(Mutant::None, true, 2.0);
    let (_, (w2, h2, base_2x), tel_2x) = capture_shot(SIZE_2X, &clean_2x);
    assert_eq!((w2, h2), SIZE_2X);
    let t2 = tel_2x.expect("scale 2 telemetry");
    assert_eq!(t2.scale_factor, 2.0, "{backend}: scale factor 2.0 not applied");
    assert_eq!(t2.interleave_status, Some(ShaderStatus::Ready));
    assert_eq!(t2.textured_status, Some(ShaderStatus::Ready));
    assert!(t2.drawn_quads >= 2);
    assert!(t2.particles_live > 0);
    assert_eq!(t2.text_labels, 3);
    for (label, roi) in [("main-2x", TEXT_ROI_MAIN), ("wrap-2x", TEXT_ROI_WRAP)] {
        let ink = measure_ink(w2, h2, &base_2x, roi).unwrap_or_else(|| panic!("{backend}: no ink in {label}"));
        assert!(ink.count >= MIN_TEXT_INK_PIXELS, "{backend}: too few ink pixels in {label}: {ink:?}");
    }

    if let Ok(path) = std::env::var("EFE_FLAT2D_DUMP_1X") {
        std::fs::write(path, &base).unwrap();
    }
    if let Ok(path) = std::env::var("EFE_FLAT2D_DUMP_2X") {
        std::fs::write(path, &base_2x).unwrap();
    }
    println!("flat2d {backend}: ok on {adapter} (mutants: {})", summary.join(", "));
}

#[test]
fn text_roi_rejects_two_px_shift_and_missing_text() {
    let (w, h) = (128u32, 128u32);
    let mut base = vec![0u8; (w * h * 4) as usize];
    for y in 60..72usize {
        for x in 40..88usize {
            let i = (y * w as usize + x) * 4;
            base[i..i + 4].copy_from_slice(&[255, 240, 80, 255]);
        }
    }
    let roi = [-30.0, -30.0, 30.0, 30.0];
    assert!(compare_text_roi(w, h, &base, &base, roi).passes);

    let mut shifted = vec![0u8; (w * h * 4) as usize];
    for y in 60..72usize {
        for x in 42..90usize {
            let i = (y * w as usize + x) * 4;
            shifted[i..i + 4].copy_from_slice(&[255, 240, 80, 255]);
        }
    }
    let sd = compare_text_roi(w, h, &shifted, &base, roi);
    assert!(!sd.passes, "2 px text shift must fail: {sd:?}");

    let empty = vec![0u8; (w * h * 4) as usize];
    let md = compare_text_roi(w, h, &empty, &base, roi);
    assert!(!md.passes, "missing text must fail: {md:?}");
}

#[test]
fn flat2d_on_vulkan() {
    run_on_backend("vulkan", "flat2d_on_vulkan", check_backend_suite);
}

#[test]
fn flat2d_on_gl() {
    run_on_backend("gl", "flat2d_on_gl", check_backend_suite);
}

#[test]
fn flat2d_vulkan_matches_gl() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let vk1 = std::env::temp_dir().join(format!("efe-flat2d-vk1-{stamp}.rgba"));
    let vk2 = std::env::temp_dir().join(format!("efe-flat2d-vk2-{stamp}.rgba"));
    let gl1 = std::env::temp_dir().join(format!("efe-flat2d-gl1-{stamp}.rgba"));
    let gl2 = std::env::temp_dir().join(format!("efe-flat2d-gl2-{stamp}.rgba"));
    let (log_vk, out_vk) = run_child("vulkan", "flat2d_on_vulkan", Some((&vk1, &vk2)));
    assert!(out_vk.status.success(), "vulkan: {log_vk}");
    let (log_gl, out_gl) = run_child("gl", "flat2d_on_gl", Some((&gl1, &gl2)));
    assert!(out_gl.status.success(), "gl: {log_gl}");
    if log_vk.contains("skipped") || log_gl.contains("skipped") {
        for p in [&vk1, &vk2, &gl1, &gl2] {
            let _ = std::fs::remove_file(p);
        }
        eprintln!("skipped Vulkan vs GL flat2d comparison (missing adapter)");
        return;
    }
    for (label, (w, h), vk_p, gl_p) in [("scale1", SIZE_1X, &vk1, &gl1), ("scale2", SIZE_2X, &vk2, &gl2)] {
        let vk = std::fs::read(vk_p).unwrap();
        let gl = std::fs::read(gl_p).unwrap();
        let _ = std::fs::remove_file(vk_p);
        let _ = std::fs::remove_file(gl_p);
        let d = compare_rgba(w, h, &gl, &vk);
        eprintln!(
            "flat2d vulkan vs gl ({label} {w}x{h}): mean={:.4} max_diff={} raw={} ({:.4}%) non_edge={} ({:.4}%) non_edge_max={} worst={:?}",
            d.mean,
            d.max_diff,
            d.raw_count,
            d.raw_share * 100.0,
            d.non_edge_count,
            d.non_edge_share * 100.0,
            d.non_edge_max,
            d.worst
        );
        assert!(d.passes(), "Vulkan vs GL ({label}) exceeded tolerance: {d:?}");
        for (name, roi) in [("main", TEXT_ROI_MAIN), ("wrap", TEXT_ROI_WRAP)] {
            let td = compare_text_roi(w, h, &gl, &vk, roi);
            eprintln!(
                "flat2d text {name} ({label}): ink={}/{} dx_min={} dy_min={} dx_max={} dy_max={} cdx={:.2} cdy={:.2}",
                td.actual.map_or(0, |b| b.count),
                td.expected.map_or(0, |b| b.count),
                td.edge_dx_min,
                td.edge_dy_min,
                td.edge_dx_max,
                td.edge_dy_max,
                td.centroid_dx,
                td.centroid_dy
            );
            assert!(td.passes, "Vulkan vs GL text ROI {name} ({label}) drifted: {td:?}");
        }
    }
}
