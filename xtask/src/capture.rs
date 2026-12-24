//! `cargo xtask capture`: run an example without a window and save screenshots, a video and the
//! sound. The engine does the work (`EFE_CAPTURE*`, docs/CAPTURE.md); this builds the game, sets
//! the variables and prints where the files are.

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::Args;

use crate::project::Project;
use crate::util::{dry_run, root, run, step};
use crate::{api, mods, pick_example, preflight_native};

#[derive(Args)]
pub struct CaptureArgs {
    /// Example name (directory under examples/). Asked for if omitted.
    example: Option<String>,
    /// Output directory (default: target/capture/<example>).
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Game seconds to run.
    #[arg(long, default_value_t = 5.0)]
    seconds: f64,
    /// Render size, WIDTHxHEIGHT (default: the game's window size).
    #[arg(long)]
    size: Option<String>,
    /// Simulated and recorded frames per second.
    #[arg(long, default_value_t = 60)]
    fps: u32,
    /// Also write video.mp4 (needs ffmpeg) and audio.wav.
    #[arg(long)]
    video: bool,
    /// Extra screenshot times in seconds: 0.5,2,3.5. The last frame is always saved (end.png).
    #[arg(long)]
    shots: Option<String>,
    /// Input script: a file, or the script itself ("1 click 400 270; 2 key D 1.5; 3 shot run").
    #[arg(long)]
    input: Option<String>,
    /// Do not run faster than real time (videos and other work on threads).
    #[arg(long)]
    realtime: bool,
    /// Render on the CPU adapter (same picture on every machine, slow).
    #[arg(long)]
    software: bool,
    /// Optimised build.
    #[arg(long)]
    release: bool,
    /// Add the script JIT (cargo feature efeengine-core/jit).
    #[arg(long)]
    jit: bool,
}

pub fn capture(a: CaptureArgs, preflight: bool) -> Result<()> {
    let project = Project::load()?;
    let ex = pick_example(&project, a.example.as_deref())?;
    anyhow::ensure!(ex.native_bin, "example '{}' has no binary target, nothing to capture", ex.dir);
    let input = a
        .input
        .map(|s| {
            let path = PathBuf::from(&s);
            if path.is_file() { std::fs::read_to_string(&path).with_context(|| format!("cannot read {}", path.display())) } else { Ok(s) }
        })
        .transpose()?;
    if preflight {
        preflight_native(false)?;
    }
    api::build_native(&project, &ex, a.release, false, a.jit)?;
    let scripts = api::after_native_build(&project, &ex, a.release)?;
    let profile = api::profile_dir(&project, a.release);
    mods::install_native(&project, &ex, &profile.join(format!("{}.efapi", ex.dir)), &profile.join("mods"))?;

    // Absolute: the game runs in the repo root, the caller may be elsewhere.
    let out = std::path::absolute(a.output.unwrap_or_else(|| project.target_dir.join("capture").join(&ex.dir)))?;
    step(format!("capture: {} for {} s into {}", ex.package, a.seconds, out.display()));
    let mut c = std::process::Command::new(profile.join(format!("{}{}", ex.package, std::env::consts::EXE_SUFFIX)));
    c.current_dir(root())
        .env("EFE_CAPTURE", &out)
        .env("EFE_CAPTURE_SECONDS", a.seconds.to_string())
        .env("EFE_CAPTURE_FPS", a.fps.to_string());
    for (name, value) in [("EFE_CAPTURE_SIZE", a.size), ("EFE_CAPTURE_SHOTS", a.shots), ("EFE_CAPTURE_INPUT", input)] {
        if let Some(v) = value {
            c.env(name, v);
        }
    }
    for (name, on) in [("EFE_CAPTURE_VIDEO", a.video), ("EFE_CAPTURE_REALTIME", a.realtime), ("EFE_CAPTURE_SOFTWARE", a.software)] {
        if on {
            c.env(name, "1");
        }
    }
    if let Some(dir) = scripts {
        c.env("EFE_SCRIPT_DIR", dir);
    }
    run(c)?;
    if !dry_run() {
        // The engine removes an old report first, so a missing one means no capture ran.
        let report = out.join("report.json");
        println!("{}", std::fs::read_to_string(&report).with_context(|| format!("the game wrote no {}", report.display()))?);
    }
    Ok(())
}
