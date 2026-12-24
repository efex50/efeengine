//! The pure side of build and run, shared by the standalone editor and the in-game editor
//! (docs/EDITOR.md E5, E6.2): command lines, compiler output classification, the bounded output
//! buffer, the background build runner and the restart snapshot path. No engine dependency.

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{RecvTimeoutError, Sender, channel};
use std::thread::JoinHandle;
use std::time::Duration;

/// The Errors panel keeps this many lines.
pub const MAX_LINES: usize = 2000;

/// The restart snapshot file, relative to the project directory.
pub const SNAPSHOT_PATH: &str = "target/efe-restart.ron";

/// A process to start: program, arguments, working directory and extra environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub env: Vec<(String, String)>,
}

/// `cargo build -p <package> --bin <package> [--release]` in `project_dir`, without colour codes.
pub fn build_command(project_dir: &Path, package: &str, release: bool) -> CommandSpec {
    let mut args: Vec<String> = ["build", "-p", package, "--bin", package].iter().map(|s| s.to_string()).collect();
    if release {
        args.push("--release".into());
    }
    CommandSpec { program: "cargo".into(), args, cwd: project_dir.to_path_buf(), env: vec![("CARGO_TERM_COLOR".into(), "never".into())] }
}

/// Cargo's target directory: `$CARGO_TARGET_DIR` (relative to the project) or `<project>/target`.
pub fn target_dir(project_dir: &Path, env: Option<&str>) -> PathBuf {
    match env.filter(|e| !e.is_empty()) {
        Some(e) => project_dir.join(e), // join keeps an absolute `e` as is
        None => project_dir.join("target"),
    }
}

/// `<target>/<debug|release>/<package>` with the platform's executable suffix.
pub fn game_binary(target: &Path, release: bool, package: &str) -> PathBuf {
    target.join(if release { "release" } else { "debug" }).join(format!("{package}{}", std::env::consts::EXE_SUFFIX))
}

/// The game binary itself (not `cargo run`, so Stop kills the game), with the editor link on.
pub fn run_command(project_dir: &Path, target: &Path, package: &str, release: bool, socket: &str) -> CommandSpec {
    CommandSpec {
        program: game_binary(target, release, package).to_string_lossy().into_owned(),
        args: Vec::new(),
        cwd: project_dir.to_path_buf(),
        env: vec![("EFE_EDITOR".into(), "1".into()), ("EFE_EDITOR_SOCKET".into(), socket.to_string())],
    }
}

/// `spec` with `EFE_RESTORE_SNAPSHOT` set: the game restores that file after its setup (E6.2).
pub fn with_restore(mut spec: CommandSpec, snapshot: &Path) -> CommandSpec {
    spec.env.push(("EFE_RESTORE_SNAPSHOT".into(), snapshot.to_string_lossy().into_owned()));
    spec
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineKind {
    Error,
    Warning,
    Other,
}

/// `error:`, `error[E0432]:` and `warning:` lines (cargo and rustc) are diagnostics.
pub fn classify(line: &str) -> LineKind {
    let t = line.trim_start();
    let head = |w: &str| t.strip_prefix(w).is_some_and(|r| r.starts_with(':') || r.starts_with('['));
    if head("error") {
        LineKind::Error
    } else if head("warning") {
        LineKind::Warning
    } else {
        LineKind::Other
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    pub file: String,
    pub line: u32,
    pub col: Option<u32>,
}

impl Location {
    /// `file:line`.
    pub fn short(&self) -> String {
        format!("{}:{}", self.file, self.line)
    }
}

/// The `--> src/main.rs:3:5` line rustc prints under a diagnostic.
pub fn location(line: &str) -> Option<Location> {
    let rest = line.trim_start().strip_prefix("-->")?.trim();
    let mut parts = rest.rsplitn(3, ':');
    let last = parts.next()?.trim().parse::<u32>().ok()?;
    match (parts.next(), parts.next()) {
        (Some(mid), Some(file)) => match mid.trim().parse::<u32>() {
            Ok(line) => Some(Location { file: file.into(), line, col: Some(last) }),
            Err(_) => None,
        },
        (Some(file), None) => Some(Location { file: file.into(), line: last, col: None }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputLine {
    pub text: String,
    pub kind: LineKind,
    pub location: Option<Location>,
}

/// The last [`MAX_LINES`] lines, newest at the back. A `-->` line takes the colour of the
/// diagnostic above it.
#[derive(Debug, Default)]
pub struct OutputBuffer {
    lines: VecDeque<OutputLine>,
    context: Option<LineKind>,
}

impl OutputBuffer {
    pub fn push(&mut self, text: impl Into<String>) {
        let text = text.into();
        let loc = location(&text);
        let mut kind = classify(&text);
        if kind == LineKind::Other && loc.is_some() {
            kind = self.context.unwrap_or(LineKind::Other);
        }
        if kind != LineKind::Other {
            self.context = Some(kind);
        } else if text.trim().is_empty() {
            self.context = None;
        }
        self.push_line(OutputLine { text, kind, location: loc });
    }

    /// Add a line whose kind is already known.
    pub fn push_line(&mut self, line: OutputLine) {
        if self.lines.len() == MAX_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(line);
    }

    pub fn clear(&mut self) {
        self.lines.clear();
        self.context = None;
    }

    pub fn len(&self) -> usize {
        self.lines.len()
    }

    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = &OutputLine> {
        self.lines.iter()
    }

    /// The `file:line` of every error in the buffer.
    pub fn error_locations(&self) -> Vec<String> {
        self.lines.iter().filter(|l| l.kind == LineKind::Error).filter_map(|l| l.location.as_ref()).map(Location::short).collect()
    }
}

/// Absolute snapshot path for `EFE_RESTORE_SNAPSHOT`.
pub fn snapshot_file(project_dir: &Path) -> PathBuf {
    project_dir.join(SNAPSHOT_PATH)
}

/// A `std::process::Command` built from a [`CommandSpec`] (program, args, working directory,
/// environment).
pub fn command(spec: &CommandSpec) -> Command {
    let mut c = Command::new(&spec.program);
    c.args(&spec.args).current_dir(&spec.cwd).envs(spec.env.iter().map(|(k, v)| (k, v)));
    c
}

/// Run a build, calling `on_line` for each stdout or stderr line as it arrives. Returns the exit
/// code (`None` when `cancel` killed it or a signal ended it), or an error when it did not start.
pub fn run_build(spec: &CommandSpec, cancel: &AtomicBool, mut on_line: impl FnMut(String)) -> Result<Option<i32>, String> {
    let mut child = command(spec)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not start {}: {e}", spec.program))?;
    let (tx, rx) = channel::<String>();
    let mut readers = Vec::new();
    if let Some(out) = child.stdout.take() {
        readers.push(pump(out, tx.clone()));
    }
    if let Some(err) = child.stderr.take() {
        readers.push(pump(err, tx.clone()));
    }
    drop(tx);
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(l) => on_line(l),
            Err(RecvTimeoutError::Timeout) => {
                if cancel.load(Ordering::Relaxed) {
                    // rustc children may keep the pipes open for a moment: do not wait for them.
                    let _ = child.kill();
                    let _ = child.wait();
                    return Ok(None);
                }
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
    for r in readers {
        let _ = r.join();
    }
    child.wait().map(|s| s.code()).map_err(|e| e.to_string())
}

fn pump(src: impl std::io::Read + Send + 'static, tx: Sender<String>) -> JoinHandle<()> {
    std::thread::spawn(move || {
        for line in BufReader::new(src).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end_matches('\r').to_string();
            if tx.send(line).is_err() {
                break;
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_command_line() {
        let d = Path::new("/proj");
        let c = build_command(d, "demo", false);
        assert_eq!(
            (c.program.as_str(), c.args.as_slice()),
            ("cargo", ["build", "-p", "demo", "--bin", "demo"].map(String::from).as_slice())
        );
        assert_eq!(c.cwd, d);
        let r = build_command(d, "demo", true);
        assert_eq!(r.args.last().map(String::as_str), Some("--release"));
        assert_eq!(r.args.len(), 6);
    }

    #[test]
    fn run_command_line_uses_the_binary_and_env() {
        let d = Path::new("/proj");
        let t = target_dir(d, None);
        assert_eq!(t, Path::new("/proj/target"));
        let c = run_command(d, &t, "demo", false, "efe-editor-9");
        assert_eq!(Path::new(&c.program), Path::new("/proj/target/debug").join(format!("demo{}", std::env::consts::EXE_SUFFIX)));
        assert!(c.args.is_empty());
        assert!(c.env.contains(&("EFE_EDITOR".into(), "1".into())));
        assert!(c.env.contains(&("EFE_EDITOR_SOCKET".into(), "efe-editor-9".into())));
        let r = run_command(d, &t, "demo", true, "s");
        assert!(r.program.contains("target/release") || r.program.contains("target\\release"));
        assert_eq!(target_dir(d, Some("out")), Path::new("/proj/out"));
        assert_eq!(target_dir(d, Some("/abs")), Path::new("/abs"));
        assert_eq!(target_dir(d, Some("")), Path::new("/proj/target"));
    }

    #[test]
    fn restore_env_is_added() {
        let t = target_dir(Path::new("/p"), None);
        let c = with_restore(run_command(Path::new("/p"), &t, "demo", false, "s"), Path::new("/p/target/efe-restart.ron"));
        assert!(c.env.contains(&("EFE_RESTORE_SNAPSHOT".into(), "/p/target/efe-restart.ron".into())));
        assert!(c.env.contains(&("EFE_EDITOR".into(), "1".into())));
    }

    #[test]
    fn classifies_lines() {
        assert_eq!(classify("error[E0432]: unresolved import `x`"), LineKind::Error);
        assert_eq!(classify("error: could not compile `demo` (bin \"demo\") due to 1 previous error"), LineKind::Error);
        assert_eq!(classify("warning: unused variable: `x`"), LineKind::Warning);
        assert_eq!(classify("   Compiling demo v0.1.0"), LineKind::Other);
        assert_eq!(classify("errors are fun"), LineKind::Other);
        assert_eq!(classify("    Finished `dev` profile"), LineKind::Other);
    }

    #[test]
    fn extracts_locations() {
        let l = location("  --> src/main.rs:3:5").unwrap();
        assert_eq!(l, Location { file: "src/main.rs".into(), line: 3, col: Some(5) });
        assert_eq!(l.short(), "src/main.rs:3");
        assert_eq!(location("--> a/b.rs:12").unwrap().line, 12);
        assert_eq!(location("--> C:\\x\\a.rs:7:1").unwrap().file, "C:\\x\\a.rs");
        assert_eq!(location("error: nope"), None);
        assert_eq!(location("--> no_numbers"), None);
    }

    #[test]
    fn buffer_is_bounded_and_ordered() {
        let mut b = OutputBuffer::default();
        for i in 0..MAX_LINES + 50 {
            b.push(format!("line {i}"));
        }
        assert_eq!(b.len(), MAX_LINES);
        assert_eq!(b.iter().next().unwrap().text, "line 50");
        assert_eq!(b.iter().last().unwrap().text, format!("line {}", MAX_LINES + 49));
        b.clear();
        assert!(b.is_empty());
    }

    #[test]
    fn location_line_takes_the_diagnostic_colour() {
        let mut b = OutputBuffer::default();
        b.push("warning: unused");
        b.push(" --> src/a.rs:1:1");
        b.push("");
        b.push(" --> src/b.rs:2:2"); // not under a diagnostic any more
        b.push("error[E0308]: mismatched types");
        b.push(" --> src/main.rs:4:9");
        let kinds: Vec<_> = b.iter().map(|l| l.kind).collect();
        assert_eq!(kinds, [LineKind::Warning, LineKind::Warning, LineKind::Other, LineKind::Other, LineKind::Error, LineKind::Error]);
        assert_eq!(b.error_locations(), ["src/main.rs:4"]);
    }

    #[test]
    fn snapshot_file_is_under_the_project() {
        assert_eq!(snapshot_file(Path::new("/p")), Path::new("/p/target/efe-restart.ron"));
    }

    #[cfg(unix)]
    #[test]
    fn run_build_streams_lines_and_reports_the_code() {
        let spec = CommandSpec {
            program: "sh".into(),
            args: vec!["-c".into(), "echo built; echo 'error: boom' >&2; exit 3".into()],
            cwd: std::env::temp_dir(),
            env: Vec::new(),
        };
        let mut lines = Vec::new();
        let code = run_build(&spec, &AtomicBool::new(false), |l| lines.push(l)).unwrap();
        assert_eq!(code, Some(3));
        assert!(lines.contains(&"built".to_string()));
        assert!(lines.iter().any(|l| l.contains("error: boom")));
    }

    #[cfg(unix)]
    #[test]
    fn run_build_reports_a_missing_program() {
        let mut spec = CommandSpec { program: "/no/such/game".into(), args: Vec::new(), cwd: std::env::temp_dir(), env: Vec::new() };
        spec.program = "/no/such/game".into();
        assert!(run_build(&spec, &AtomicBool::new(false), |_| {}).is_err());
    }
}
