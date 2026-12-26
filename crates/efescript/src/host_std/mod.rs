//! The `std` host namespaces for efescript v2 and standalone Buke programs: `std` (console, sound,
//! exit), `std.time`, `std.fs` (directory-handle-confined), and `std.math` (registered for
//! standalone Buke runs so `std_registry` keeps its fixed v2 API surface).

mod fs;
#[cfg(test)]
mod tests;

use std::io::{BufRead, Read};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use efevm::api::{ApiType, HostFn, HostRegistry};
use efevm::{Caller, GuestSlice, HostOk, Trap};

use crate::prelude::Host;
use fs::{FsCap, DENIED};
pub use fs::{FsLimits, MAX_FS_OP_BYTES, MAX_FS_TOTAL_BYTES, MAX_PATH_BYTES};

/// Default total program output cap across Buke `print` and `std.*` output (1 MiB).
pub const MAX_OUTPUT_BYTES: usize = 1 << 20;
/// Maximum line bytes read from input in one `std.read_line` call before stopping.
pub const MAX_STDIN_LINE: usize = 1 << 20;
/// Marker appended once when output exceeds `output_cap`.
pub const OUTPUT_TRUNCATED: &[u8] = b"[output truncated]\n";

const CHARGE_DIV: u64 = 64;

/// Host state for programs that import `std.*`: wraps an output/sound `Host`, an input source for
/// `read_line`, optional output/filesystem caps, the exit code requested by `std.exit`, and the
/// start time of `std.time.now_ms`.
pub struct StdEnv<H: Host> {
    /// Output and sound host.
    pub host: H,
    input: Box<dyn BufRead>,
    exit_code: Option<i32>,
    start: Instant,
    output_cap: Option<usize>,
    output_written: usize,
    output_truncated: bool,
    fs_limits: FsLimits,
    fs_used: u64,
}

impl<H: Host> StdEnv<H> {
    /// No input: `read_line` sees end of input.
    pub fn new(host: H) -> Self {
        Self::with_input(host, Vec::new())
    }

    /// `read_line` reads the process stdin.
    pub fn with_stdin(host: H) -> Self {
        Self {
            host,
            input: Box::new(std::io::BufReader::new(std::io::stdin())),
            exit_code: None,
            start: Instant::now(),
            output_cap: None,
            output_written: 0,
            output_truncated: false,
            fs_limits: FsLimits::default(),
            fs_used: 0,
        }
    }

    /// `read_line` reads these bytes (for tests).
    pub fn with_input(host: H, input: impl Into<Vec<u8>>) -> Self {
        Self {
            host,
            input: Box::new(std::io::Cursor::new(input.into())),
            exit_code: None,
            start: Instant::now(),
            output_cap: None,
            output_written: 0,
            output_truncated: false,
            fs_limits: FsLimits::default(),
            fs_used: 0,
        }
    }

    /// Enforces a total output cap across all writes (including Buke `print` once flushed here).
    #[must_use]
    pub fn with_output_cap(mut self, cap: usize) -> Self {
        self.output_cap = Some(cap);
        self
    }

    /// Overrides the per-operation and cumulative `std.fs` byte caps.
    #[must_use]
    pub fn with_fs_limits(mut self, limits: FsLimits) -> Self {
        self.fs_limits = limits;
        self
    }

    /// The code passed to `std.exit`, if it was called.
    pub fn exit_code(&self) -> Option<i32> {
        self.exit_code
    }

    /// Records the exit code requested by `std.exit`.
    pub(crate) fn set_exit_code(&mut self, code: i32) {
        self.exit_code = Some(code);
    }

    /// Remaining bytes allowed before output hits `output_cap` (`None` when uncapped).
    pub fn output_remaining(&self) -> Option<usize> {
        self.output_cap.map(|cap| if self.output_truncated { 0 } else { cap.saturating_sub(self.output_written) })
    }

    /// Whether output was truncated by `output_cap`.
    pub fn is_output_truncated(&self) -> bool {
        self.output_truncated
    }

    /// Marks output truncated and emits [`OUTPUT_TRUNCATED`] once.
    pub fn truncate_output(&mut self) {
        if !self.output_truncated {
            self.output_truncated = true;
            if self.output_cap.is_some() {
                self.host.write_out(OUTPUT_TRUNCATED);
            }
        }
    }

    /// Writes `bytes` to the underlying host, enforcing `output_cap` when set.
    pub fn write_out(&mut self, bytes: &[u8]) {
        let Some(cap) = self.output_cap else {
            self.host.write_out(bytes);
            return;
        };
        if self.output_truncated {
            return;
        }
        let next = self.output_written.saturating_add(bytes.len());
        if next > cap {
            self.truncate_output();
            return;
        }
        self.output_written = next;
        self.host.write_out(bytes);
    }

    /// Atomically writes `bytes` followed by `\n` under `output_cap`.
    pub fn write_line_out(&mut self, bytes: &[u8]) {
        let Some(cap) = self.output_cap else {
            self.host.write_out(bytes);
            self.host.write_out(b"\n");
            return;
        };
        if self.output_truncated {
            return;
        }
        let need = bytes.len().saturating_add(1);
        let next = self.output_written.saturating_add(need);
        if next > cap {
            self.truncate_output();
            return;
        }
        self.output_written = next;
        self.host.write_out(bytes);
        self.host.write_out(b"\n");
    }

    /// Total bytes transferred by `std.fs` so far.
    pub fn fs_bytes_used(&self) -> u64 {
        self.fs_used
    }

    fn fs_remaining(&self) -> u64 {
        self.fs_limits.max_total_bytes.saturating_sub(self.fs_used)
    }

    fn record_fs_bytes(&mut self, n: u64) {
        self.fs_used = self.fs_used.saturating_add(n);
    }
}

/// Shared host environment adapter so `register_std` and `register_math` serve both v2
/// (`StdEnv<H>`) and standalone Buke (`BukeEnv<H>`).
pub trait StdHostEnv<H: Host> {
    fn std_env(&mut self) -> &mut StdEnv<H>;
    /// Flushes any buffered Buke `print` output into `std_env().write_out(...)` before `std.*`
    /// writes so output order stays exact and shares the output cap.
    fn flush_buke_output(&mut self) {}
}

impl<H: Host> StdHostEnv<H> for StdEnv<H> {
    fn std_env(&mut self) -> &mut StdEnv<H> {
        self
    }
}

/// Options of the `std` host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StdOptions {
    /// The directory `std.fs` works in. `None` (the default) denies every `std.fs` call.
    pub fs_root: Option<PathBuf>,
}

fn length(bytes: &[u8]) -> i64 {
    i64::try_from(bytes.len()).unwrap_or(i64::MAX)
}

fn charge_bytes(len: u64) -> u64 {
    len / CHARGE_DIV
}

fn check_slice_bounds<E>(caller: &Caller<'_, E>, slice: GuestSlice) -> Result<(), Trap> {
    let end = slice.ptr.checked_add(slice.len).ok_or(Trap::OutOfBounds)?;
    if end > caller.memory().len() {
        return Err(Trap::OutOfBounds);
    }
    Ok(())
}

/// Reads a guest string slice only after bounding its length against `max_len` (no oversized host
/// allocation on untrusted lengths).
fn read_bounded_str<E>(caller: &Caller<'_, E>, slice: GuestSlice, max_len: usize) -> Result<Result<String, i32>, Trap> {
    check_slice_bounds(caller, slice)?;
    if slice.len > u64::try_from(max_len).unwrap_or(u64::MAX) {
        return Ok(Err(DENIED));
    }
    caller.read_str(slice).map(Ok)
}

/// Builds the `std` registry for v2 `.efa`/`.efvm` programs: namespaces `std`, `std.time`, `std.fs`
/// (version 1, owner `std`, 12 functions total). `std.fs` is always registered so the index does
/// not depend on options, and returns `-2` unless `opts.fs_root` is set.
///
/// # Panics
/// Never: the registered names and signatures are fixed and valid.
#[expect(clippy::expect_used, reason = "fixed names and signatures: every test of the std host registers them")]
pub fn std_registry<H: Host + 'static>(opts: &StdOptions) -> HostRegistry<StdEnv<H>> {
    let mut reg = HostRegistry::new();
    reg.set_game("std");
    register_std(&mut reg, opts).expect("the std registry is statically valid");
    reg
}

/// Registers `std`, `std.time`, and `std.fs` on any [`HostRegistry`] whose host implements
/// [`StdHostEnv`]. Opens `opts.fs_root` (when set) once as a directory capability.
pub fn register_std<E, H>(reg: &mut HostRegistry<E>, opts: &StdOptions) -> Result<(), efevm::api::RegistryError>
where
    H: Host + 'static,
    E: StdHostEnv<H> + 'static,
{
    let fs_cap = opts.fs_root.as_deref().map(FsCap::open);
    reg.define_namespace("std", 1, "std", "Console output and input, sound and process control.")?;
    reg.define_namespace("std.time", 1, "std", "Clocks.")?;
    reg.define_namespace(
        "std.fs",
        1,
        "std",
        "Files below a root directory chosen by the host. Every call returns -2 when the host gave no root.",
    )?;

    reg.register(
        HostFn::new("std", "print").doc("Write the bytes of `text` to standard output, without a line break.").param("text", ApiType::Str),
        |caller, args, _| {
            let slice = args.str(0)?;
            check_slice_bounds(caller, slice)?;
            caller.host().flush_buke_output();
            if let Some(rem) = caller.host().std_env().output_remaining() {
                if slice.len > u64::try_from(rem).unwrap_or(u64::MAX) {
                    caller.host().std_env().truncate_output();
                    caller.charge(1);
                    return Ok(HostOk::Continue);
                }
            }
            let bytes = caller.read_bytes(slice)?;
            caller.charge(charge_bytes(u64::try_from(bytes.len()).unwrap_or(u64::MAX)));
            caller.host().std_env().write_out(&bytes);
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "println")
            .doc("Write the bytes of `text` to standard output, followed by a line break.")
            .param("text", ApiType::Str),
        |caller, args, _| {
            let slice = args.str(0)?;
            check_slice_bounds(caller, slice)?;
            caller.host().flush_buke_output();
            if let Some(rem) = caller.host().std_env().output_remaining() {
                if slice.len.saturating_add(1) > u64::try_from(rem).unwrap_or(u64::MAX) {
                    caller.host().std_env().truncate_output();
                    caller.charge(1);
                    return Ok(HostOk::Continue);
                }
            }
            let bytes = caller.read_bytes(slice)?;
            caller.charge(charge_bytes(u64::try_from(bytes.len()).unwrap_or(u64::MAX)));
            caller.host().std_env().write_line_out(&bytes);
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "print_i64").doc("Write `v` as a signed decimal number, without a line break.").param("v", ApiType::I64),
        |caller, args, _| {
            let s = args.i64(0)?.to_string();
            caller.host().flush_buke_output();
            caller.host().std_env().write_out(s.as_bytes());
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "print_f64")
            .doc("Write `v` in Rust's shortest round-trip decimal form, without a line break.")
            .param("v", ApiType::F64),
        |caller, args, _| {
            let s = format!("{}", args.f64(0)?);
            caller.host().flush_buke_output();
            caller.host().std_env().write_out(s.as_bytes());
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "print_char")
            .doc("Write the Unicode character with code point `c` as UTF-8; an invalid code point traps.")
            .param("c", ApiType::I32),
        |caller, args, _| {
            let Some(ch) = char::from_u32(args.i32(0)?.cast_unsigned()) else {
                return Err(Trap::Host("std.print_char: invalid character".into()));
            };
            let mut buf = [0u8; 4];
            caller.host().flush_buke_output();
            caller.host().std_env().write_out(ch.encode_utf8(&mut buf).as_bytes());
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "read_line")
            .doc(
                "Read one line from standard input into `buf` without its line break, truncated \
                 to the buffer size; returns the bytes written, or -1 at end of input.",
            )
            .param("buf", ApiType::Bytes)
            .result("len", ApiType::I64),
        |caller, args, res| {
            let buf = args.bytes(0)?;
            if buf.ptr > i64::MAX.cast_unsigned() || buf.len > i64::MAX.cast_unsigned() {
                return Err(Trap::OutOfBounds);
            }
            check_slice_bounds(caller, buf)?;
            // Bound input buffering so a line without a newline cannot exhaust host memory.
            let max_read = u64::try_from(MAX_STDIN_LINE).unwrap_or(u64::MAX).saturating_add(1);
            let mut line = Vec::new();
            let read_res = caller.host().std_env().input.by_ref().take(max_read).read_until(b'\n', &mut line);
            match read_res {
                Ok(0) | Err(_) => res.set_i64(0, -1)?,
                Ok(_) => {
                    if line.ends_with(b"\n") {
                        line.pop();
                        if line.ends_with(b"\r") {
                            line.pop();
                        }
                    }
                    let n = line.len().min(usize::try_from(buf.len).unwrap_or(usize::MAX));
                    let out = line.get(..n).unwrap_or(&line);
                    caller.charge(charge_bytes(u64::try_from(out.len()).unwrap_or(u64::MAX)));
                    caller.write_bytes(buf.ptr, out)?;
                    res.set_i64(0, length(out))?;
                }
            }
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "play_sound")
            .doc("Play the sound file at `path` and wait until it ends; returns 0, or 1 on any failure.")
            .param("path", ApiType::Str)
            .result("status", ApiType::I32),
        |caller, args, res| {
            let slice = args.str(0)?;
            check_slice_bounds(caller, slice)?;
            if slice.len > u64::try_from(MAX_PATH_BYTES).unwrap_or(u64::MAX) {
                res.set_i32(0, 1)?;
                return Ok(HostOk::Continue);
            }
            let bytes = caller.read_bytes(slice)?;
            let status = match std::str::from_utf8(&bytes) {
                Err(_) => 1,
                Ok(path) => match caller.host().std_env().host.play_sound(path) {
                    Ok(()) => 0,
                    Err(e) => {
                        eprintln!("efescript: std.play_sound failed: {e}");
                        1
                    }
                },
            };
            res.set_i32(0, status)?;
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std", "exit").doc("Stop the program with exit code `code`.").param("code", ApiType::I32),
        |caller, args, _| {
            caller.host().std_env().exit_code = Some(args.i32(0)?);
            Ok(HostOk::Yield)
        },
    )?;

    reg.register(
        HostFn::new("std.time", "now_ms").doc("Milliseconds on a monotonic clock since the program started.").result("ms", ApiType::I64),
        |caller, _, res| {
            let ms = caller.host().std_env().start.elapsed().as_millis();
            res.set_i64(0, i64::try_from(ms).unwrap_or(i64::MAX))?;
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std.time", "unix_ms")
            .doc("Wall-clock milliseconds since 1970-01-01 UTC (0 if the clock is before that).")
            .result("ms", ApiType::I64),
        |_, _, res| {
            let ms = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis());
            res.set_i64(0, i64::try_from(ms).unwrap_or(i64::MAX))?;
            Ok(HostOk::Continue)
        },
    )?;

    let cap_read = fs_cap.clone();
    reg.register(
        HostFn::new("std.fs", "read_file")
            .doc(
                "Read the file `path` (relative to the host's root) into `buf`; returns the number \
                 of bytes copied (at most the buffer size, not the file size), -1 on an I/O error, \
                 -2 when denied (no root, invalid/escaping path, special file, or cap exceeded).",
            )
            .param("path", ApiType::Str)
            .param("buf", ApiType::Bytes)
            .result("len", ApiType::I64),
        move |caller, args, res| {
            let path_slice = args.str(0)?;
            let buf = args.bytes(1)?;
            if buf.ptr > i64::MAX.cast_unsigned() || buf.len > i64::MAX.cast_unsigned() {
                return Err(Trap::OutOfBounds);
            }
            let Some(cap) = cap_read.as_ref() else {
                res.set_i64(0, i64::from(DENIED))?;
                return Ok(HostOk::Continue);
            };
            let path = match read_bounded_str(caller, path_slice, MAX_PATH_BYTES)? {
                Ok(p) => p,
                Err(code) => {
                    res.set_i64(0, i64::from(code))?;
                    return Ok(HostOk::Continue);
                }
            };
            let (max_op, remaining) = {
                let env = caller.host().std_env();
                (u64::try_from(env.fs_limits.max_op_bytes).unwrap_or(u64::MAX), env.fs_remaining())
            };
            if buf.len > max_op || (buf.len > 0 && remaining == 0) {
                res.set_i64(0, i64::from(DENIED))?;
                return Ok(HostOk::Continue);
            }
            let want = buf.len.min(caller.memory().len());
            let probe = want.min(remaining.saturating_add(1));
            let want_usize = usize::try_from(probe).unwrap_or(usize::MAX);
            match cap.read_file(&path, want_usize) {
                Ok(data) => {
                    let n = u64::try_from(data.len()).unwrap_or(u64::MAX);
                    if n > remaining {
                        caller.charge(charge_bytes(n));
                        res.set_i64(0, i64::from(DENIED))?;
                        return Ok(HostOk::Continue);
                    }
                    caller.charge(charge_bytes(n));
                    caller.write_bytes(buf.ptr, &data)?;
                    caller.host().std_env().record_fs_bytes(n);
                    res.set_i64(0, length(&data))?;
                }
                Err(code) => res.set_i64(0, i64::from(code))?,
            }
            Ok(HostOk::Continue)
        },
    )?;

    let cap_write = fs_cap;
    reg.register(
        HostFn::new("std.fs", "write_file")
            .doc(
                "Create or replace the file `path` (relative to the host's root, parent directory \
                 must exist) with `data`; returns 0, -1 on an I/O error, -2 when denied (no root, \
                 invalid/escaping path, special file, or cap exceeded).",
            )
            .param("path", ApiType::Str)
            .param("data", ApiType::Bytes)
            .result("status", ApiType::I32),
        move |caller, args, res| {
            let path_slice = args.str(0)?;
            let data_slice = args.bytes(1)?;
            check_slice_bounds(caller, data_slice)?;
            let Some(cap) = cap_write.as_ref() else {
                res.set_i32(0, DENIED)?;
                return Ok(HostOk::Continue);
            };
            let path = match read_bounded_str(caller, path_slice, MAX_PATH_BYTES)? {
                Ok(p) => p,
                Err(code) => {
                    res.set_i32(0, code)?;
                    return Ok(HostOk::Continue);
                }
            };
            let (max_op, remaining) = {
                let env = caller.host().std_env();
                (u64::try_from(env.fs_limits.max_op_bytes).unwrap_or(u64::MAX), env.fs_remaining())
            };
            if data_slice.len > max_op || data_slice.len > remaining {
                res.set_i32(0, DENIED)?;
                return Ok(HostOk::Continue);
            }
            let data = caller.read_bytes(data_slice)?;
            let n = u64::try_from(data.len()).unwrap_or(u64::MAX);
            caller.charge(charge_bytes(n));
            let status = match cap.write_file(&path, &data) {
                Ok(()) => {
                    caller.host().std_env().record_fs_bytes(n);
                    0
                }
                Err(code) => code,
            };
            res.set_i32(0, status)?;
            Ok(HostOk::Continue)
        },
    )?;
    Ok(())
}

/// Registers the pure scalar `std.math` namespace (design §7.2) for standalone Buke programs.
pub fn register_math<E, H>(reg: &mut HostRegistry<E>) -> Result<(), efevm::api::RegistryError>
where
    H: Host + 'static,
    E: StdHostEnv<H> + 'static,
{
    reg.define_namespace("std.math", 1, "std", "Pure scalar math functions.")?;
    let f1 = |name: &str, doc: &str, f: fn(f64) -> f64, reg: &mut HostRegistry<E>| -> Result<(), efevm::api::RegistryError> {
        reg.register(HostFn::new("std.math", name).doc(doc).param("x", ApiType::F64).result("y", ApiType::F64), move |_, args, res| {
            res.set_f64(0, f(args.f64(0)?))?;
            Ok(HostOk::Continue)
        })
    };
    let f2 = |name: &str, doc: &str, f: fn(f64, f64) -> f64, reg: &mut HostRegistry<E>| -> Result<(), efevm::api::RegistryError> {
        reg.register(
            HostFn::new("std.math", name).doc(doc).param("a", ApiType::F64).param("b", ApiType::F64).result("y", ApiType::F64),
            move |_, args, res| {
                res.set_f64(0, f(args.f64(0)?, args.f64(1)?))?;
                Ok(HostOk::Continue)
            },
        )
    };
    f1("sqrt", "Square root of `x`.", f64::sqrt, reg)?;
    f1("sin", "Sine of `x` (radians).", f64::sin, reg)?;
    f1("cos", "Cosine of `x` (radians).", f64::cos, reg)?;
    f1("tan", "Tangent of `x` (radians).", f64::tan, reg)?;
    f1("asin", "Arcsine of `x` (radians).", f64::asin, reg)?;
    f1("acos", "Arccosine of `x` (radians).", f64::acos, reg)?;
    f1("atan", "Arctangent of `x` (radians).", f64::atan, reg)?;
    f2("atan2", "Four-quadrant arctangent of `a / b` (radians).", f64::atan2, reg)?;
    f1("floor", "Largest integer less than or equal to `x`.", f64::floor, reg)?;
    f1("ceil", "Smallest integer greater than or equal to `x`.", f64::ceil, reg)?;
    f1("round", "Nearest integer to `x` (halfway cases away from zero).", f64::round, reg)?;
    f1("trunc", "Integer part of `x` (truncated toward zero).", f64::trunc, reg)?;
    f2("pow", "`a` raised to the power `b`.", f64::powf, reg)?;
    f1("exp", "`e` raised to the power `x`.", f64::exp, reg)?;
    f1("log", "Natural logarithm of `x`.", f64::ln, reg)?;
    f1("log10", "Base-10 logarithm of `x`.", f64::log10, reg)?;
    reg.register(
        HostFn::new("std.math", "clamp")
            .doc("Clamp `x` to `[lo, hi]` (returns `x` when bounds are NaN or `lo > hi`).")
            .param("x", ApiType::F64)
            .param("lo", ApiType::F64)
            .param("hi", ApiType::F64)
            .result("y", ApiType::F64),
        |_, args, res| {
            let (x, lo, hi) = (args.f64(0)?, args.f64(1)?, args.f64(2)?);
            let y = if lo <= hi { x.max(lo).min(hi) } else { x };
            res.set_f64(0, y)?;
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(
        HostFn::new("std.math", "lerp")
            .doc("Linear interpolation `a + (b - a) * t`.")
            .param("a", ApiType::F64)
            .param("b", ApiType::F64)
            .param("t", ApiType::F64)
            .result("y", ApiType::F64),
        |_, args, res| {
            let (a, b, t) = (args.f64(0)?, args.f64(1)?, args.f64(2)?);
            res.set_f64(0, a + (b - a) * t)?;
            Ok(HostOk::Continue)
        },
    )?;
    reg.register(HostFn::new("std.math", "pi").doc("The constant pi.").result("y", ApiType::F64), |_, _, res| {
        res.set_f64(0, std::f64::consts::PI)?;
        Ok(HostOk::Continue)
    })?;
    reg.register(HostFn::new("std.math", "tau").doc("The constant tau (2 * pi).").result("y", ApiType::F64), |_, _, res| {
        res.set_f64(0, std::f64::consts::TAU)?;
        Ok(HostOk::Continue)
    })?;
    Ok(())
}
