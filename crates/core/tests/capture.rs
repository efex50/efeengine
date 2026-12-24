//! Offscreen capture: a real renderer without a window, scripted input, screenshots, the audio tap.
#![cfg(feature = "client")]
#![cfg(not(target_arch = "wasm32"))]

use std::sync::{
    Arc, Mutex, MutexGuard,
    atomic::{AtomicUsize, Ordering},
};

use efeengine_core::capture::{self, AudioTap, CaptureConfig, Script};
use efeengine_core::input::{InputEventKind, WindowEvent};
use efeengine_core::prelude::*;
use efeengine_core::render::{Image, OffscreenGpu};

/// Every offscreen engine has its own device, and the Vulkan loader can segfault when one is
/// created or destroyed while another is in use: the tests that make engines take turns.
fn one_engine_at_a_time() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Clears to blue; a red square appears in the centre while Space is held.
fn game() -> Engine {
    let mut e = Engine::with_config(EngineConfig { offscreen: true, size: (64, 48), ..EngineConfig::new("capture test") }).unwrap();
    e.world_mut().spawn((Transform::default(), Camera { clear_color: [0.0, 0.0, 1.0, 1.0], ..Camera::new_2d() }));
    let red = e.textures_mut().add(Image::new(1, 1, vec![255, 0, 0, 255]).unwrap());
    let sprite = e.world_mut().spawn((Transform::default(), Sprite::new(red).with_size([0.0, 0.0].into())));
    e.add_system(Stage::Update, move |cx| {
        let s = if cx.input.pressed(KeyCode::Space) { 16.0 } else { 0.0 };
        cx.world.get::<&mut Sprite>(sprite).unwrap().size = [s, s].into();
    });
    e
}

fn has_gpu() -> bool {
    let ok = OffscreenGpu::new((4, 4)).is_ok();
    if !ok {
        eprintln!("no graphics adapter here, skipped");
    }
    ok
}

fn centre(path: std::path::PathBuf) -> [u8; 4] {
    let img = Image::from_png(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(img.size(), (64, 48));
    let i = (24 * 64 + 32) * 4;
    img.rgba8()[i..i + 4].try_into().unwrap()
}

#[test]
fn scripted_input_shows_in_the_screenshots() {
    let _turn = one_engine_at_a_time();
    if !has_gpu() {
        return;
    }
    let dir = std::env::temp_dir().join(format!("efe-capture-test-{}", std::process::id()));
    let mut e = game();
    let pulled = Arc::new(AtomicUsize::new(0));
    let p = pulled.clone();
    e.insert_resource(AudioTap {
        sample_rate: 44_100,
        pull: Arc::new(move |n| {
            p.fetch_add(n, Ordering::Relaxed);
            vec![0.0; n * 2]
        }),
    });
    let cfg = CaptureConfig {
        seconds: 1.0,
        fps: 30,
        shots: vec![0.1],
        script: Script::parse("0.2 key Space 0.5; 0.5 shot held").unwrap(),
        ..CaptureConfig::new(&dir)
    };
    let r = capture::run(&mut e, &cfg).unwrap();
    assert_eq!((r.size, r.frames, r.quit_early), ((64, 48), 30, false));
    let files: Vec<_> = r.shots.iter().map(|s| s.file.as_str()).collect();
    assert_eq!(files, ["shot_000.10s.png", "held.png", "end.png"]);
    assert_eq!(centre(dir.join("shot_000.10s.png")), [0, 0, 255, 255]);
    assert_eq!(centre(dir.join("held.png")), [255, 0, 0, 255]);
    assert_eq!(centre(dir.join("end.png")), [0, 0, 255, 255]);
    assert_eq!(pulled.load(Ordering::Relaxed), 44_100, "one second of sound for one second of game");
    assert!(dir.join("report.json").is_file());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_resize_changes_the_target() {
    let _turn = one_engine_at_a_time();
    if !has_gpu() {
        return;
    }
    let mut e = game();
    futures_block(e.init_graphics());
    e.run_frames(1, 1.0 / 60.0);
    e.inject(InputEventKind::Window(WindowEvent::Resized { width: 100, height: 30 }).into());
    e.run_frames(2, 1.0 / 60.0);
    let (w, h, px) = capture::screenshot(&e).unwrap();
    assert_eq!((w, h, px.len()), (100, 30, 100 * 30 * 4));
    assert_eq!(px[..4], [0, 0, 255, 255]);
}

#[test]
fn needs_an_offscreen_engine() {
    let mut e = Engine::with_config(EngineConfig::headless()).unwrap();
    assert!(capture::run(&mut e, &CaptureConfig::new("unused")).is_err());
    assert!(capture::screenshot(&e).is_none());
}

/// `init_graphics` is async for the web; natively it never waits on anything but the driver.
fn futures_block<F: Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
        std::thread::yield_now();
    }
}
