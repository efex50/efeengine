//! Host boundary, registration helpers, charge/yield protocol and GC resume loop.

use std::sync::Arc;

use buke::abi::RootMaps;
use buke::metadata::RuntimeMeta;
use efevm::{ApiType as T, Args, Caller, Exit, FiberId, HostFn, HostOk, HostRegistry, Instance, RegistryError, Results, Trap};

use crate::api::NS;
use crate::gc::gc_at_yield;
use crate::heap::BukeHeap;

pub(crate) type R<T> = Result<T, Trap>;
pub(crate) type Params<'a> = &'a [(&'a str, T)];

/// Host capability required by the `buke.*` host functions and [`drive_gc`].
///
/// The engine implements this on `ScriptHost` (selecting the running module's slot); standalone
/// runners implement it on their own host struct. No global heap or mutex is used.
pub trait BukeHost {
    /// The running module's heap, created with its quotas on first use.
    fn buke_heap(&mut self) -> Result<&mut BukeHeap, Trap>;

    /// The running module's heap if already created, without allocating one on first access.
    fn buke_heap_ref(&self) -> Option<&BukeHeap>;

    /// Precise GC root maps for the running module (`None` skips collection).
    fn buke_roots(&self) -> Option<Arc<RootMaps>>;

    /// Symbols, value layouts, classes and call targets of the running module. `None` (a legacy or
    /// metadata-less module) makes every metadata-dependent host function trap.
    fn buke_meta(&self) -> Option<Arc<RuntimeMeta>> {
        None
    }

    /// Whether `buke.gc_collect` is allowed for the running module (mods are refused in core).
    fn allow_gc_collect(&self) -> bool {
        true
    }

    /// The running module's cooperative task scheduler state (`None` disables task host calls).
    fn buke_tasks(&mut self) -> Option<&mut crate::task::TaskState> {
        None
    }

    /// Read-only view of the running module's cooperative task scheduler state.
    fn buke_tasks_ref(&self) -> Option<&crate::task::TaskState> {
        None
    }

    /// Current logical time in seconds used by `buke.sleep`.
    fn buke_now(&self) -> f64 {
        0.0
    }
}

/// Runs `f` on the running module's heap; charges the O(n) work it did (including on error paths)
/// and asks for a collection (`Yield`) when an allocation left the heap over its soft threshold.
pub(crate) fn call<H: BukeHost, X>(c: &mut Caller<'_, H>, f: impl FnOnce(&mut BukeHeap) -> R<X>) -> R<(X, HostOk)> {
    let h = c.host().buke_heap()?;
    let r = f(h);
    let charge = h.take_charge();
    let ok = if h.gc_pending() { HostOk::Yield } else { HostOk::Continue };
    c.charge(charge);
    r.map(|x| (x, ok))
}

pub(crate) fn bits(a: &Args<'_>, i: usize) -> R<u64> {
    a.i64(i).map(|v| v as u64)
}

pub(crate) fn reg<H: BukeHost + 'static, F>(
    r: &mut HostRegistry<H>,
    name: &str,
    doc: &str,
    params: Params<'_>,
    results: Params<'_>,
    f: F,
) -> Result<(), RegistryError>
where
    F: Fn(&mut Caller<'_, H>, &Args<'_>, &mut Results<'_>) -> R<HostOk> + Send + Sync + 'static,
{
    let mut d = HostFn::new(NS, name).doc(doc);
    for (n, t) in params {
        d = d.param(*n, t.clone());
    }
    for (n, t) in results {
        d = d.result(*n, t.clone());
    }
    r.register(d, f)
}

/// A function with one `Any`/`i64` result computed from the heap and the arguments.
pub(crate) fn any<H: BukeHost + 'static, F>(
    r: &mut HostRegistry<H>,
    name: &str,
    doc: &str,
    params: Params<'_>,
    f: F,
) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<u64> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[("value", T::I64)], move |c, a, res| {
        let (v, ok) = call(c, |h| f(h, a))?;
        res.set_i64(0, v as i64)?;
        Ok(ok)
    })
}

/// A function without results.
pub(crate) fn unit<H: BukeHost + 'static, F>(
    r: &mut HostRegistry<H>,
    name: &str,
    doc: &str,
    params: Params<'_>,
    f: F,
) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<()> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[], move |c, a, _res| Ok(call(c, |h| f(h, a))?.1))
}

/// A function with one `bool` result.
pub(crate) fn boolean<H: BukeHost + 'static, F>(
    r: &mut HostRegistry<H>,
    name: &str,
    doc: &str,
    params: Params<'_>,
    f: F,
) -> Result<(), RegistryError>
where
    F: Fn(&mut BukeHeap, &Args<'_>) -> R<bool> + Send + Sync + 'static,
{
    reg(r, name, doc, params, &[("value", T::Bool)], move |c, a, res| {
        let (v, ok) = call(c, |h| f(h, a))?;
        res.set_bool(0, v)?;
        Ok(ok)
    })
}

/// Resumes `fiber` until it exits for a reason other than a pending GC yield on `BukeHost`'s
/// heap, collecting (or skipping when root maps are incomplete) at each GC yield and charging the
/// collection cost to `budget`.
///
/// Any other `Exit::Yield` stops the loop and is returned unchanged. If a collection consumes the
/// remaining budget, the fiber is not resumed again (resuming with budget 0 after a host call
/// leaves `pc` off a block leader, so the interpreter would run the rest of the block for free)
/// and `Exit::OutOfBudget` is returned.
pub fn drive_gc<H: BukeHost>(
    inst: &mut Instance<H>,
    fiber: FiberId,
    host: &mut H,
    budget: u64,
    mut extra_roots: impl FnMut(&H) -> Vec<u64>,
) -> (Exit, u64) {
    let (mut exit, mut units) = inst.resume_units(fiber, host, budget);
    while matches!(exit, Exit::Yield) {
        let Some(cost) = gc_at_yield(inst, fiber, host, &mut extra_roots) else { break };
        units = units.saturating_add(cost);
        let remaining = budget.saturating_sub(units);
        if remaining == 0 {
            exit = Exit::OutOfBudget;
            break;
        }
        let (e, u) = inst.resume_units(fiber, host, remaining);
        exit = e;
        units = units.saturating_add(u);
    }
    (exit, units)
}
