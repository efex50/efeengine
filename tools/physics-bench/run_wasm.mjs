// Runs a wasm-bindgen `--target nodejs` build of `physics-bench` in Node.js.
//
// Usage:
//   node tools/physics-bench/run_wasm.mjs --pkg <dir> --out <file.json> [options]
//
// Options:
//   --pkg <dir>                 Directory containing physics_bench.js / physics_bench_bg.wasm
//   --out <path>                Output JSON report path
//   --ticks <N>                 Ticks per fixture (default: 10000)
//   --checkpoint-every <N>      Checkpoint cadence (default: 100)
//   --seed-lo <u32>             Low 32 bits of seed (default: 0x20270101)
//   --seed-hi <u32>             High 32 bits of seed (default: 0x5EED00C5)
//   --fixtures <csv>            Comma-separated fixture filter (default: all)
//   --label <label>             Run label
//   --all-ticks                 Record per-tick hashes
//   --feature-graph-file <path> Path to `cargo tree -e features` text or JSON

import fs from "node:fs";
import path from "node:path";
import { createRequire } from "node:module";

const require = createRequire(import.meta.url);
const args = process.argv.slice(2);
const opts = {
  pkg: "",
  out: "",
  ticks: 10000,
  checkpointEvery: 100,
  seedLo: 0x20270101,
  seedHi: 0x5eed00c5,
  fixtures: "",
  label: "",
  allTicks: false,
  featureGraphFile: "",
  featureGraphCmd: "",
};

for (let i = 0; i < args.length; i++) {
  const a = args[i];
  if (a === "--pkg") opts.pkg = args[++i];
  else if (a === "--out") opts.out = args[++i];
  else if (a === "--ticks") opts.ticks = Number(args[++i]);
  else if (a === "--checkpoint-every") opts.checkpointEvery = Number(args[++i]);
  else if (a === "--seed-lo") opts.seedLo = Number(args[++i]) >>> 0;
  else if (a === "--seed-hi") opts.seedHi = Number(args[++i]) >>> 0;
  else if (a === "--fixtures") opts.fixtures = args[++i];
  else if (a === "--label") opts.label = args[++i];
  else if (a === "--all-ticks") opts.allTicks = true;
  else if (a === "--feature-graph-file") opts.featureGraphFile = args[++i];
  else if (a === "--feature-graph-cmd") opts.featureGraphCmd = args[++i];
  else throw new Error(`unknown argument: ${a}`);
}

if (!opts.pkg || !opts.out) {
  throw new Error("both --pkg and --out are required");
}

function parseFeatureGraph(command, raw) {
  const targets = ["rapier2d", "rapier3d", "parry2d", "parry3d", "simba", "glamx", "wide", "libm", "indexmap"];
  const crates = {};
  for (const line of raw.split(/\r?\n/)) {
    const trimmed = line.replace(/^[├└│─\s]+/, "");
    if (trimmed.startsWith("(*)")) continue;
    for (const t of targets) {
      const idx = trimmed.indexOf(`${t} v`);
      if (idx >= 0) {
        const entry = trimmed.slice(idx).replace(/ \(\*\)$/, "").trim();
        crates[t] = crates[t] ?? [];
        if (!crates[t].includes(entry)) crates[t].push(entry);
      }
    }
  }
  return { command, crates, raw };
}

let featureGraphJson = "";
if (opts.featureGraphFile) {
  const raw = fs.readFileSync(opts.featureGraphFile, "utf8");
  try {
    JSON.parse(raw);
    featureGraphJson = raw;
  } catch {
    featureGraphJson = JSON.stringify(parseFeatureGraph(opts.featureGraphCmd || "cargo tree -e features", raw));
  }
}

const pkgDir = path.resolve(opts.pkg);
const wasmPath = path.join(pkgDir, "physics_bench_bg.wasm");
const wasmBytes = fs.statSync(wasmPath).size;
const mod = require(path.join(pkgDir, "physics_bench.js"));

const t0 = performance.now();
const json = mod.run_bench_json(
  opts.ticks,
  opts.checkpointEvery,
  opts.seedLo,
  opts.seedHi,
  opts.fixtures,
  opts.label,
  opts.allTicks,
  featureGraphJson,
);
const elapsedMs = performance.now() - t0;

const parsed = JSON.parse(json);
if (parsed.error) {
  throw new Error(parsed.error);
}

fs.mkdirSync(path.dirname(path.resolve(opts.out)), { recursive: true });
fs.writeFileSync(opts.out, json);

console.log(
  `wasm=${wasmBytes}B label=${parsed.build.label} enhanced=${parsed.build.enhanced_determinism} ` +
    `features=${parsed.build.target_features.join(",")} ticks=${parsed.ticks} wall=${elapsedMs.toFixed(1)}ms out=${opts.out}`,
);
for (const f of parsed.fixtures) {
  console.log(
    `  ${f.name.padEnd(28)} hash=${f.final_hash} roll=${f.final_rolling_hash} ` +
      `ev=${String(f.event_count).padEnd(5)} nf=${f.non_finite_count} ` +
      `p50=${f.step_stats.p50_us.toFixed(2)}us p95=${f.step_stats.p95_us.toFixed(2)}us ` +
      `p99=${f.step_stats.p99_us.toFixed(2)}us total=${f.step_stats.total_step_ms.toFixed(2)}ms`,
  );
}
