//! Build and run status for the standalone editor (docs/EDITOR.md E5). The pure command lines,
//! compiler output classification and the bounded output buffer now live in
//! `efeengine_project::build` (shared with the in-game editor); this module re-exports them and
//! keeps only the state machine that the editor's UI and doctor advance.

pub use efeengine_project::build::{
    CommandSpec, LineKind, Location, MAX_LINES, OutputBuffer, OutputLine, SNAPSHOT_PATH, build_command, classify, command, game_binary,
    location, run_build, run_command, snapshot_file, target_dir, with_restore,
};

use crate::doctor::{CheckResult, report_lines};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuildStatus {
    Idle,
    Building {
        release: bool,
    },
    Ok,
    /// `code` is `None` when cargo was stopped or killed.
    Failed {
        code: Option<i32>,
    },
}

impl BuildStatus {
    pub fn label(&self) -> String {
        match self {
            BuildStatus::Idle => "build: idle".into(),
            BuildStatus::Building { release } => format!("build: building{}...", if *release { " (release)" } else { "" }),
            BuildStatus::Ok => "build: ok".into(),
            BuildStatus::Failed { code: Some(c) } => format!("build: failed (exit code {c})"),
            BuildStatus::Failed { code: None } => "build: failed (stopped)".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunStatus {
    Stopped,
    Running {
        pid: u32,
    },
    /// The game ended; `status` is the exit status text.
    Exited {
        status: String,
    },
}

impl RunStatus {
    pub fn label(&self) -> String {
        match self {
            RunStatus::Stopped => "game: not running".into(),
            RunStatus::Running { pid } => format!("game: running (pid {pid})"),
            RunStatus::Exited { status } => format!("game: exited ({status})"),
        }
    }
}

/// What the runner thread tells the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunnerEvent {
    BuildStarted {
        release: bool,
    },
    Line(String),
    BuildFinished {
        code: Option<i32>,
    },
    GameStarted {
        pid: u32,
    },
    GameExited {
        status: String,
    },
    Doctor(Vec<CheckResult>),
    /// Build or Run was refused: the Rust toolchain is missing. Carries the message.
    ToolchainMissing(String),
    /// Something the user should read (a failed spawn, a refused Run).
    Notice(String),
}

/// Everything the header and the Errors panel show, advanced by [`RunnerEvent`]s.
#[derive(Debug)]
pub struct BuildState {
    pub build: BuildStatus,
    pub run: RunStatus,
    pub output: OutputBuffer,
    pub notice: Option<String>,
    /// The last Build or Run was refused for a missing toolchain: show "Open rustup.rs".
    pub toolchain_missing: bool,
}

impl Default for BuildState {
    fn default() -> Self {
        Self { build: BuildStatus::Idle, run: RunStatus::Stopped, output: OutputBuffer::default(), notice: None, toolchain_missing: false }
    }
}

impl BuildState {
    pub fn apply(&mut self, ev: RunnerEvent) {
        match ev {
            RunnerEvent::BuildStarted { release } => {
                self.build = BuildStatus::Building { release };
                self.output.clear();
                self.notice = None;
                self.toolchain_missing = false;
            }
            RunnerEvent::Line(l) => self.output.push(l),
            RunnerEvent::BuildFinished { code } => {
                self.build = if code == Some(0) { BuildStatus::Ok } else { BuildStatus::Failed { code } };
            }
            RunnerEvent::GameStarted { pid } => {
                self.run = RunStatus::Running { pid };
                self.notice = None;
            }
            RunnerEvent::GameExited { status } => {
                self.output.push(format!("game exited: {status}"));
                self.run = RunStatus::Exited { status };
            }
            RunnerEvent::Doctor(results) => {
                for l in report_lines(&results) {
                    self.output.push_line(OutputLine { text: l.text, kind: l.kind, location: None });
                }
            }
            RunnerEvent::ToolchainMissing(n) => {
                self.output.push_line(OutputLine { text: n.clone(), kind: LineKind::Error, location: None });
                self.notice = Some(n);
                self.toolchain_missing = true;
            }
            RunnerEvent::Notice(n) => {
                self.output.push_line(OutputLine { text: n.clone(), kind: LineKind::Warning, location: None });
                self.notice = Some(n);
            }
        }
    }

    pub fn building(&self) -> bool {
        matches!(self.build, BuildStatus::Building { .. })
    }

    pub fn running(&self) -> bool {
        matches!(self.run, RunStatus::Running { .. })
    }

    /// Build is possible with a package and no build in progress.
    pub fn can_build(&self, has_package: bool) -> bool {
        has_package && !self.building()
    }

    /// Run needs a package, no build in progress and no game already running.
    pub fn can_run(&self, has_package: bool) -> bool {
        has_package && !self.building() && !self.running()
    }

    /// Stop ends a running game or a build in progress.
    pub fn can_stop(&self) -> bool {
        self.building() || self.running()
    }

    /// The header line.
    pub fn header(&self) -> String {
        format!("{}   {}", self.build.label(), self.run.label())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_machine_build() {
        let mut s = BuildState::default();
        assert_eq!(s.build, BuildStatus::Idle);
        assert!(s.can_build(true) && !s.can_build(false) && !s.can_stop());
        s.apply(RunnerEvent::BuildStarted { release: false });
        assert_eq!(s.build, BuildStatus::Building { release: false });
        assert!(!s.can_build(true) && !s.can_run(true) && s.can_stop());
        s.apply(RunnerEvent::Line("error: boom".into()));
        s.apply(RunnerEvent::BuildFinished { code: Some(101) });
        assert_eq!(s.build, BuildStatus::Failed { code: Some(101) });
        assert!(s.build.label().contains("exit code 101"));
        s.apply(RunnerEvent::BuildStarted { release: true });
        assert!(s.output.is_empty(), "a new build starts a fresh log");
        assert!(s.build.label().contains("release"));
        s.apply(RunnerEvent::BuildFinished { code: Some(0) });
        assert_eq!(s.build, BuildStatus::Ok);
        s.apply(RunnerEvent::BuildStarted { release: false });
        s.apply(RunnerEvent::BuildFinished { code: None });
        assert_eq!(s.build, BuildStatus::Failed { code: None });
    }

    #[test]
    fn status_machine_run() {
        let mut s = BuildState::default();
        s.apply(RunnerEvent::BuildStarted { release: false });
        s.apply(RunnerEvent::BuildFinished { code: Some(0) });
        s.apply(RunnerEvent::GameStarted { pid: 42 });
        assert_eq!(s.run, RunStatus::Running { pid: 42 });
        assert!(s.can_stop() && !s.can_run(true) && s.can_build(true));
        assert!(s.header().contains("build: ok") && s.header().contains("pid 42"));
        s.apply(RunnerEvent::GameExited { status: "exit status: 1".into() });
        assert_eq!(s.run, RunStatus::Exited { status: "exit status: 1".into() });
        assert!(s.header().contains("exited (exit status: 1)"));
        assert!(s.can_run(true) && !s.can_stop());
        assert_eq!(s.output.iter().last().unwrap().text, "game exited: exit status: 1");
        s.apply(RunnerEvent::Notice("could not start".into()));
        assert_eq!(s.notice.as_deref(), Some("could not start"));
    }
}
