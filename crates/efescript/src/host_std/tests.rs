use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use efevm::{Exit, FiberId, FuncType, FunctionBuilder, Instance, Limits, ModuleBuilder, Trap, ValType};

use super::*;
use crate::prelude::CaptureHost;

fn reg() -> HostRegistry<StdEnv<CaptureHost>> {
    std_registry(&StdOptions::default())
}

fn import(mb: &mut ModuleBuilder, ns: &str, name: &str) -> u32 {
    let f = reg().function(ns, name).expect("registered").func_type();
    mb.import(ns, name, f)
}

fn import_std(mb: &mut ModuleBuilder, name: &str) -> u32 {
    import(mb, "std", name)
}

fn run_main_with(
    opts: &StdOptions,
    data: &[(u64, &[u8])],
    nregs: u16,
    results: &[ValType],
    body: impl FnOnce(&mut ModuleBuilder, &mut FunctionBuilder),
    env: &mut StdEnv<CaptureHost>,
) -> (Exit, Instance<StdEnv<CaptureHost>>, FiberId) {
    let mut mb = ModuleBuilder::new();
    let mut fb = FunctionBuilder::new(nregs);
    body(&mut mb, &mut fb);
    let f = mb.add_func(FuncType::new([], results.iter().copied()), fb);
    mb.export_func("main", f);
    mb.memory(1, None);
    for (offset, bytes) in data {
        mb.data(*offset, bytes);
    }
    let module = mb.finish().unwrap();
    let imports = std_registry::<CaptureHost>(opts).imports();
    let mut inst = Instance::new(&module, &imports, Limits::default()).unwrap();
    let fiber = inst.spawn("main", &[]).unwrap();
    let exit = inst.resume(fiber, env, 1000);
    (exit, inst, fiber)
}

fn run_main(
    data: Option<(u64, &[u8])>,
    nregs: u16,
    results: &[ValType],
    body: impl FnOnce(&mut ModuleBuilder, &mut FunctionBuilder),
    env: &mut StdEnv<CaptureHost>,
) -> (Exit, Instance<StdEnv<CaptureHost>>, FiberId) {
    let data: Vec<(u64, &[u8])> = data.into_iter().collect();
    run_main_with(&StdOptions::default(), &data, nregs, results, body, env)
}

#[test]
fn test_println() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        Some((1024, b"hi")),
        2,
        &[],
        |mb, fb| {
            let p = import_std(mb, "println");
            fb.const_i64(0, 1024);
            fb.const_i64(1, 2);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(env.host.out, b"hi\n");
}

#[test]
fn test_print_i64() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        None,
        1,
        &[],
        |mb, fb| {
            let p = import_std(mb, "print_i64");
            fb.const_i64(0, -42);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(env.host.out, b"-42");
}

#[test]
fn test_print_char() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        None,
        1,
        &[],
        |mb, fb| {
            let p = import_std(mb, "print_char");
            fb.const_i32(0, 0xE9);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(env.host.out, "é".as_bytes());

    let mut env2 = StdEnv::new(CaptureHost::new());
    let (exit2, _, _) = run_main(
        None,
        1,
        &[],
        |mb, fb| {
            let p = import_std(mb, "print_char");
            fb.const_i32(0, 0xD800);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env2,
    );
    assert_eq!(exit2, Exit::Trap(Trap::Host("std.print_char: invalid character".into())));
}

#[test]
fn test_read_line() {
    let read = |input: &str, cap: i64, calls: usize| -> Vec<(u64, Vec<u8>)> {
        let mut mb = ModuleBuilder::new();
        let rl = import_std(&mut mb, "read_line");
        let mut fb = FunctionBuilder::new(2);
        fb.const_i64(0, 1024);
        fb.const_i64(1, cap);
        fb.call(rl, 0);
        fb.ret(0);
        let f = mb.add_func(FuncType::new([], [ValType::I64]), fb);
        mb.export_func("main", f);
        mb.memory(1, None);
        let module = mb.finish().unwrap();
        let mut env = StdEnv::with_input(CaptureHost::new(), input);
        let mut inst = Instance::new(&module, &reg().imports(), Limits::default()).unwrap();
        let mut out = Vec::new();
        for _ in 0..calls {
            let fib = inst.spawn("main", &[]).unwrap();
            assert_eq!(inst.resume(fib, &mut env, 1000), Exit::Done);
            let n = inst.results(fib).unwrap()[0];
            let mut buf = vec![0u8; (n as i64).max(0) as usize];
            inst.memory().read(1024, &mut buf).unwrap();
            out.push((n, buf));
        }
        out
    };
    let r = read("abc\r\nxyz", 16, 3);
    assert_eq!(r[0], (3, b"abc".to_vec()));
    assert_eq!(r[1], (3, b"xyz".to_vec()));
    assert_eq!(r[2].0, (-1i64) as u64);
    assert_eq!(read("hello\n", 2, 1)[0], (2, b"he".to_vec()));
}

#[test]
fn test_play_sound() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, inst, fib) = run_main(
        Some((1024, b"test.wav")),
        2,
        &[ValType::I32],
        |mb, fb| {
            let ps = import_std(mb, "play_sound");
            fb.const_i64(0, 1024);
            fb.const_i64(1, 8);
            fb.call(ps, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(inst.results(fib).unwrap(), &[0]);
    assert_eq!(env.host.sounds, vec!["test.wav".to_string()]);
}

#[test]
fn test_exit() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        None,
        1,
        &[],
        |mb, fb| {
            let ex = import_std(mb, "exit");
            fb.const_i32(0, 42);
            fb.call(ex, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Yield);
    assert_eq!(env.exit_code(), Some(42));
}

#[test]
fn test_print_out_of_bounds() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        None,
        2,
        &[],
        |mb, fb| {
            let p = import_std(mb, "print");
            fb.const_i64(0, 65530);
            fb.const_i64(1, 10);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Trap(Trap::OutOfBounds));
}

#[test]
fn test_read_line_out_of_bounds_traps() {
    for (ptr, len) in [(1024i64, -1i64), (-1, 16), (65530, 10)] {
        let mut env = StdEnv::with_input(CaptureHost::new(), "abc\n");
        let (exit, _, _) = run_main(
            None,
            2,
            &[],
            |mb, fb| {
                let rl = import_std(mb, "read_line");
                fb.const_i64(0, ptr);
                fb.const_i64(1, len);
                fb.call(rl, 0);
                fb.ret(0);
            },
            &mut env,
        );
        assert_eq!(exit, Exit::Trap(Trap::OutOfBounds), "ptr {ptr} len {len}");
    }
}

#[test]
fn test_print_f64_and_print() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, _, _) = run_main(
        Some((1024, b"ok")),
        2,
        &[],
        |mb, fb| {
            let pf = import_std(mb, "print_f64");
            let p = import_std(mb, "print");
            fb.const_f64(0, 3.5);
            fb.call(pf, 0);
            fb.const_i64(0, 1024);
            fb.const_i64(1, 2);
            fb.call(p, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(env.host.out, b"3.5ok");

    let env_stdin = StdEnv::with_stdin(CaptureHost::new());
    assert_eq!(env_stdin.exit_code(), None);
}

#[test]
fn registry_shape() {
    let r = reg();
    let ns: Vec<_> = r.namespaces().map(|n| (n.name.clone(), n.version, n.owner.clone())).collect();
    assert_eq!(
        ns,
        vec![
            ("std".to_string(), 1, "std".to_string()),
            ("std.fs".to_string(), 1, "std".to_string()),
            ("std.time".to_string(), 1, "std".to_string())
        ]
    );
    assert_eq!(r.index().game, "std");
    assert_eq!(r.function("std", "read_line").unwrap().signature_text(), "(buf: bytes) -> (len: i64)");
    assert_eq!(r.function("std", "println").unwrap().func_type().params, [ValType::I64, ValType::I64]);
}

#[test]
fn time_functions() {
    let mut env = StdEnv::new(CaptureHost::new());
    let (exit, inst, fib) = run_main(
        None,
        2,
        &[ValType::I64, ValType::I64],
        |mb, fb| {
            let now = import(mb, "std.time", "now_ms");
            let unix = import(mb, "std.time", "unix_ms");
            fb.call(now, 0);
            fb.call(unix, 1);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    let r = inst.results(fib).unwrap();
    assert!((0..5000).contains(&(r[0] as i64)), "now_ms {}", r[0] as i64);
    assert!(r[1] as i64 > 1_577_836_800_000, "unix_ms {}", r[1] as i64);
}

struct TempDir(PathBuf);

impl TempDir {
    fn new(tag: &str) -> TempDir {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("efescript-fs-{tag}-{}-{}-{nanos}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&dir).unwrap();
        TempDir(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn opts(root: &Path) -> StdOptions {
    StdOptions { fs_root: Some(root.to_path_buf()) }
}

fn fs_write_env(o: &StdOptions, path: &str, data: &[u8], env: &mut StdEnv<CaptureHost>) -> i32 {
    let (exit, inst, fib) = run_main_with(
        o,
        &[(1024, path.as_bytes()), (4096, data)],
        4,
        &[ValType::I32],
        |mb, fb| {
            let w = import(mb, "std.fs", "write_file");
            fb.const_i64(0, 1024);
            fb.const_i64(1, path.len() as i64);
            fb.const_i64(2, 4096);
            fb.const_i64(3, data.len() as i64);
            fb.call(w, 0);
            fb.ret(0);
        },
        env,
    );
    assert_eq!(exit, Exit::Done);
    inst.results(fib).unwrap()[0] as u32 as i32
}

fn fs_write(o: &StdOptions, path: &str, data: &[u8]) -> i32 {
    let mut env = StdEnv::new(CaptureHost::new());
    fs_write_env(o, path, data, &mut env)
}

fn fs_read_env(o: &StdOptions, path: &str, cap: i64, env: &mut StdEnv<CaptureHost>) -> (i64, Vec<u8>) {
    let (exit, inst, fib) = run_main_with(
        o,
        &[(1024, path.as_bytes())],
        4,
        &[ValType::I64],
        |mb, fb| {
            let r = import(mb, "std.fs", "read_file");
            fb.const_i64(0, 1024);
            fb.const_i64(1, path.len() as i64);
            fb.const_i64(2, 4096);
            fb.const_i64(3, cap);
            fb.call(r, 0);
            fb.ret(0);
        },
        env,
    );
    assert_eq!(exit, Exit::Done);
    let n = inst.results(fib).unwrap()[0] as i64;
    let mut buf = vec![0u8; n.max(0) as usize];
    inst.memory().read(4096, &mut buf).unwrap();
    (n, buf)
}

fn fs_read(o: &StdOptions, path: &str, cap: i64) -> (i64, Vec<u8>) {
    let mut env = StdEnv::new(CaptureHost::new());
    fs_read_env(o, path, cap, &mut env)
}

#[test]
fn fs_denied_without_root() {
    let none = StdOptions::default();
    assert_eq!(fs_write(&none, "a.txt", b"x"), -2);
    assert_eq!(fs_read(&none, "a.txt", 16).0, -2);
}

#[test]
fn fs_write_read_roundtrip() {
    let d = TempDir::new("rt");
    let o = opts(&d.0);
    assert_eq!(fs_write(&o, "a.txt", b"hello"), 0);
    assert_eq!(std::fs::read(d.0.join("a.txt")).unwrap(), b"hello");
    assert_eq!(fs_read(&o, "a.txt", 16), (5, b"hello".to_vec()));
    assert_eq!(fs_read(&o, "a.txt", 3), (3, b"hel".to_vec()));
    assert_eq!(fs_write(&o, "./a.txt", b"yo"), 0);
    assert_eq!(fs_read(&o, "a.txt", 16), (2, b"yo".to_vec()));
    std::fs::create_dir(d.0.join("sub")).unwrap();
    assert_eq!(fs_write(&o, "sub/b.bin", &[0, 1, 2]), 0);
    assert_eq!(fs_read(&o, "sub/b.bin", 16), (3, vec![0, 1, 2]));
    assert_eq!(fs_write(&o, "empty", b""), 0);
    assert_eq!(fs_read(&o, "empty", 16), (0, vec![]));
}

#[test]
fn fs_io_errors_are_minus_one() {
    let d = TempDir::new("io");
    let o = opts(&d.0);
    assert_eq!(fs_read(&o, "missing.txt", 16).0, -1);
    assert_eq!(fs_write(&o, "no_such_dir/a.txt", b"x"), -1);
    std::fs::create_dir(d.0.join("dir")).unwrap();
    assert_eq!(fs_read(&o, "dir", 16).0, -1);
    assert_eq!(fs_write(&o, "dir", b"x"), -1);
    let gone = StdOptions { fs_root: Some(d.0.join("gone")) };
    assert_eq!(fs_read(&gone, "a", 16).0, -1);
}

#[test]
fn read_file_buffer_out_of_bounds_traps() {
    let d = TempDir::new("bounds");
    std::fs::write(d.0.join("a.txt"), b"hello").unwrap();
    let o = opts(&d.0);
    for (ptr, len) in [(4096i64, -1i64), (-1, 16)] {
        let mut env = StdEnv::new(CaptureHost::new());
        let (exit, _, _) = run_main_with(
            &o,
            &[(1024, b"a.txt")],
            4,
            &[ValType::I64],
            |mb, fb| {
                let r = import(mb, "std.fs", "read_file");
                fb.const_i64(0, 1024);
                fb.const_i64(1, 5);
                fb.const_i64(2, ptr);
                fb.const_i64(3, len);
                fb.call(r, 0);
                fb.ret(0);
            },
            &mut env,
        );
        assert_eq!(exit, Exit::Trap(Trap::OutOfBounds), "ptr {ptr} len {len}");
    }
}

#[test]
fn fs_escape_attempts_are_denied() {
    let d = TempDir::new("esc");
    let root = d.0.join("root");
    std::fs::create_dir(&root).unwrap();
    std::fs::write(d.0.join("secret.txt"), b"secret").unwrap();
    let o = opts(&root);
    for p in ["../secret.txt", "../x", "a/../../secret.txt", "sub/../b", "..", "/etc/passwd", "", "/", ".", "./", "a/", "a\\b", "a\0b"] {
        assert_eq!(fs_read(&o, p, 16).0, -2, "read {p:?}");
        assert_eq!(fs_write(&o, p, b"x"), -2, "write {p:?}");
    }
    assert!(!d.0.join("x").exists());
    assert_eq!(std::fs::read(d.0.join("secret.txt")).unwrap(), b"secret");
    let abs = d.0.join("secret.txt");
    assert_eq!(fs_read(&o, abs.to_str().unwrap(), 16).0, -2);
    assert_eq!(fs_write(&o, abs.to_str().unwrap(), b"x"), -2);
}

#[cfg(unix)]
#[test]
fn fs_symlinks_out_of_the_root_are_denied() {
    use std::os::unix::fs::symlink;
    let d = TempDir::new("sym");
    let root = d.0.join("root");
    let outside = d.0.join("outside");
    std::fs::create_dir(&root).unwrap();
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), b"secret").unwrap();
    symlink(&outside, root.join("link")).unwrap();
    symlink(outside.join("secret.txt"), root.join("file_link")).unwrap();
    symlink(outside.join("new.txt"), root.join("dangling")).unwrap();
    symlink("../outside/secret.txt", root.join("rel_esc")).unwrap();
    let o = opts(&root);
    assert_eq!(fs_read(&o, "link/secret.txt", 16).0, -2);
    assert_eq!(fs_read(&o, "file_link", 16).0, -2);
    assert_eq!(fs_read(&o, "rel_esc", 16).0, -2);
    assert_eq!(fs_write(&o, "link/new.txt", b"x"), -2);
    assert_eq!(fs_write(&o, "file_link", b"x"), -2);
    assert_eq!(fs_write(&o, "dangling", b"x"), -2);
    assert_eq!(fs_write(&o, "rel_esc", b"x"), -2);
    assert_eq!(std::fs::read(outside.join("secret.txt")).unwrap(), b"secret");
    assert!(!outside.join("new.txt").exists());
    // A relative link that stays inside the root works; an absolute one always leaves it.
    std::fs::write(root.join("real.txt"), b"in").unwrap();
    symlink(root.join("real.txt"), root.join("inner")).unwrap();
    symlink("real.txt", root.join("inner_rel")).unwrap();
    assert_eq!(fs_read(&o, "inner", 16).0, -2);
    assert_eq!(fs_read(&o, "inner_rel", 16), (2, b"in".to_vec()));
}

#[test]
fn fs_caps_enforced() {
    let d = TempDir::new("caps");
    let o = opts(&d.0);
    let mut env = StdEnv::new(CaptureHost::new()).with_fs_limits(FsLimits { max_op_bytes: 4, max_total_bytes: 6 });
    assert_eq!(fs_write_env(&o, "a.txt", b"12345", &mut env), -2);
    assert_eq!(fs_write_env(&o, "a.txt", b"1234", &mut env), 0);
    assert_eq!(fs_read_env(&o, "a.txt", 5, &mut env).0, -2);
    // Remaining cumulative budget is 2 bytes: reading 2 bytes fits, reading 4 bytes exceeds 6.
    assert_eq!(fs_read_env(&o, "a.txt", 4, &mut env).0, -2);
    assert_eq!(fs_read_env(&o, "a.txt", 2, &mut env), (2, b"12".to_vec()));
    assert_eq!(fs_write_env(&o, "b.txt", b"x", &mut env), -2);
    assert_eq!(fs_read_env(&o, "a.txt", 1, &mut env).0, -2);
}

#[test]
fn output_cap_blocks_oversized_print() {
    let mut env = StdEnv::new(CaptureHost::new()).with_output_cap(5);
    let (exit, _, _) = run_main(
        Some((1024, b"hello")),
        2,
        &[],
        |mb, fb| {
            let p = import_std(mb, "print");
            let pl = import_std(mb, "println");
            fb.const_i64(0, 1024);
            fb.const_i64(1, 5);
            fb.call(p, 0);
            fb.const_i64(0, 1024);
            fb.const_i64(1, 1);
            fb.call(pl, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert!(env.is_output_truncated());
    assert_eq!(env.host.out, b"hello[output truncated]\n");
}

#[test]
fn math_functions_work() {
    let mut reg = HostRegistry::new();
    register_std(&mut reg, &StdOptions::default()).unwrap();
    register_math(&mut reg).unwrap();
    let imports = reg.imports();
    let mut mb = ModuleBuilder::new();
    let f_sqrt = reg.function("std.math", "sqrt").unwrap().func_type();
    let f_clamp = reg.function("std.math", "clamp").unwrap().func_type();
    let f_pi = reg.function("std.math", "pi").unwrap().func_type();
    let i_sqrt = mb.import("std.math", "sqrt", f_sqrt);
    let i_clamp = mb.import("std.math", "clamp", f_clamp);
    let i_pi = mb.import("std.math", "pi", f_pi);
    let mut fb = FunctionBuilder::new(4);
    fb.const_f64(0, 9.0);
    fb.call(i_sqrt, 0);
    fb.const_f64(1, 5.0);
    fb.const_f64(2, 0.0);
    fb.const_f64(3, 3.0);
    fb.call(i_clamp, 1);
    fb.call(i_pi, 2);
    fb.ret(0);
    let f = mb.add_func(FuncType::new([], [ValType::F64, ValType::F64, ValType::F64]), fb);
    mb.export_func("main", f);
    let module = mb.finish().unwrap();
    let mut env = StdEnv::new(CaptureHost::new());
    let mut inst = Instance::new(&module, &imports, Limits::default()).unwrap();
    let fib = inst.spawn("main", &[]).unwrap();
    assert_eq!(inst.resume(fib, &mut env, 1000), Exit::Done);
    let r = inst.results(fib).unwrap();
    assert_eq!(f64::from_bits(r[0]), 3.0);
    assert_eq!(f64::from_bits(r[1]), 3.0);
    assert!((f64::from_bits(r[2]) - std::f64::consts::PI).abs() < 1e-12);
}

#[test]
fn read_line_caps_long_unterminated_line() {
    let long = vec![b'x'; MAX_STDIN_LINE + 4096];
    let mut env = StdEnv::with_input(CaptureHost::new(), long);
    let (exit, inst, fib) = run_main(
        None,
        2,
        &[ValType::I64],
        |mb, fb| {
            let rl = import_std(mb, "read_line");
            fb.const_i64(0, 1024);
            fb.const_i64(1, 8);
            fb.call(rl, 0);
            fb.ret(0);
        },
        &mut env,
    );
    assert_eq!(exit, Exit::Done);
    assert_eq!(inst.results(fib).unwrap(), &[8]);
    let mut buf = [0u8; 8];
    inst.memory().read(1024, &mut buf).unwrap();
    assert_eq!(&buf, b"xxxxxxxx");
}
