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

fn check(backend: &str) {
    let mut e = scene();
    let dir = std::env::temp_dir().join(format!("efe-colour-{}-{backend}", std::process::id()));
    let report = capture::run(&mut e, &CaptureConfig { seconds: 0.1, fps: 30, ..CaptureConfig::new(&dir) }).unwrap();
    std::fs::remove_dir_all(&dir).unwrap();
    let wanted = if backend == "gl" { "(Gl)" } else { "(Vulkan)" };
    assert!(report.adapter.ends_with(wanted), "asked for {backend}, got {}", report.adapter);
    let (w, _, px) = capture::screenshot(&e).unwrap();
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
    assert!(wrong.is_empty(), "{}: {wrong:#?}", report.adapter);
    println!("checked on {}", report.adapter);
}

/// Runs [`check`] in a child process: `WGPU_BACKEND` is per process, and GL must work without a
/// display server.
fn on(backend: &str, test: &str) {
    if std::env::var(CHILD).as_deref() == Ok(backend) {
        if let Err(e) = OffscreenGpu::new((4, 4)) {
            println!("no {backend} adapter here, skipped: {e}");
            return;
        }
        check(backend);
        return;
    }
    let out = Command::new(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture"])
        .env(CHILD, backend)
        .env("WGPU_BACKEND", backend)
        .env_remove("DISPLAY")
        .env_remove("WAYLAND_DISPLAY")
        .output()
        .unwrap();
    let log = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(out.status.success(), "{log}");
    for line in log.lines().filter(|l| l.starts_with("checked on") || l.contains("skipped")) {
        eprintln!("{line}");
    }
}

#[test]
fn colours_on_vulkan() {
    on("vulkan", "colours_on_vulkan");
}

#[test]
fn colours_on_gl() {
    on("gl", "colours_on_gl");
}
