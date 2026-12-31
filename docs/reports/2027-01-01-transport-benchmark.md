# Transport rough-network tests and loopback benchmark (B7)

**Date:** 2027-01-01  
**Scope:** Package B7 of [2026-12-31-net-physics-mods.md](2026-12-31-net-physics-mods.md) (sections 2.9, 2.10 and 5.3)  
**Machine caveat:** Linux sandbox (14 logical CPUs visible via `nproc`), shared with other concurrent builds/processes. Observed 1-minute load average ranged from **2.67 to 21.39** across this session (**2.67 to 6.17** during the benchmark batches). All **times and CPU percentages are therefore rough**. **Byte and packet counts are exact** socket payloads recorded at proxy ingress (before drops).

## 1. Test environment and commands

Build (release, no debug info, `-j 2`, only `efeengine-multiplayer`):

```bash
CARGO_PROFILE_RELEASE_DEBUG=0 cargo build --release -p efeengine-multiplayer --features "renet websocket" --example bot_load -j 2
```

Contract suite and rough-network end-to-end tests:

```bash
cargo test -q -p efeengine-multiplayer --features "renet websocket" --test transport_contract -j 2
cargo test -q -p net_game --test rough_network -j 2 -- --nocapture
```

Load benchmark binary (`./target/release/examples/bot_load`, bots spawned in a child process across 4 threads by default, 2 threads for the 2-bot runs, loopback fault/counting proxy in `crates/multiplayer/examples/bot_load/proxy.rs`, 120-tick warmup):

```bash
BIN=./target/release/examples/bot_load

# Batch 1: clean loopback, 50 bots, 100 NPCs, 60 Hz, 10 s (600 ticks, 150 entities)
for mode in udp renet ws; do
  "$BIN" "$mode" --bots 50 --npcs 100 --hz 60 --seconds 10 --seed 7
done

# Batch 2: 5% loss and 150 ms RTT (+-30 ms jitter, 5% loss / 5% 75 ms stall), 50 bots, 10 s
for mode in udp renet; do
  "$BIN" "$mode" --bots 50 --npcs 100 --hz 60 --seconds 10 --loss-pct 5 --seed 7
  "$BIN" "$mode" --bots 50 --npcs 100 --hz 60 --seconds 10 --delay-ms 75 --jitter-ms 15 --loss-pct 5 --seed 7
done
"$BIN" ws --bots 50 --npcs 100 --hz 60 --seconds 10 --delay-ms 75 --jitter-ms 15 --stall-pct 5 --stall-ms 75 --seed 7

# Batch 3: isolate renet retransmit trigger & --budget 1100 (unreliable State), 50 bots, 8 s
"$BIN" renet --bots 50 --npcs 100 --hz 60 --seconds 8 --delay-ms 75 --jitter-ms 15 --loss-pct 0 --seed 7
"$BIN" renet --bots 50 --npcs 100 --hz 60 --seconds 8 --delay-ms 25 --jitter-ms 5 --loss-pct 5 --seed 7
for mode in udp renet ws; do
  "$BIN" "$mode" --bots 50 --npcs 100 --hz 60 --seconds 8 --budget 1100 --seed 7
done

# Batch 4: budgeted 150 ms RTT + 5% loss, 20% loss (16 bots), 30 Hz clean (50 bots), 8 s
"$BIN" udp   --bots 50 --npcs 100 --hz 60 --seconds 8 --budget 1100 --delay-ms 75 --jitter-ms 15 --loss-pct 5 --seed 7
"$BIN" renet --bots 50 --npcs 100 --hz 60 --seconds 8 --budget 1100 --delay-ms 75 --jitter-ms 15 --loss-pct 5 --seed 7
"$BIN" udp   --bots 16 --npcs 100 --hz 60 --seconds 8 --loss-pct 20 --seed 7
"$BIN" renet --bots 16 --npcs 100 --hz 60 --seconds 8 --loss-pct 20 --seed 7
"$BIN" udp   --bots 50 --npcs 100 --hz 30 --seconds 8 --seed 7
"$BIN" renet --bots 50 --npcs 100 --hz 30 --seconds 8 --seed 7

# Batch 5: ws budgeted stall, ws 30 Hz, tcp clean, sim budgeted, 2-bot rough-network profile (300 ms RTT), 8 s
"$BIN" ws    --bots 50 --npcs 100 --hz 60 --seconds 8 --budget 1100 --delay-ms 75 --jitter-ms 15 --stall-pct 5 --stall-ms 75 --seed 7
"$BIN" ws    --bots 50 --npcs 100 --hz 30 --seconds 8 --seed 7
"$BIN" tcp   --bots 50 --npcs 100 --hz 60 --seconds 8 --seed 7
"$BIN" sim   --bots 50 --npcs 100 --hz 60 --seconds 8 --budget 1100 --latency 0 --loss 0 --seed 7
"$BIN" udp   --bots 2  --npcs 100 --hz 60 --seconds 8 --delay-ms 150 --jitter-ms 30 --loss-pct 5 --seed 7
"$BIN" renet --bots 2  --npcs 100 --hz 60 --seconds 8 --delay-ms 150 --jitter-ms 30 --loss-pct 5 --seed 7
```

Notes on wire counters:
- UDP/renet wire bytes are **UDP payload bytes** entering the proxy from each endpoint (before drops, so lost packets that cause retransmissions are still counted). They exclude IPv4+UDP headers (**+28 B/datagram**; IPv6+UDP is **+48 B/datagram**).
- WebSocket and TCP wire bytes are **exact TCP stream bytes** entering the proxy (including WebSocket/TCP framing headers). Chunk rates (`chunks/s`) reflect OS loopback `read()` coalescing and are not WebSocket frame counts.
- `bot_load` uses `RenetLimits::default()` (`max_unreliable = 1,200 B`, `control_resend = 100 ms`, `available_bytes_per_tick = 60,000 B`). `net_game` and `bot_load` run `renet` without TLS reverse proxy; `ws` is plain `ws://` (no TLS overhead measured here).

## 2. Rough-network end-to-end tests (`examples/net_game/tests/rough_network.rs`)

Two clients, 150 ms each way (300 ms RTT), ±30 ms jitter, 5% loss (and 5% dup / 10% +40 ms reorder variants for UDP/renet), ordered + 5% 150 ms stalls for WebSocket. All 5 tests passed in 25.87 s:

| Test | Forwarded | Dropped | Dup | Reordered / Stalled | Reaction (frames) | Largest step (normal 2.33) | Snapshots (ann / ben) | Corrections after join (ann / ben) | Final convergence |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---|
| `udp` 150 ms ±30 ms, 5% loss | 2,807 | 133 | 0 | 0 | 1 | 2.33 | 486 / 498 | 0 / 0 | exact (`< 0.5`) |
| `udp` + 5% dup, 10% reorder | 2,918 | 148 | 150 | 311 | 1 | 2.33 | 467 / 450 | 0 / 0 | exact (`< 0.5`) |
| `renet` 150 ms ±30 ms, 5% loss | 11,095 | 555 | 0 | 0 | 1 | 2.33 | 482 / 489 | 0 / 0 | exact (`< 0.5`) |
| `renet` + 5% dup, 10% reorder | 11,531 | 567 | 556 | 1,165 | 1 | 2.33 | 458 / 464 | 0 / 0 | exact (`< 0.5`) |
| `websocket` 150 ms ±30 ms, 5% 150 ms stall | 512,571 B | — | — | 147 chunks | 1 | **14.94** | 716 / 721 | **18 / 15** | exact (`< 0.5`) |

Observations:
- Every transport responded to local input on frame 1 before the server could know and converged within tolerance (`< 0.5` units; actual final deltas were 0.00).
- `renet` transmitted **3.95×** as many UDP datagrams as custom UDP (`11,095` vs `2,807`).
- WebSocket exhibited head-of-line blocking under simulated TCP retransmit stalls: 18 / 15 corrections and a 14.94-unit max frame step (6.4× normal step).

## 3. Section 2.9 edge-case coverage

`cargo test -q -p efeengine-multiplayer --features "renet websocket" --test transport_contract -j 2`: **57 passed; 0 failed** (7.86 s).

Two test defects were found and fixed in `crates/multiplayer/tests/transport_contract/edge_cases.rs`: both `max_legal_and_illegal_message_lengths` and `slow_client_full_reliable_queue_does_not_block_healthy_client` used `suite::numbered(i, len)` (which chooses a pseudo-random length in `4..=len`) instead of exact byte lengths, so `max+1` was smaller than the limit and the slow-client loop did not fill `channel_memory`. Replacing those calls with `exact_payload(tag, len)` fixed both tests and exercised the real transport bounds (both passed immediately; no transport bug was exposed there).

| Section 2.9 item | Existing before B7 | Added/fixed in B7 |
|---|---|---|
| Missing, malformed, expired credentials | `renet.rs` (`config_validation_and_redaction`, `wrong_key_wrong_protocol_and_expired_token_are_rejected`), `admission.rs` (malformed/expired EFAD, expired netcode, malformed EFTK) | `edge_cases::missing_efad_user_data_is_rejected` |
| Wrong protocol or server address | `renet.rs` (wrong protocol id) | `edge_cases::token_for_another_server_address_is_rejected` |
| Incorrect server key | `renet.rs`, `admission.rs` | — |
| Modified encrypted datagrams | `renet.rs` (`modified_encrypted_datagram_is_dropped`) | — |
| Unauthorized room | `admission.rs`, `mixed_public.rs` | — |
| Duplicate connection id and admission replay | `admission.rs` (concurrent + post-disconnect + cross-transport replay) | `edge_cases::duplicate_connection_id_is_handled_cleanly` |
| Reconnection with fresh credentials | `mixed_public.rs` (ticket refresh) | `edge_cases::reconnect_with_fresh_credentials_succeeds` |
| Invalid and missing browser origin | `websocket.rs`, `admission.rs`, `mixed_public.rs` | — |
| Expired or reused browser ticket | `admission.rs`, `mixed_public.rs` | — |
| No automatic fallback to unauthenticated UDP | — | `edge_cases::plain_udp_client_cannot_connect_to_renet_server` |
| Baseline larger than normal flush budget | `whole.rs` (virtual), `renet.rs` (no EFEN frag) | `edge_cases::baseline_larger_than_flush_budget_replicates_whole` |
| Max legal and illegal complete-message lengths | — | `edge_cases::max_legal_and_illegal_message_lengths` (fixed exact lengths) |
| Slow client with full reliable queue | `renet.rs` (single-client `WouldBlock`) | `edge_cases::slow_client_full_reliable_queue_does_not_block_healthy_client` (fixed exact lengths) |
| Control-message ordering under loss | `transport_contract` (`*_lossy_control_is_complete_and_ordered`) | — |
| Mixed renet/WebSocket in one world & room | `mixed_public.rs`, `rooms_mux.rs`, `renet.rs` (`mux_serves_renet_and_tcp_clients_together`) | — |
| Listener fairness and peer-id collisions | `src/transport/mux.rs` unit tests | — |
| Clean shutdown and idle keepalives | `transport_contract` (`*_keepalive_*`, `*_disconnect_*`, `renet_close_with_reason_and_timeout_reason`), `udp.rs` | — |

## 4. Loopback benchmark results

### 4.1 Unconstrained deltas (5,759 B/tick state — promoted to `Control` on `renet`)

50 bots, 100 NPCs (150 entities), 60 Hz (`budget = 16.67 ms`), 10 s (600 ticks; `tcp` run was 8 s / 480 ticks):

| Mode / Condition | Load avg | Tick mean / p50 / p95 / p99 / max (ms) | Server CPU (user / sys) | App down / up (KiB/s/c) | Wire down / up (KiB/s/c) | Rate down / up | Avg pkt/chunk down / up (B) | Corrections (per c/s) |
|---|---:|---|---:|---:|---:|---:|---:|---:|
| `udp` clean | 6.17→4.99 | 2.746 / 2.748 / 3.256 / 3.458 / 3.774 | 14.7% (0.94 / 0.53 s) | 354.73 / 4.57 | 364.91 / 6.27 | 360.0 / 60.0 pkt/s | 1038.0 / 107.0 | 0 (0.00) |
| `renet` clean | 6.17→4.99 | 4.517 / 4.477 / 5.319 / 5.602 / 5.899 | 24.6% (1.61 / 0.85 s) | 337.15 / 4.69 | 350.30 / 10.84 | 480.1 / 240.0 pkt/s | 747.2 / 46.3 | 0 (0.00) |
| `ws` clean | 6.17→4.99 | 2.432 / 2.396 / 3.025 / 3.393 / 3.517 | 13.7% (1.03 / 0.34 s) | 337.15 / 3.98 | 337.69 / 4.39 | 60.0 / 60.0 chunks/s | 5759.0 / 75.0 | 0 (0.00) |
| `tcp` clean (8 s) | 5.55→4.42 | 1.868 / 1.844 / 2.392 / 2.540 / 2.697 | 10.2% (0.57 / 0.25 s) | 337.15 / 4.57 | 337.61 / 4.86 | 60.0 / 60.0 chunks/s | 5759.0 / 83.0 | 0 (0.00) |
| `udp` 5% loss, 0 ms | 4.59→5.11 | 2.798 / 2.775 / 3.432 / 3.826 / 3.976 | 15.1% (0.97 / 0.54 s) | 354.73 / 4.81 | 364.91 / 6.75 | 360.0 / 59.9 pkt/s | 1038.0 / 115.3 | 0 (0.00) |
| `renet` 5% loss, 0 ms | 4.59→5.11 | 4.828 / 4.748 / 5.896 / 6.510 / 8.310 | 26.3% (1.79 / 0.84 s) | 337.15 / 6.05 | 368.61 / 12.61 | 496.0 / 239.7 pkt/s | 761.0 / 53.9 | 0 (0.00) |
| `renet` 50 ms RTT ±10 ms, 5% loss (8 s) | 4.63→3.71 | 4.594 / 4.585 / 5.380 / 5.707 / 6.049 | 25.0% (1.41 / 0.59 s) | 337.15 / 6.54 | 368.62 / 13.56 | 495.7 / 239.8 pkt/s | 761.5 / 57.9 | 0 (0.00) |
| `renet` 150 ms RTT ±30 ms, **0% loss** (8 s) | 4.63→3.71 | 6.388 / 6.222 / 7.730 / 8.195 / 8.428 | 34.5% (1.81 / 0.95 s) | 337.15 / 6.92 | **696.18** / 14.64 | **780.0** / 239.9 pkt/s | 914.0 / 62.5 | 0 (0.00) |
| `udp` 150 ms RTT ±30 ms, 5% loss | 4.59→5.11 | 2.606 / 2.600 / 3.170 / 3.662 / 6.632 | 13.9% (0.90 / 0.49 s) | 354.73 / 6.57 | 364.92 / 8.61 | 360.0 / 60.0 pkt/s | 1038.0 / 147.0 | 1 (0.00) |
| `renet` 150 ms RTT ±30 ms, 5% loss | 4.59→5.11 | 9.061 / 7.992 / **17.755** / **26.583** / 33.832 | **43.5%** (3.04 / 1.39 s) | 337.15 / 6.42 | **720.66** / 15.92 | **800.8** / 237.5 pkt/s | 921.5 / 68.6 | 43 (0.09) |
| `ws` 150 ms RTT ±30 ms, 5% 75 ms stall | 4.59→5.11 | 2.096 / 2.084 / 2.586 / 2.867 / 3.143 | 11.8% (0.93 / 0.25 s) | 337.15 / 6.79 | 337.87 / 7.20 | 60.1 / 59.0 chunks/s | 5759.0 / 125.0 | 62 (0.13) |

Proxy drop/stall totals in the measured window: `udp` 5% loss 0 ms dropped 8,956/1,457; `renet` 5% loss 0 ms dropped 12,289/5,998; `renet` 50 ms RTT 5% loss dropped 9,765/4,809; `udp` 150 ms RTT 5% loss dropped 8,913/1,498; `renet` 150 ms RTT 5% loss dropped 19,976/5,956 (and achieved **59.0 ticks/s**, below 60 Hz); `ws` stalled 2,943 chunks. `min bot ticks` was 578–598 (10 s) and 478–479 (8 s); all 50 clients stayed connected.

### 4.2 Budgeted deltas (`--budget 1100`, unreliable `State`, no promotion)

50 bots, 100 NPCs (150 entities), 60 Hz (`budget = 16.67 ms`), 8 s (480 ticks):

| Mode / Condition | Tick mean / p50 / p95 / p99 / max (ms) | Server CPU (user / sys) | App down / up (KiB/s/c) | Wire down / up (KiB/s/c) | Rate down / up | Avg pkt/chunk down / up (B) | Corrections (per c/s) |
|---|---|---:|---:|---:|---:|---:|---:|
| `udp` clean | 1.854 / 1.856 / 2.359 / 2.646 / 2.925 | 10.7% (0.75 / 0.11 s) | 63.28 / 4.57 | 64.96 / 6.27 | 60.0 / 60.0 pkt/s | 1109.0 / 107.0 | 0 (0.00) |
| `renet` clean | 3.280 / 3.272 / 3.897 / 4.323 / 4.892 | 18.4% (1.07 / 0.40 s) | 63.28 / 4.59 | 69.44 / 10.74 | **240.0 / 240.0 pkt/s** | 296.3 / 45.8 | 0 (0.00) |
| `ws` clean | 2.537 / 2.486 / 3.205 / 3.416 / 3.595 | 14.5% (0.96 / 0.20 s) | 63.28 / 5.10 | 63.62 / 5.52 | 60.0 / 60.0 chunks/s | 1085.0 / 94.1 | 0 (0.00) |
| `sim` clean (1 thread, server+bots) | 1.016 / 0.999 / 1.210 / 1.368 / 1.655 | 99.4% (unpaced loop) | 63.28 / 5.16 | — | — | — | 0 (0.00) |
| `udp` 150 ms RTT ±30 ms, 5% loss | 1.853 / 1.840 / 2.302 / 2.555 / 2.917 | 10.6% (0.74 / 0.11 s) | 63.28 / 6.57 | 64.99 / 8.61 | 60.0 / 60.0 pkt/s | 1109.0 / 147.0 | 0 (0.00) |
| `renet` 150 ms RTT ±30 ms, 5% loss | 3.578 / 3.518 / 4.460 / 4.842 / 5.124 | 20.1% (1.24 / 0.37 s) | 63.28 / 6.57 | 70.28 / 13.95 | **240.0 / 240.1 pkt/s** | 299.9 / 59.5 | 0 (0.00) |
| `ws` 150 ms RTT ±30 ms, 5% 75 ms stall | 2.637 / 2.550 / 3.384 / 3.600 / 3.984 | 14.8% (0.94 / 0.24 s) | 63.28 / 6.79 | 63.58 / 7.19 | 60.0 / 58.9 chunks/s | 1085.0 / 125.0 | 64 (0.16) |

*(With `--budget 1100`, `renet` emitted **0** datagrams > 1,200 B: max 1,126/1,078 B clean, 1,148/1,078 B lossy. Dropped down/up: `udp` 1,172/1,186, `renet` 4,837/4,700; `ws` stalled 2,317 chunks.)*

### 4.3 Additional points: 20% loss stress, 30 Hz, and 2-bot 300 ms RTT

| Scenario | Mode | Tick mean / p99 / max (ms) | Server CPU | Wire down / up (KiB/s/c) | Rate down / up (pkt or chunk/s) | Max datagram down / up (B) | Corrections (per c/s) |
|---|---|---|---:|---:|---:|---:|---:|
| 16 bots, 100 NPCs, 60 Hz, 20% loss, 0 ms, 8 s | `udp` | 1.025 / 1.395 / 1.582 | 5.6% | 280.18 / 7.47 | 240.2 / 60.0 | 1200 / 147 | 4 (0.03) |
| 16 bots, 100 NPCs, 60 Hz, 20% loss, 0 ms, 8 s | `renet` | 1.877 / 2.429 / 2.854 | 10.2% | 340.83 / 13.40 | 480.8 / 240.0 | 1229 / 1078 | 1 (0.01) |
| 50 bots, 100 NPCs, 30 Hz clean, 8 s (240 ticks) | `udp` | 2.922 / 3.806 / 3.917 | 7.6% | 182.31 / 3.13 | 179.8 / 30.0 | 1200 / 107 | 0 (0.00) |
| 50 bots, 100 NPCs, 30 Hz clean, 8 s (240 ticks) | `renet` | 4.784 / 6.817 / 9.305 | 13.0% | 175.22 / 5.40 | 240.1 / 120.2 | 1229 / 1078 | 0 (0.00) |
| 50 bots, 100 NPCs, 30 Hz clean, 8 s (240 ticks) | `ws` | 2.519 / 3.458 / 3.508 | 7.1% | 168.72 / 2.49 | 30.0 / 30.0 chunks/s | — | 0 (0.00) |
| 2 bots, 100 NPCs, 60 Hz, 300 ms RTT ±60 ms, 5% loss, 8 s | `udp` | 0.294 / 0.425 / 0.470 | 1.6% | 248.66 / 8.48 | 240.5 / 59.1 | 1200 / 147 | 17 (1.10) |
| 2 bots, 100 NPCs, 60 Hz, 300 ms RTT ±60 ms, 5% loss, 8 s | `renet` | 0.695 / 1.233 / 1.484 | 3.9% | **823.05** / 20.67 | **1005.1** / 240.0 | 1229 / 1078 | 0 (0.00) |

### 4.4 Datagram size and IP/UDP header-adjusted bandwidth

- Custom `udp` never exceeded **1,200 B** payload in any run (`0` packets > 1,200 B, `0` > 1,472 B). Upstream max was `117 B` clean / `147 B` with input redundancy.
- `renet` hit **1,229 B** downstream when slicing promoted `State` messages (e.g., 120,029 datagrams > 1,200 B in clean 10 s 50-bot run = 4 full 1,200 B slices + 29 B header per client per tick), and **1,078 B** upstream during the netcode `ConnectionRequest` handshake. It produced **0** datagrams > 1,472 B (IPv4 Ethernet MTU payload limit); 1,229 B + 48 B IPv6/UDP = **1,277 B**, fitting inside the 1,280 B IPv6 minimum MTU with 3 bytes to spare.
- Derived IPv4+UDP total (+28 B/datagram) for clean 60 Hz 50-bot runs:
  - Unconstrained: `udp` **374.75 / 7.91 KiB/s** vs `renet` **363.43 / 17.40 KiB/s** (−3.0% down, **+120.0% up**).
  - `--budget 1100`: `udp` **66.60 / 7.91 KiB/s** vs `renet` **76.00 / 17.30 KiB/s** (+14.1% down, **+118.7% up**).

## 5. Two root causes found in `renet`

1. **Fixed `resend_time = 100 ms` + `State` promotion causes catastrophic spurious retransmits when RTT > 100 ms.**  
   Upstream `renet` 2.0.1 (`channel/reliable.rs`) uses a fixed `Duration` (`resend_time`), not an RTT-adaptive timer. `RenetLimits::default().control_resend` is `100 ms`. Whenever a `State` snapshot exceeds `max_unreliable` (1,200 B) and `link.rs` promotes it to `Channel::Control` (`ReliableOrdered`), any link with RTT > 100 ms retransmits every slice before an ACK can return: **696.18 KiB/s down at 150 ms RTT with 0% loss** (+106% over the 337.15 KiB/s app payload), **720.66 KiB/s and p99 = 26.583 ms at 150 ms RTT + 5% loss**, and **823.05 KiB/s (3.31× custom UDP) at 300 ms RTT + 5% loss**. With `--budget 1100`, snapshots stay unreliable and the amplification disappears completely (`70.28 KiB/s`).
2. **4× packet rate from unpiggybacked `Packet::Ack` + multiple `send_packets()` calls per frame.**  
   Upstream `renet` 2.0.1 (`remote_connection.rs:516-523`) always emits pending ACKs as a standalone `Packet::Ack` datagram (never piggybacked onto data), and assigns it a sequence number that the peer acknowledges in turn. In addition, `transport/renet/{server,client}.rs` calls `send_packets()` in `step_network()` (via `begin_tick()`) *and* `ServerSession`/`ClientSession` call `flush()` twice per frame (`PreUpdate` receive and `FixedUpdate` capture). That yields **240.0 pkt/s** (= 4× 60 Hz) in both directions even with `--budget 1100` (vs custom UDP's **60.0 pkt/s**), driving higher upstream wire bytes (+62–120% with IP/UDP) and higher kernel `sys` CPU time (0.37–0.40 s vs 0.11 s).

No transport behavior was altered in B7 (per package scope).

## 6. Decision gate check (section 2.10) and recommendation

For 50 bots, 60 Hz:

| Gate criterion | Result |
|---|---|
| All functional and authentication tests pass | **Pass** (`transport_contract` 57/57, `rough_network` 5/5) |
| p99 tick within 16.67 ms | **Pass** when budgeted (4.84 ms) or RTT ≤ 50 ms (5.71 ms); **Fail** unconstrained at 150 ms RTT + 5% loss (**26.58 ms**) |
| No loss-induced convergence failure in `rough_network` | **Pass** (all 5 scenarios converged identically) |
| `renet` CPU within ~20% of custom UDP | **Fail** (+67% clean unconstrained, +72–90% budgeted, +213% unconstrained 150 ms RTT + 5% loss; rough due to shared host) |
| `renet` wire within ~20% of custom UDP | **Mixed / Fail**: down is −4% clean / +8% budgeted / **+97.5%** unconstrained 150 ms RTT + 5% loss; up is **+62–73% payload** (**+119–120%** incl. IPv4+UDP) |

**Recommendation (decision belongs to the owner):** **Do not retire the custom UDP transport yet.**

- Use encrypted `renet` (with `EFAD` admission and `Config::budget` keeping per-tick deltas ≤ 1,200 B) as the **default public native Internet transport**, because authentication, encryption and single-use admission outweigh the extra CPU and 240 pkt/s overhead at budgeted workloads (20.1% of one core, p99 4.84 ms for 50 bots).
- **Keep the custom UDP transport** as an **optional** (feature-gated or explicitly selected) LAN/trusted/low-overhead transport — never as an automatic public-network fallback — until `renet`'s two measured issues are addressed:
  1. Adaptive/larger `control_resend` (or keeping snapshots unreliable, e.g. unreliable fragmentation rather than promoting `State` to `ReliableOrdered`), and
  2. Avoiding redundant `send_packets()` calls inside `begin_tick()` when `explicit_tick` is active (plus evaluating piggybacked ACKs or an alternative transport if packet rate / CPU still exceeds the gate).
- Re-run the benchmark on an idle, pinned machine before any retirement decision.

## 7. Not measured in this run

Per section 2.10, the following were outside this session's ~1-minute-per-batch budget or shared-machine constraints:
- 5-minute runs repeated 5 times with CPU pinning (`taskset` isolation).
- 100-client runs, idle / reconnect-burst workloads, and larger/representative game worlds.
- Peak per-peer queue memory, snapshot-age / input-to-authoritative-effect latency histograms, and simultaneous mixed `renet` + `wss://` browser load measurement.
- TLS (`wss://`) overhead (plain loopback `ws://` was measured).
