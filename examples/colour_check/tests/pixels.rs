//! What the engine puts on screen, on Vulkan and on GL: sprites (linear tints), Draw2D and the
//! fallback UI (sRGB-encoded colours) through an offscreen engine's real frame. Skips a backend
//! that has no adapter here. The browser half is `web/run.mjs`.
#![cfg(not(target_arch = "wasm32"))]

use std::process::Command;

use efeengine_core::capture::{self, CaptureConfig};
use efeengine_core::prelude::*;
use efeengine_core::render::OffscreenGpu;

const CHILD: &str = "EFE_COLOUR_PIXELS_CHILD";

fn scene() -> Engine {
    let mut e = Engine::with_config(EngineConfig { offscreen: true, size: SIZE, ..EngineConfig::new("colour pixels") }).unwrap();
    colour_check::setup(&mut e).unwrap();
    e
}

const SIZE: (u32, u32) = (320, 240);

/// Cell (column, row), a spot clear of the UI text, and the expected grey.
const EXPECTED: &[(&str, u32, u32, u8)] = &[
    ("sprite tint 0.18", 0, 0, 118),
    ("sprite mid-grey texture", 1, 0, 128),
    ("sprite 50% white over black", 2, 0, 188),
    ("clear 0.18", 3, 0, 118),
    ("draw2d 0.5", 0, 1, 128),
    ("draw2d 50% white over black", 1, 1, 188),
    ("ui background 0.5", 0, 2, 128),
    ("ui background 50% white over black", 1, 2, 188),
];

fn render_cells(backend: &str) -> (String, (u32, u32, Vec<u8>)) {
    let mut e = scene();
    let dir = std::env::temp_dir().join(format!(
        "efe-colour-{}-{backend}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()
    ));
    let report = capture::run(&mut e, &CaptureConfig { seconds: 0.1, fps: 30, ..CaptureConfig::new(&dir) }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    assert!(report.adapter.ends_with(wanted), "asked for {backend}, got {}", report.adapter);
    let shot = capture::screenshot(&e).unwrap();
    (report.adapter, shot)
}

fn assert_expected(adapter: &str, w: u32, px: &[u8]) {
    let wrong: Vec<String> = EXPECTED
        .iter()
        .filter_map(|&(name, column, row, v)| {
            // 30 px into the 40 px cell: the UI's text sits at its top left.
            let (x, y) = (SIZE.0 / 2 - 80 + column * 40 + 30, SIZE.1 / 2 - 60 + row * 40 + 30);
            let i = ((y * w + x) * 4) as usize;
            let got = &px[i..i + 3];
            got.iter().any(|c| c.abs_diff(v) > 2).then(|| format!("{name}: want {v}, got {got:?}"))
        })
        .collect();
    assert!(wrong.is_empty(), "{adapter}: {wrong:#?}");
}

fn run_child(backend: &str, test: &str, non_srgb: Option<&str>, dump: Option<&std::path::Path>) -> (String, std::process::Output) {
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args([test, "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY");
    match non_srgb {
        Some(mode) => {
            cmd.env("EFE_TEST_NON_SRGB_SURFACE", mode);
        }
        None => {
            cmd.env_remove("EFE_TEST_NON_SRGB_SURFACE");
        }
    }
    match dump {
        Some(path) => {
            cmd.env("EFE_COLOUR_DUMP", path);
        }
        None => {
            cmd.env_remove("EFE_COLOUR_DUMP");
        }
    }
    let out = cmd.output().unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (log, out)
}

/// Runs [`render_cells`] in a child process: `WGPU_BACKEND` is per process, and GL must work
/// without a display server.
fn on(backend: &str, test: &str, non_srgb: Option<&str>) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        if let Err(e) = OffscreenGpu::new((4, 4)) {
            println!("no {backend} adapter here, skipped: {e}");
            return;
        }
        let (adapter, (w, h, px)) = render_cells(backend);
        assert_expected(&adapter, w, &px);
        if let Ok(path) = std::env::var("EFE_COLOUR_DUMP") {
            std::fs::write(path, &px).unwrap();
        }
        println!("checked on {adapter} ({w}x{h})");
        return;
    }
    let (log, out) = run_child(backend, test, non_srgb, None);
    assert!(out.status.success(), "{log}");
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

fn compare_with_normal(backend: &str, test: &str, mode: &str) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        if let Err(e) = OffscreenGpu::new((4, 4)) {
            println!("no {backend} adapter here, skipped: {e}");
            return;
        }
        let (adapter, (w, h, px)) = render_cells(backend);
        assert_expected(&adapter, w, &px);
        if let Ok(path) = std::env::var("EFE_COLOUR_DUMP") {
            std::fs::write(path, &px).unwrap();
        }
        println!("checked on {adapter} ({w}x{h})");
        return;
    }
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let normal_path = std::env::temp_dir().join(format!("efe-colour-norm-{backend}-{stamp}.rgba"));
    let forced_path = std::env::temp_dir().join(format!("efe-colour-nonsrgb-{backend}-{mode}-{stamp}.rgba"));
    let (log_n, out_n) = run_child(backend, test, None, Some(&normal_path));
    assert!(out_n.status.success(), "normal {backend}: {log_n}");
    if log_n.contains("skipped") {
        let _ = std::fs::remove_file(&normal_path);
        let _ = std::fs::remove_file(&forced_path);
        eprintln!("{log_n}");
        return;
    }
    let (log_f, out_f) = run_child(backend, test, Some(mode), Some(&forced_path));
    assert!(out_f.status.success(), "non-sRGB ({mode}) {backend}: {log_f}");
    let normal = std::fs::read(&normal_path).unwrap();
    let forced = std::fs::read(&forced_path).unwrap();
    let _ = std::fs::remove_file(&normal_path);
    let _ = std::fs::remove_file(&forced_path);
    assert_eq!(normal.len(), forced.len(), "frame buffer size mismatch");
    let mut max_diff = 0u8;
    let mut worst = None;
    for (i, (a, b)) in normal.as_chunks::<4>().0.iter().zip(forced.as_chunks::<4>().0.iter()).enumerate() {
        for c in 0..4 {
            let d = a[c].abs_diff(b[c]);
            if d > max_diff {
                max_diff = d;
                worst = Some((i % SIZE.0 as usize, i / SIZE.0 as usize, c, a.to_vec(), b.to_vec()));
            }
        }
    }
    assert!(max_diff <= 1, "{backend} non-sRGB ({mode}) differed from normal path: max_diff={max_diff} at {worst:?}");
    eprintln!("matched normal vs non-sRGB ({mode}) on {backend}: max_diff={max_diff}");
}

#[test]
fn colours_on_vulkan() {
    on("vulkan", "colours_on_vulkan", None);
}

#[test]
fn colours_on_gl() {
    on("gl", "colours_on_gl", None);
}

#[test]
fn colours_on_vulkan_non_srgb_surface() {
    compare_with_normal("vulkan", "colours_on_vulkan_non_srgb_surface", "1");
}

#[test]
fn colours_on_vulkan_non_srgb_bgra_surface() {
    compare_with_normal("vulkan", "colours_on_vulkan_non_srgb_bgra_surface", "bgra8");
}

#[test]
fn colours_on_gl_non_srgb_surface() {
    compare_with_normal("gl", "colours_on_gl_non_srgb_surface", "1");
}
