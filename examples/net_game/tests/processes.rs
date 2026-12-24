//! The real binaries over real sockets: a server on port 0 and headless clients.

#![cfg(all(feature = "client", feature = "server", not(target_family = "wasm")))]

use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

const SERVER: &str = env!("CARGO_BIN_EXE_net_game_server");
const CLIENT: &str = env!("CARGO_BIN_EXE_net_game_client");
/// Far above what a run takes: only a hang reaches it.
const DEADLINE: Duration = Duration::from_secs(60);

/// A child that does not outlive the test, with its stdout read on a thread.
struct Process {
    child: Child,
    lines: Receiver<String>,
}

impl Process {
    fn start(program: &str, args: &[&str]) -> Self {
        let mut child = Command::new(program).args(args).stdout(Stdio::piped()).spawn().expect("start");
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

    /// Wait for the exit; returns success and the rest of the output.
    fn finish(mut self) -> (bool, Vec<String>) {
        let deadline = Instant::now() + DEADLINE;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait") {
                break status;
            }
            assert!(Instant::now() < deadline, "a process hangs");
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

fn server(extra: &[&str]) -> (Process, String) {
    let mut args = vec!["--listen", "127.0.0.1:0", "--seconds", "90"];
    args.extend_from_slice(extra);
    let mut server = Process::start(SERVER, &args);
    let addr = server.line_starting("listening ").split_off("listening ".len());
    (server, addr)
}

fn client(addr: &str, name: &str, extra: &[&str]) -> Process {
    let mut args = vec!["--headless", "--connect", addr, "--name", name, "--seconds", "45"];
    args.extend_from_slice(extra);
    Process::start(CLIENT, &args)
}

fn field<'a>(line: &'a str, key: &str) -> &'a str {
    line.split_whitespace().find_map(|w| w.strip_prefix(key)?.strip_prefix('=')).unwrap_or_else(|| panic!("no {key} in {line:?}"))
}

/// name -> (score, distance walked), as one client saw it.
fn players(output: &[String]) -> std::collections::BTreeMap<String, (u32, u32)> {
    output
        .iter()
        .filter(|l| l.starts_with("player "))
        .map(|l| (field(l, "name").to_string(), (field(l, "score").parse().unwrap(), field(l, "walked").parse().unwrap())))
        .collect()
}

#[test]
fn two_clients_move_see_each_other_and_agree_on_the_scores() {
    let (mut server, addr) = server(&["--coins", "14"]);
    let args = ["--bot", "--until-coins", "14"];
    let alice = client(&addr, "alice", &args);
    let bob = client(&addr, "bob", &args);
    let (alice_ok, alice) = alice.finish();
    let (bob_ok, bob) = bob.finish();
    assert!(alice_ok && bob_ok, "{alice:?}\n{bob:?}");

    let (at_alice, at_bob) = (players(&alice), players(&bob));
    for seen in [&at_alice, &at_bob] {
        assert_eq!(seen.keys().collect::<Vec<_>>(), ["alice", "bob"]);
        for (name, &(score, walked)) in seen {
            assert!(score > 0, "{name} collected nothing: {seen:?}");
            assert!(walked > 50, "{name} did not move: {seen:?}");
        }
        assert_eq!(seen.values().map(|p| p.0).sum::<u32>(), 14);
    }
    let scores = |seen: &std::collections::BTreeMap<String, (u32, u32)>| seen.iter().map(|(n, p)| (n.clone(), p.0)).collect::<Vec<_>>();
    assert_eq!(scores(&at_alice), scores(&at_bob));
    // and they are what the server counted: its last line for each player
    let mut counted = std::collections::BTreeMap::new();
    for _ in 0..14 {
        let line = server.line_starting("coin ");
        counted.insert(field(&line, "name").to_string(), field(&line, "score").parse().unwrap());
    }
    assert_eq!(counted.into_iter().collect::<Vec<(String, u32)>>(), scores(&at_alice));
}

#[test]
fn a_full_server_refuses_with_a_message() {
    let (_server, addr) = server(&["--max-players", "1"]);
    let mut first = client(&addr, "first", &[]);
    first.line_starting("playing ");
    let (ok, out) = client(&addr, "second", &[]).finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == "error: The server is full"), "{out:?}");
}

#[test]
fn a_missing_server_and_a_stopping_one_are_reported() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
    let (ok, out) = client(&closed, "nobody", &[]).finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == &format!("error: Cannot reach the server at {closed}")), "{out:?}");

    let (server, addr) = server(&[]);
    let mut player = client(&addr, "left", &[]);
    player.line_starting("playing ");
    drop(server);
    let (ok, out) = player.finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == "error: The server closed the connection"), "{out:?}");
}
