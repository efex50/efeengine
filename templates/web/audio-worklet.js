// efeengine-audio output: an AudioWorkletProcessor that plays the engine's mixer output.
//
// Two modes, chosen by the first message on `port` (sent by web_backend.rs):
//   {type:"shared", buffer, buf, mask, channels, head, tail, underruns, output, played, kick, kickBelow}
//       The mixer runs on a Web Worker and writes an SPSC ring in the wasm shared memory. All
//       indices are Uint32 ELEMENT indices into `buffer` (byte address / 4). Never allocates in process().
//   {type:"post", maxQueued, lowWater}
//       No shared memory: the main thread posts interleaved stereo Float32Arrays, this class queues
//       them and reports {type:"stats", queued, received, output, played, underruns} (deltas for the
//       last three; frames) about every 8 quanta.
//   {type:"stop"}: stop touching memory; process() returns false.
// Until the first message the output is silence.

class EfeRingPlayer extends AudioWorkletProcessor {
  constructor() {
    super();
    this.mode = 0; // 0 none, 1 shared, 2 post
    this.stopped = false;
    this.quanta = 0;
    this.seen = false;
    this.port.onmessage = (e) => this.onMessage(e.data);
  }

  onMessage(d) {
    if (this.stopped) return;
    if (d instanceof Float32Array) {
      if (this.mode === 2) this.push(d);
      return;
    }
    if (!d || typeof d !== "object") return;
    if (d.type === "stop") {
      this.stopped = true;
      this.u32 = null;
      this.f32 = null;
      this.queue = null;
      if (this.kick) { try { this.kick.close(); } catch (_) {} this.kick = null; }
    } else if (d.type === "shared" && this.mode === 0) {
      this.u32 = new Uint32Array(d.buffer);
      this.f32 = new Float32Array(d.buffer);
      this.bufI = d.buf;
      this.mask = d.mask;
      this.ch = d.channels;
      this.hI = d.head;
      this.tI = d.tail;
      this.uI = d.underruns;
      this.oI = d.output;
      this.pI = d.played;
      this.kick = d.kick;
      this.kickBelow = d.kickBelow;
      this.sinceKick = 8;
      this.mode = 1;
    } else if (d.type === "post" && this.mode === 0) {
      this.queue = [];
      this.off = 0; // frames already consumed from queue[0]
      this.queued = 0;
      this.maxQueued = d.maxQueued | 0;
      this.lowWater = d.lowWater | 0;
      this.lowSent = false;
      this.received = 0;
      this.accOut = 0;
      this.accPlayed = 0;
      this.accUnder = 0;
      this.mode = 2;
    }
  }

  push(a) {
    const frames = a.length >> 1;
    this.received = (this.received + frames) >>> 0;
    this.queue.push(a);
    this.lowSent = false;
    this.queued += frames;
    while (this.queued > this.maxQueued && this.queue.length > 1) {
      const first = this.queue[0];
      const left = (first.length >> 1) - this.off;
      this.queue.shift();
      this.queued -= left;
      this.off = 0;
    }
  }

  process(inputs, outputs) {
    if (this.stopped) return false;
    const out = outputs[0];
    if (!out || out.length === 0) return true;
    const L = out[0];
    const R = out.length > 1 ? out[1] : null;
    const n = L.length;
    if (this.mode === 1) this.processShared(L, R, n);
    else if (this.mode === 2) this.processPost(L, R, n);
    else {
      L.fill(0);
      if (R) R.fill(0);
    }
    return true;
  }

  processShared(L, R, n) {
    const u = this.u32, f = this.f32, ch = this.ch, mask = this.mask, base = this.bufI;
    const head = Atomics.load(u, this.hI);
    const tail = u[this.tI]; // only this side stores the tail
    const avail = Math.floor(((head - tail) >>> 0) / ch);
    const copy = avail < n ? avail : n;
    for (let i = 0; i < copy; i++) {
      const s = tail + i * ch;
      L[i] = f[base + (s & mask)];
      if (R) R[i] = ch > 1 ? f[base + ((s + 1) & mask)] : L[i];
    }
    for (let i = copy; i < n; i++) {
      L[i] = 0;
      if (R) R[i] = 0;
    }
    // Only advance the tail when data was read: a stale worklet must never overwrite it.
    if (copy > 0) Atomics.store(u, this.tI, (tail + copy * ch) >>> 0);
    Atomics.add(u, this.oI, n);
    Atomics.add(u, this.pI, copy);
    if (copy > 0) this.seen = true;
    if (copy < n && this.seen) Atomics.add(u, this.uI, 1);
    this.sinceKick++;
    if (avail - copy < this.kickBelow && this.sinceKick >= 8 && this.kick) {
      this.sinceKick = 0;
      this.kick.postMessage(0);
    }
  }

  processPost(L, R, n) {
    let i = 0;
    const q = this.queue;
    while (i < n && q.length > 0) {
      const a = q[0];
      const frames = a.length >> 1;
      let o = this.off;
      while (i < n && o < frames) {
        L[i] = a[o * 2];
        if (R) R[i] = a[o * 2 + 1];
        i++;
        o++;
      }
      if (o >= frames) {
        q.shift();
        this.off = 0;
      } else {
        this.off = o;
      }
    }
    this.queued -= i;
    for (let j = i; j < n; j++) {
      L[j] = 0;
      if (R) R[j] = 0;
    }
    this.accOut += n;
    this.accPlayed += i;
    if (i > 0) this.seen = true;
    if (i < n && this.seen) this.accUnder++;
    const low = this.queued < this.lowWater && !this.lowSent;
    if (low) this.lowSent = true;
    if (low || ++this.quanta % 8 === 0) this.report();
  }

  report() {
    this.port.postMessage({
      type: "stats",
      queued: this.queued,
      received: this.received,
      output: this.accOut,
      played: this.accPlayed,
      underruns: this.accUnder,
    });
    this.accOut = 0;
    this.accPlayed = 0;
    this.accUnder = 0;
  }
}

registerProcessor("efe-ring-player", EfeRingPlayer);
