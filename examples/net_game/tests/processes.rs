//! The real binaries over real sockets (TCP, UDP, WebSocket): a server on port 0 and headless
//! clients.

#![allow(clippy::disallowed_methods, clippy::disallowed_types)] // a test drives real processes, threads and clocks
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

/// Starts a server on free ports; returns the address of each `listening` line, in order.
fn server(transports: &str, extra: &[&str]) -> (Process, Vec<String>) {
    let mut args = vec!["--listen", "127.0.0.1:0", "--transport", transports, "--seconds", "90"];
    args.extend_from_slice(extra);
    let mut server = Process::start(SERVER, &args);
    let addresses = transports
        .split(',')
        .map(|kind| {
            let line = server.line_starting("listening ");
            let mut words = line.split_whitespace().skip(1);
            let address = words.next().expect("address").to_string();
            assert_eq!(words.next(), Some(kind), "{line}");
            address
        })
        .collect();
    (server, addresses)
}

fn client(transport: &str, addr: &str, name: &str, extra: &[&str]) -> Process {
    let mut args = vec!["--headless", "--transport", transport, "--connect", addr, "--name", name, "--seconds", "45"];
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

/// Bots on the given transports collect all coins of one server.
fn play_until_the_coins_are_gone(bots: &[(&str, &str)]) {
    let mut transports: Vec<&str> = bots.iter().map(|b| b.0).collect();
    transports.dedup();
    let (mut server, addresses) = server(&transports.join(","), &["--coins", "14"]);
    let args = ["--bot", "--until-coins", "14"];
    let clients: Vec<Process> = bots
        .iter()
        .map(|&(transport, name)| {
            let addr = &addresses[transports.iter().position(|t| *t == transport).unwrap()];
            client(transport, addr, name, &args)
        })
        .collect();
    let views: Vec<_> = clients
        .into_iter()
        .map(|c| {
            let (ok, out) = c.finish();
            assert!(ok, "{out:?}");
            players(&out)
        })
        .collect();

    let mut names: Vec<&str> = bots.iter().map(|b| b.1).collect();
    names.sort_unstable();
    let scores = |seen: &std::collections::BTreeMap<String, (u32, u32)>| seen.iter().map(|(n, p)| (n.clone(), p.0)).collect::<Vec<_>>();
    for seen in &views {
        assert_eq!(seen.keys().collect::<Vec<_>>(), names);
        for (name, &(score, walked)) in seen {
            // with three bots one may be beaten to every coin
            assert!(score > 0 || bots.len() > 2, "{name} collected nothing: {seen:?}");
            assert!(walked > 50, "{name} did not move: {seen:?}");
        }
        assert_eq!(seen.values().map(|p| p.0).sum::<u32>(), 14);
        assert_eq!(scores(seen), scores(&views[0]));
    }
    // and they are what the server counted: its last line for each player
    let mut counted: std::collections::BTreeMap<String, u32> = names.iter().map(|n| (n.to_string(), 0)).collect();
    for _ in 0..14 {
        let line = server.line_starting("coin ");
        counted.insert(field(&line, "name").to_string(), field(&line, "score").parse().unwrap());
    }
    assert_eq!(counted.into_iter().collect::<Vec<_>>(), scores(&views[0]));
}

fn a_full_server_refuses(transport: &str) {
    let (_server, addr) = server(transport, &["--max-players", "1"]);
    let mut first = client(transport, &addr[0], "first", &[]);
    first.line_starting("playing ");
    let (ok, out) = client(transport, &addr[0], "second", &[]).finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == "error: The server is full"), "{out:?}");
}

/// A killed server says nothing over UDP: the client notices by the silence (`lost`).
fn a_missing_and_a_stopping_server_are_reported(transport: &str, lost: &str) {
    let closed = if transport == "udp" {
        std::net::UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string()
    } else {
        std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string()
    };
    let (ok, out) = client(transport, &closed, "nobody", &[]).finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == &format!("error: Cannot reach the server at {closed}")), "{out:?}");

    let (server, addr) = server(transport, &[]);
    let mut player = client(transport, &addr[0], "left", &[]);
    player.line_starting("playing ");
    drop(server);
    let (ok, out) = player.finish();
    assert!(!ok, "{out:?}");
    assert!(out.iter().any(|l| l == &format!("error: {lost}")), "{out:?}");
}

macro_rules! over {
    ($transport:ident, $lost:literal) => {
        mod $transport {
            use super::*;

            #[test]
            fn two_clients_move_see_each_other_and_agree_on_the_scores() {
                let t = stringify!($transport);
                play_until_the_coins_are_gone(&[(t, "alice"), (t, "bob")]);
            }

            #[test]
            fn a_full_server_refuses_with_a_message() {
                a_full_server_refuses(stringify!($transport));
            }

            #[test]
            fn a_missing_server_and_a_stopping_one_are_reported() {
                a_missing_and_a_stopping_server_are_reported(stringify!($transport), $lost);
            }
        }
    };
}

over!(tcp, "The server closed the connection");
over!(udp, "The server closed the connection");
over!(ws, "The server closed the connection");

#[test]
fn one_server_serves_all_three_transports_at_once() {
    play_until_the_coins_are_gone(&[("tcp", "tina"), ("udp", "uwe"), ("ws", "wanda")]);
}
