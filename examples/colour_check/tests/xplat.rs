//! Native tests for the deterministic 2D cross-platform scene (`colour_check::xplat`, ROADMAP 4A.18):
//! - Vulkan vs GL offscreen comparison at 640x480 with measured diff stats.
//! - Determinism at fixed time and sensitivity to changing time.
//! - Mutant rejection: a 2 px sprite shift or a colour tint change fails the tolerance.
//! - Linear vs nearest `SpriteRenderer` difference.
//! - Offscreen resize sequence (including zero size and restore) and scale factor changes.
//! - Pause / resume / background-tab delta clamping with `XplatTelemetry`.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;

use colour_check::controls::{Controls, DEFAULT_XPLAT_TIME, Mutant, Scene};
use colour_check::xplat::XplatTelemetry;
use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::engine::messages::Message;
use efeengine_core::engine::time::{MAX_DELTA, MAX_FIXED_STEPS};
use efeengine_core::input::{InputEvent, InputEventKind, WindowEvent, WindowId};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;

const CHILD: &str = "EFE_XPLAT_CHILD";
const SIZE: (u32, u32) = (640, 480);

/// Tolerance shared with `tests/web/xplat.mjs`.
const CHANNEL_LIMIT: u8 = 4;
const MAX_NON_EDGE_SHARE: f64 = 0.0002;
const MAX_RAW_SHARE: f64 = 0.01;
const MAX_MEAN_DIFF: f64 = 1.0;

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

fn xplat_controls(time: Option<f64>, mutant: Mutant, telemetry: bool) -> Controls {
    Controls { scene: Scene::Xplat, time, mutant, telemetry, scale: 1.0 }
}

fn make_engine(size: (u32, u32), controls: &Controls, linear_sprites: bool) -> Engine {
    let mut e = Engine::with_config(EngineConfig { offscreen: true, size, ..EngineConfig::new("xplat") }).unwrap();
    colour_check::setup_with(&mut e, controls).unwrap();
    if linear_sprites {
        e.set_renderer_2d(SpriteRenderer::with_linear_filtering());
    }
    e
}

fn capture_shot(size: (u32, u32), controls: &Controls, linear_sprites: bool) -> (String, (u32, u32, Vec<u8>)) {
    let mut e = make_engine(size, controls, linear_sprites);
    let dir = std::env::temp_dir().join(format!(
        "efe-xplat-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let report = capture::run(&mut e, &CaptureConfig { seconds: 0.1, fps: 30, ..CaptureConfig::new(&dir) }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let shot = capture::screenshot(&e).unwrap();
    (report.adapter, shot)
}

fn run_child(backend: &str, test: &str, dump: Option<&std::path::Path>) -> (String, std::process::Output) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([test, "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    match dump {
        Some(p) => {
            cmd.env("EFE_XPLAT_DUMP", p);
        }
        None => {
            cmd.env_remove("EFE_XPLAT_DUMP");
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
    for line in log.lines().filter(|l| l.starts_with("xplat ") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

fn check_backend_suite(backend: &str) {
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    let clean = xplat_controls(Some(DEFAULT_XPLAT_TIME), Mutant::None, false);
    let (adapter, (w, h, base)) = capture_shot(SIZE, &clean, false);
    assert!(adapter.ends_with(wanted), "asked for {backend}, got {adapter}");
    assert_eq!((w, h), SIZE);

    // Determinism: a second render at the same fixed time is byte-identical.
    let (_, (_, _, again)) = capture_shot(SIZE, &clean, false);
    assert_eq!(base, again, "{backend}: fixed-time render is not deterministic");

    // Time sensitivity: time=0.0 differs from time=1.25.
    let (_, (_, _, t0)) = capture_shot(SIZE, &xplat_controls(Some(0.0), Mutant::None, false), false);
    let time_diff = compare_rgba(w, h, &t0, &base);
    assert!(!time_diff.passes(), "{backend}: time=0.0 should differ from time=1.25: {time_diff:?}");

    // Mutant checks: a 2 px shift and a subtle colour change must both FAIL.
    let (_, (_, _, shifted)) = capture_shot(SIZE, &xplat_controls(Some(DEFAULT_XPLAT_TIME), Mutant::Shift, false), false);
    let shift_diff = compare_rgba(w, h, &shifted, &base);
    assert!(!shift_diff.passes(), "{backend}: 2 px shift mutant unexpectedly passed: {shift_diff:?}");

    let (_, (_, _, tinted)) = capture_rgba_mutant(Mutant::Colour);
    let colour_diff = compare_rgba(w, h, &tinted, &base);
    assert!(!colour_diff.passes(), "{backend}: colour mutant unexpectedly passed: {colour_diff:?}");

    // Linear vs nearest SpriteRenderer produces a clear difference on scaled sprites.
    let (_, (_, _, linear)) = capture_shot(SIZE, &clean, true);
    let filter_diff = compare_rgba(w, h, &linear, &base);
    assert!(filter_diff.non_edge_count > 0, "{backend}: linear SpriteRenderer matched nearest identically");

    // Offscreen resize sequence, zero size and back, and scale factor updates.
    let mut e = make_engine(SIZE, &xplat_controls(Some(DEFAULT_XPLAT_TIME), Mutant::None, true), false);
    pollster::block_on(e.init_graphics());
    let mut t = 0.0;
    let mut step = |e: &mut Engine| {
        e.frame(t);
        t += 1.0 / 60.0;
        e.frame(t);
        t += 1.0 / 60.0;
    };
    step(&mut e);
    for (rw, rh) in [(480, 480), (800, 400), (400, 600), (513, 377), (0, 0), (640, 480)] {
        e.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::Resized { width: rw, height: rh }), 0, WindowId::MAIN));
        step(&mut e);
        let tel_size = e.resources().get::<XplatTelemetry>().unwrap().main_size;
        assert_eq!(tel_size, (rw, rh), "{backend}: main window size after resize to {rw}x{rh}");
        if rw == 0 || rh == 0 {
            continue;
        }
        let (sw, sh, resized) = capture::screenshot(&e).expect("offscreen shot");
        assert_eq!((sw, sh), (rw, rh), "{backend}: screenshot size after resize");
        let (_, (fw, fh, fresh)) = capture_shot((rw, rh), &clean, false);
        assert_eq!((fw, fh), (rw, rh));
        let d = compare_rgba(rw, rh, &resized, &fresh);
        assert!(d.passes(), "{backend}: resized {rw}x{rh} differed from fresh render: {d:?}");
    }
    for scale in [1.0, 1.5, 2.0] {
        e.inject(InputEvent::with_time(InputEventKind::Window(WindowEvent::ScaleFactorChanged { scale }), 0, WindowId::MAIN));
        step(&mut e);
        let tel_scale = e.resources().get::<XplatTelemetry>().unwrap().scale_factor;
        assert_eq!(tel_scale, scale, "{backend}: scale factor");
    }

    if let Ok(path) = std::env::var("EFE_XPLAT_DUMP") {
        std::fs::write(path, &base).unwrap();
    }
    println!(
        "xplat {backend}: ok on {adapter} (shift non_edge={}/{:.4}%, colour non_edge={}/{:.4}%, linear_vs_nearest raw={})",
        shift_diff.non_edge_count,
        shift_diff.non_edge_share * 100.0,
        colour_diff.non_edge_count,
        colour_diff.non_edge_share * 100.0,
        filter_diff.raw_count
    );
}

fn capture_rgba_mutant(mutant: Mutant) -> (String, (u32, u32, Vec<u8>)) {
    capture_shot(SIZE, &xplat_controls(Some(DEFAULT_XPLAT_TIME), mutant, false), false)
}

#[test]
fn comparator_rejects_two_px_shift_and_wrong_colour_and_allows_edge_tiebreak() {
    let (w, h) = (64u32, 64u32);
    let mut base = vec![0u8; (w * h * 4) as usize];
    for y in 20..40usize {
        for x in 20..40usize {
            let i = (y * w as usize + x) * 4;
            base[i..i + 4].copy_from_slice(&[200, 100, 50, 255]);
        }
    }
    assert!(compare_rgba(w, h, &base, &base).passes());

    // 1 px edge shift: every differing pixel has a matching 3x3 neighbour in the reference.
    let mut edge = base.clone();
    for y in 20..40usize {
        let i = (y * w as usize + 40) * 4;
        edge[i..i + 4].copy_from_slice(&[200, 100, 50, 255]);
    }
    let ed = compare_rgba(w, h, &edge, &base);
    assert_eq!(ed.non_edge_count, 0, "{ed:?}");
    assert!(ed.passes(), "{ed:?}");

    // 2 px shift: fails non-edge check.
    let mut shifted = vec![0u8; (w * h * 4) as usize];
    for y in 20..40usize {
        for x in 22..42usize {
            let i = (y * w as usize + x) * 4;
            shifted[i..i + 4].copy_from_slice(&[200, 100, 50, 255]);
        }
    }
    let sd = compare_rgba(w, h, &shifted, &base);
    assert!(!sd.passes(), "2 px shift must fail: {sd:?}");

    // Colour tint change on one sprite: fails non-edge check.
    let mut tinted = base.clone();
    for y in 20..40usize {
        for x in 20..40usize {
            let i = (y * w as usize + x) * 4;
            tinted[i + 1] = 112;
        }
    }
    let cd = compare_rgba(w, h, &tinted, &base);
    assert!(!cd.passes(), "colour change must fail: {cd:?}");
}

#[test]
fn xplat_on_vulkan() {
    run_on_backend("vulkan", "xplat_on_vulkan", check_backend_suite);
}

#[test]
fn xplat_on_gl() {
    run_on_backend("gl", "xplat_on_gl", check_backend_suite);
}

#[test]
fn xplat_vulkan_matches_gl() {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let vk_path = std::env::temp_dir().join(format!("efe-xplat-vk-{stamp}.rgba"));
    let gl_path = std::env::temp_dir().join(format!("efe-xplat-gl-{stamp}.rgba"));
    let (log_vk, out_vk) = run_child("vulkan", "xplat_on_vulkan", Some(&vk_path));
    assert!(out_vk.status.success(), "vulkan: {log_vk}");
    let (log_gl, out_gl) = run_child("gl", "xplat_on_gl", Some(&gl_path));
    assert!(out_gl.status.success(), "gl: {log_gl}");
    if log_vk.contains("skipped") || log_gl.contains("skipped") {
        let _ = std::fs::remove_file(&vk_path);
        let _ = std::fs::remove_file(&gl_path);
        eprintln!("skipped Vulkan vs GL comparison (missing adapter)");
        return;
    }
    let vk = std::fs::read(&vk_path).unwrap();
    let gl = std::fs::read(&gl_path).unwrap();
    let _ = std::fs::remove_file(&vk_path);
    let _ = std::fs::remove_file(&gl_path);
    let d = compare_rgba(SIZE.0, SIZE.1, &gl, &vk);
    eprintln!(
        "xplat vulkan vs gl: mean={:.4} max_diff={} raw={} ({:.4}%) non_edge={} ({:.4}%) non_edge_max={} worst={:?}",
        d.mean,
        d.max_diff,
        d.raw_count,
        d.raw_share * 100.0,
        d.non_edge_count,
        d.non_edge_share * 100.0,
        d.non_edge_max,
        d.worst
    );
    assert!(d.passes(), "Vulkan vs GL exceeded tolerance: {d:?}");
}

#[test]
fn xplat_background_tab_and_delta_clamp() {
    let mut e = Engine::with_config(EngineConfig { headless: true, size: SIZE, ..EngineConfig::new("xplat-time") }).unwrap();
    colour_check::setup_with(&mut e, &xplat_controls(None, Mutant::None, true)).unwrap();

    e.frame(0.0);
    e.frame(1.0 / 60.0);
    e.frame(2.0 / 60.0);
    let elapsed_before = e.time().elapsed();

    // Case 1: Stop + Start queued together while tab was hidden (no rAF ran while hidden).
    e.sender().send(Message::Stop).unwrap();
    e.sender().send(Message::Start).unwrap();
    e.frame(5.0 + 2.0 / 60.0);
    let tel = e.resources().get::<XplatTelemetry>().unwrap();
    assert_eq!(tel.last_delta, 0.0);
    assert_eq!(tel.last_steps, 0);
    assert_eq!(tel.last_elapsed, elapsed_before);
    drop(tel);

    // Next normal frame advances by 1/60 s and 1 fixed step.
    e.frame(5.0 + 3.0 / 60.0);
    let tel = e.resources().get::<XplatTelemetry>().unwrap();
    assert!((tel.last_delta - 1.0 / 60.0).abs() < 1e-9);
    assert_eq!(tel.last_steps, 1);
    drop(tel);

    // Case 2: Unpaused 5 s gap is clamped to MAX_DELTA and MAX_FIXED_STEPS.
    e.frame(10.0 + 3.0 / 60.0);
    let tel = e.resources().get::<XplatTelemetry>().unwrap();
    assert_eq!(tel.last_delta, MAX_DELTA);
    assert_eq!(tel.last_steps, MAX_FIXED_STEPS);
}
