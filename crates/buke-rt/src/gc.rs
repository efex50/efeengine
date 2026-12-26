//! Mark-sweep collector, weak handles and precise fiber root gathering.

use buke::abi::{MAX_GEN, RootMaps, Value, box_weak, decode};
use efevm::{FiberId, Instance};

use crate::heap::{BukeHeap, GC_START_BYTES, GC_START_OBJECTS, HeapObj, R, err};
use crate::host::BukeHost;
use crate::task::TaskState;

impl BukeHeap {
    fn mark_bits(&mut self, bits: u64, work: &mut Vec<u32>) {
        if let Value::Obj { slot, gen_ } = decode(bits)
            && let Some(s) = self.slots.get_mut(slot as usize)
            && s.gen_ == gen_
            && !s.retired
            && s.obj.is_some()
            && !s.mark
        {
            s.mark = true;
            work.push(slot);
        }
    }

    /// Marks everything reachable from `roots` and the pinned values, frees the rest and
    /// returns how many objects were freed. Weak handles are not followed.
    pub fn collect(&mut self, roots: impl IntoIterator<Item = u64>) -> usize {
        let mut work: Vec<u32> = Vec::new();
        let mut roots_scanned = 0u64;
        for r in roots {
            roots_scanned = roots_scanned.saturating_add(1);
            self.mark_bits(r, &mut work);
        }
        for i in 0..self.pinned.len() {
            let Some(&p) = self.pinned.get(i) else { break };
            roots_scanned = roots_scanned.saturating_add(1);
            self.mark_bits(p, &mut work);
        }
        let mut marked = 0u64;
        let mut edges = 0u64;
        while let Some(i) = work.pop() {
            marked = marked.saturating_add(1);
            // Take the object out so its children can be marked through `&mut self`.
            let Some(obj) = self.slots.get_mut(i as usize).and_then(|s| s.obj.take()) else { continue };
            match &obj {
                HeapObj::List(l) => {
                    for &e in l {
                        edges = edges.saturating_add(1);
                        self.mark_bits(e, &mut work);
                    }
                }
                HeapObj::Dict(d) => {
                    for e in d.entries() {
                        edges = edges.saturating_add(2);
                        self.mark_bits(e.kbits, &mut work);
                        self.mark_bits(e.val, &mut work);
                    }
                }
                // Raw value lanes are never heap references, so the collector only marks the slot.
                HeapObj::Value { .. } | HeapObj::Int64(_) | HeapObj::Entity(_) | HeapObj::Str(_) | HeapObj::Bytes(_) => {}
                HeapObj::Instance { fields, .. } => {
                    for &f in fields {
                        edges = edges.saturating_add(1);
                        self.mark_bits(f, &mut work);
                    }
                }
                HeapObj::ScriptInstance { fields, .. } => {
                    for &f in fields {
                        edges = edges.saturating_add(1);
                        self.mark_bits(f, &mut work);
                    }
                }
                HeapObj::Cell { value } => {
                    edges = edges.saturating_add(1);
                    self.mark_bits(*value, &mut work);
                }
                HeapObj::Closure { captures, .. } => {
                    for &c in captures {
                        edges = edges.saturating_add(1);
                        self.mark_bits(c, &mut work);
                    }
                }
                HeapObj::BoundMethod { receiver, .. } => {
                    edges = edges.saturating_add(1);
                    self.mark_bits(*receiver, &mut work);
                }
            }
            if let Some(s) = self.slots.get_mut(i as usize) {
                s.obj = Some(obj);
            }
        }
        let mut freed = 0usize;
        let n = self.slots.len();
        for i in 0..n {
            let Some(s) = self.slots.get_mut(i) else { break };
            if s.obj.is_none() {
                continue;
            }
            if s.mark {
                s.mark = false;
                continue;
            }
            s.obj = None;
            self.bytes = self.bytes.saturating_sub(s.size);
            s.size = 0;
            self.objects = self.objects.saturating_sub(1);
            freed += 1;
            if s.gen_ >= MAX_GEN {
                s.retired = true;
                self.retired += 1;
            } else {
                s.gen_ += 1;
                self.free.push(i as u32);
            }
        }
        self.freed_total += freed as u64;
        self.collections += 1;
        self.pending_gc = false;
        self.last_gc_cost = marked.saturating_add(edges).saturating_add(roots_scanned).saturating_add(n as u64) / 16;
        self.rearm();
        freed
    }

    /// A requested collection that could not trace precisely: nothing is freed, the threshold
    /// moves out so the program is not asked again at once.
    pub fn skip_collection(&mut self) {
        self.skipped += 1;
        self.pending_gc = false;
        self.last_gc_cost = 0;
        self.gc_bytes = self.bytes.saturating_add(GC_START_BYTES);
        self.gc_objects = self.objects.saturating_add(GC_START_OBJECTS);
    }

    /// Budget units the last collection should be charged (proportional to the heap).
    pub fn last_gc_cost(&self) -> u64 {
        self.last_gc_cost
    }

    /// A weak handle to the object `strong` names (not a root; reads as null after the object
    /// is swept).
    pub fn weak_of(&self, strong: u64) -> R<u64> {
        match decode(strong) {
            Value::Obj { slot, gen_ } if self.live(slot, gen_).is_some() => Ok(box_weak(slot, gen_)),
            _ => err("not a strong handle"),
        }
    }
}

fn push_fiber_roots<H>(inst: &Instance<H>, fiber: FiberId, maps: &RootMaps, out: &mut Vec<u64>) -> Option<()> {
    let frames = inst.fiber_frames(fiber)?;
    for f in &frames {
        let regs = maps.sites.get(&(f.func, f.pc))?;
        for &r in regs {
            out.push(*f.regs.get(r as usize)?);
        }
    }
    Some(())
}

/// Every root of the fiber (registers named by the maps at each frame's site, the maps'
/// globals), or `None` if a frame has no map entry.
pub fn gather_roots<H>(inst: &Instance<H>, fiber: FiberId, maps: Option<&RootMaps>) -> Option<Vec<u64>> {
    let maps = maps?;
    let mut roots = Vec::new();
    push_fiber_roots(inst, fiber, maps, &mut roots)?;
    for &g in &maps.globals {
        roots.push(inst.global(g)?);
    }
    Some(roots)
}

/// Complete GC root set for a module (§8.6): active fiber frames, every waiting and
/// ready-but-unresumed fiber in `tasks`, queued/ready/staged spawn callables and argument lists,
/// strong `TaskOwner::Script.state` handles (including the active owner), and VM globals once.
///
/// Returns `None` if `maps` is missing or any fiber lacks a root map entry at any frame.
pub fn gather_all_roots<H>(
    inst: &Instance<H>,
    active_fiber: FiberId,
    tasks: Option<&TaskState>,
    maps: Option<&RootMaps>,
) -> Option<Vec<u64>> {
    let maps = maps?;
    let mut roots = Vec::new();
    push_fiber_roots(inst, active_fiber, maps, &mut roots)?;
    if let Some(tasks) = tasks {
        for f in tasks.iter_fibers() {
            if f != active_fiber {
                push_fiber_roots(inst, f, maps, &mut roots)?;
            }
        }
        tasks.push_root_handles(&mut roots);
    }
    for &g in &maps.globals {
        roots.push(inst.global(g)?);
    }
    Some(roots)
}

/// Called on `Exit::Yield`. If the yield is a collection request of the running heap, collects
/// (or skips, when root maps do not cover every frame of every live fiber) and returns the budget
/// units to charge; `None` for any other yield.
///
/// `extra_roots` is only called when a collection is pending, before borrowing the heap mutably.
pub fn gc_at_yield<H: BukeHost>(inst: &Instance<H>, fiber: FiberId, host: &mut H, extra_roots: impl FnOnce(&H) -> Vec<u64>) -> Option<u64> {
    if !host.buke_heap_ref().is_some_and(BukeHeap::gc_pending) {
        return None;
    }
    let extra = extra_roots(host);
    let maps = host.buke_roots();
    let gathered = gather_all_roots(inst, fiber, host.buke_tasks_ref(), maps.as_deref());
    let heap = host.buke_heap().ok().filter(|h| h.gc_pending())?;
    match gathered {
        Some(mut roots) => {
            roots.extend(extra);
            heap.collect(roots);
            Some(heap.last_gc_cost())
        }
        None => {
            heap.skip_collection();
            Some(0)
        }
    }
}
