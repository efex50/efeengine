//! The real `physics_net_server` and `physics_net_client` binaries over real sockets (TCP, UDP, WS).

#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_physics_net_server");
const CLIENT: &str = env!("CARGO_BIN_EXE_physics_net_client");
const DEADLINE: Duration = Duration::from_secs(45);

struct Process {
    child: Child,
    lines: Receiver<String>,
}

impl Process {
    fn start(program: &str, args: &[&str]) -> Self {
        let mut child = Command::new(program).args(args).stdout(Stdio::piped()).spawn().expect("start process");
        let stdout = child.stdout.take().expect("stdout");
        let (send, lines) = channel();
        std::thread::spawn(move || {
            for line in BufReader::new(stdout).lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    break;
                }
            }
        });
        Self { child, lines }
    }

    fn line_starting(&mut self, prefix: &str) -> String {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let line = self.lines.recv_timeout(left).unwrap_or_else(|e| panic!("no line {prefix:?}: {e}"));
            if line.starts_with(prefix) {
                return line;
            }
        }
    }

    fn finish(mut self) -> (bool, Vec<String>) {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                break status;
            }
            assert!(Instant::now() < deadline, "process timed out");
            std::thread::sleep(Duration::from_millis(20));
        };
        (status.success(), self.lines.iter().collect())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('=')).unwrap_or_else(|| panic!("no {key} in {line:?}"))
}

fn run_two_bots_over(transport: &str) {
    let mut server = Process::start(SERVER, &["--listen", "127.0.0.1:0", "--transport", transport, "--seconds", "20"]);
    let line = server.line_starting("listening ");
    let mut words = line.split_whitespace().skip(1);
    let addr = words.next().expect("addr").to_string();
    assert_eq!(words.next(), Some(transport), "{line}");

    let c0 =
        Process::start(CLIENT, &["--headless", "--bot", "--transport", transport, "--connect", &addr, "--name", "alice", "--seconds", "4"]);
    let c1 =
        Process::start(CLIENT, &["--headless", "--bot", "--transport", transport, "--connect", &addr, "--name", "bob", "--seconds", "4"]);

    let (ok0, out0) = c0.finish();
    let (ok1, out1) = c1.finish();
    assert!(ok0, "client 0 failed: {out0:?}");
    assert!(ok1, "client 1 failed: {out1:?}");

    for (name, out) in [("alice", &out0), ("bob", &out1)] {
        let player_lines: Vec<&String> = out.iter().filter(|l| l.starts_with("player ")).collect();
        assert_eq!(player_lines.len(), 2, "{name} expected 2 players: {out:?}");
        for p in &player_lines {
            let walked: f32 = field(p, "walked").parse().unwrap();
            assert!(walked > 2.0, "{name} saw player barely move: {p}");
        }
        let max_box_move =
            out.iter().filter(|l| l.starts_with("box ")).map(|l| field(l, "moved").parse::<f32>().unwrap()).fold(0.0_f32, f32::max);
        assert!(max_box_move > 0.3, "{name} saw no pushed box: {out:?}");
        let summary = out.iter().find(|l| l.starts_with("summary ")).expect("summary line");
        let jumps: u64 = field(summary, "jumps").parse().unwrap();
        let sounds: u64 = field(summary, "sound_events").parse().unwrap();
        assert!(jumps >= 1 && sounds == jumps, "{name} jump/sound mismatch: {summary}");
    }
}

#[test]
fn two_clients_over_tcp() {
    run_two_bots_over("tcp");
}

#[test]
fn two_clients_over_udp() {
    run_two_bots_over("udp");
}

#[test]
fn two_clients_over_websocket() {
    run_two_bots_over("ws");
}
