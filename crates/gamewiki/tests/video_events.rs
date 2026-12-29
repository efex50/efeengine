//! Bug 001: a Büke script can compile and read both `VideoFinished` and `VideoSkipped`.

use std::sync::Arc;

use efeengine_core::prelude::*;
use efeengine_core::scripting::LogLevel;
use efeengine_video::{VideoPlugin, VideoScripts};

fn fixture(name: &str) -> Arc<[u8]> {
    let path = format!("{}/../video/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    Arc::from(std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {path}: {e}")))
}

#[test]
fn buke_script_reads_video_finished_and_video_skipped() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(VideoPlugin::headless()).expect("VideoPlugin");
    engine.resources().get::<VideoScripts>().expect("VideoScripts").add_asset("red.webm", fixture("av1_red.webm"));

    let src = r#"
from engine import events
import video
from video import VideoFinished, VideoSkipped

var to_finish := 0
var to_skip := 0
var step := 0

func init():
    to_finish = video.play("red.webm", false)
    to_skip = video.play("red.webm", false)
    print(f"started:{to_finish}:{to_skip}")

func frame(dt: float):
    step += 1
    if step == 2:
        var st := video.skip(to_skip)
        print(f"skip_status:{st}")
    if events.count(VideoFinished) > 0:
        for ev in events.read(VideoFinished):
            print(f"finished:{ev.player}")
    if events.count(VideoSkipped) > 0:
        for ev in events.read(VideoSkipped):
            print(f"skipped:{ev.player}")
"#;

    let compiled = buke::compile(src, "video_events.buke", &engine.api_index()).expect("compile buke script");
    engine.load_module("video_events", &compiled.module.encode()).expect("load buke script");
    engine.run_frames(25, 0.1);

    let logs: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Info).map(|l| l.text.clone()).collect();
    let errs: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(errs.is_empty(), "unexpected script errors: {errs:?}");

    let started = logs.iter().find_map(|l| l.strip_prefix("[video_events] started:")).expect("started line");
    let (to_finish, to_skip) = started.split_once(':').expect("two handles");
    assert!(logs.iter().any(|l| l == "[video_events] skip_status:0"), "logs: {logs:?}");
    assert_eq!(logs.iter().filter(|l| l.as_str() == format!("[video_events] finished:{to_finish}")).count(), 1, "logs: {logs:?}");
    assert_eq!(logs.iter().filter(|l| l.as_str() == format!("[video_events] skipped:{to_skip}")).count(), 1, "logs: {logs:?}");
    assert!(!logs.iter().any(|l| l.as_str() == format!("[video_events] finished:{to_skip}")), "skipped player reported finished: {logs:?}");
    assert!(
        !logs.iter().any(|l| l.as_str() == format!("[video_events] skipped:{to_finish}")),
        "finished player reported skipped: {logs:?}"
    );
}

#[test]
fn buke_script_cannot_forge_video_skipped() {
    let mut engine = Engine::with_config(EngineConfig::headless()).expect("headless engine");
    engine.add_plugin(VideoPlugin::headless()).expect("VideoPlugin");

    let src = r#"
from engine import events
from video import VideoSkipped

func init():
    events.send(VideoSkipped(player = 1))
"#;

    let compiled = buke::compile(src, "forge_skip.buke", &engine.api_index()).expect("compile");
    engine.load_module("forge_skip", &compiled.module.encode()).expect("load");
    engine.run_frames(1, 0.1);
    let errs: Vec<String> = engine.scripting().log_lines().filter(|l| l.level == LogLevel::Error).map(|l| l.text.clone()).collect();
    assert!(!errs.is_empty(), "expected trap when sending host-only video.skipped");
}
