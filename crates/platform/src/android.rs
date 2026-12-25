//! Android process state, logcat bridge and panic hook.
//!
//! [`init`] is called once from `SDL_main` before the engine starts. It records the game thread
//! as main, stores the app's APK and data/cache directories, installs a `log` backend targeting
//! logcat (tag `"efeengine"`), and installs a panic hook that writes to logcat directly.

use std::{
    cell::Cell,
    ffi::{CString, c_char, c_int},
    path::{Path, PathBuf},
    sync::OnceLock,
};

use log::{Level, LevelFilter, Log, Metadata, Record};

use crate::{Error, ErrorKind, Result};

const LOG_TAG: &std::ffi::CStr = c"efeengine";
// Logcat truncates entries near 4076 bytes (including header/tag).
const MAX_LOG_BYTES: usize = 3800;

const ANDROID_LOG_VERBOSE: c_int = 2;
const ANDROID_LOG_DEBUG: c_int = 3;
const ANDROID_LOG_INFO: c_int = 4;
const ANDROID_LOG_WARN: c_int = 5;
const ANDROID_LOG_ERROR: c_int = 6;
const ANDROID_LOG_FATAL: c_int = 7;

#[link(name = "log")]
unsafe extern "C" {
    fn __android_log_write(prio: c_int, tag: *const c_char, text: *const c_char) -> c_int;
}

struct Paths {
    apk: PathBuf,
    files_dir: PathBuf,
    cache_dir: PathBuf,
}

static PATHS: OnceLock<Paths> = OnceLock::new();
static LOGGER: OnceLock<AndroidLogger> = OnceLock::new();

thread_local! {
    // SDL runs `SDL_main` on its own thread whose OS name is not "main".
    #[allow(clippy::missing_const_for_thread_local)]
    static IS_MAIN: Cell<bool> = const { Cell::new(false) };
}

/// Initialize Android host integration. Call once on SDL's game thread before starting the engine.
pub fn init(apk: PathBuf, files_dir: PathBuf, cache_dir: PathBuf) {
    IS_MAIN.with(|flag| flag.set(true));
    let _ = PATHS.set(Paths { apk, files_dir, cache_dir });

    let spec = std::env::var("RUST_LOG").ok();
    let filter = LogFilter::parse(spec.as_deref());
    let max = filter.max_level();
    let logger = LOGGER.get_or_init(|| AndroidLogger { filter });
    if log::set_logger(logger).is_ok() {
        log::set_max_level(max);
    }

    std::panic::set_hook(Box::new(|info| {
        log_write(ANDROID_LOG_FATAL, &format!("PANIC: {info}"));
    }));
}

/// Path of the installed APK passed by `MainActivity`.
pub fn apk_path() -> Option<&'static Path> {
    PATHS.get().map(|p| p.apk.as_path())
}

/// App-private persistent files directory (`Context.getFilesDir()`).
pub fn data_root() -> Option<&'static Path> {
    PATHS.get().map(|p| p.files_dir.as_path())
}

/// App-private cache directory (`Context.getCacheDir()`).
pub fn cache_root() -> Option<&'static Path> {
    PATHS.get().map(|p| p.cache_dir.as_path())
}

/// `true` on the thread that called [`init`] (or a thread named `"main"`).
pub fn is_main_thread() -> bool {
    IS_MAIN.with(Cell::get) || std::thread::current().name() == Some("main")
}

/// Set a process environment variable during startup, before any Rust threads are spawned.
///
/// # Safety
/// Must be called before other threads concurrently read or mutate the process environment.
pub unsafe fn set_env_var(key: &str, value: &str) -> Result<()> {
    if key.is_empty() || key.contains('=') || key.contains('\0') || value.contains('\0') {
        return Err(Error::new(ErrorKind::InvalidData, "android.set_env_var", format!("invalid env entry {key:?}")));
    }
    // SAFETY: upheld by caller (called synchronously in `SDL_main` before spawning Rust threads).
    unsafe { std::env::set_var(key, value) };
    Ok(())
}

/// Write a warning directly to logcat, bypassing `log` filtering.
pub fn log_warn(message: &str) {
    log_write(ANDROID_LOG_WARN, message);
}

/// Write an error directly to logcat, bypassing `log` filtering.
pub fn log_error(message: &str) {
    log_write(ANDROID_LOG_ERROR, message);
}

fn log_write(prio: c_int, text: &str) {
    let clean = if text.contains('\0') { std::borrow::Cow::Owned(text.replace('\0', "\\0")) } else { std::borrow::Cow::Borrowed(text) };
    let mut rest = clean.as_ref();
    if rest.is_empty() {
        // SAFETY: `LOG_TAG` and the empty literal are valid NUL-terminated C strings.
        unsafe { __android_log_write(prio, LOG_TAG.as_ptr(), c"".as_ptr()) };
        return;
    }
    while !rest.is_empty() {
        let split = next_chunk_end(rest, MAX_LOG_BYTES);
        let (chunk, tail) = rest.split_at(split);
        if let Ok(c) = CString::new(chunk) {
            // SAFETY: `LOG_TAG` and `c` are valid NUL-terminated C strings for the call.
            unsafe { __android_log_write(prio, LOG_TAG.as_ptr(), c.as_ptr()) };
        }
        rest = tail.strip_prefix('\n').unwrap_or(tail);
    }
}

fn next_chunk_end(text: &str, max_bytes: usize) -> usize {
    if text.len() <= max_bytes {
        return text.len();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    if let Some(nl) = text[..end].rfind('\n')
        && nl > 0
    {
        return nl;
    }
    if end == 0 { text.chars().next().map_or(0, char::len_utf8) } else { end }
}

struct LogFilter {
    default: LevelFilter,
    directives: Vec<(String, LevelFilter)>,
}

impl LogFilter {
    fn parse(spec: Option<&str>) -> Self {
        let Some(spec) = spec.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self { default: LevelFilter::Warn, directives: vec![("efeengine".to_owned(), LevelFilter::Info)] };
        };
        let mut default = LevelFilter::Warn;
        let mut directives = Vec::new();
        for raw in spec.split(',') {
            let part = raw.trim();
            if part.is_empty() {
                continue;
            }
            if let Some((target, level)) = part.split_once('=') {
                if let Some(filter) = parse_level(level.trim()) {
                    directives.push((target.trim().to_owned(), filter));
                }
            } else if let Some(filter) = parse_level(part) {
                default = filter;
            } else {
                directives.push((part.to_owned(), LevelFilter::Trace));
            }
        }
        // Longest prefix wins regardless of order.
        directives.sort_by_key(|(target, _)| std::cmp::Reverse(target.len()));
        Self { default, directives }
    }

    fn enabled(&self, target: &str, level: Level) -> bool {
        let limit = self.directives.iter().find(|(prefix, _)| target.starts_with(prefix.as_str())).map_or(self.default, |(_, l)| *l);
        level <= limit
    }

    fn max_level(&self) -> LevelFilter {
        self.directives.iter().map(|(_, l)| *l).fold(self.default, Ord::max)
    }
}

fn parse_level(s: &str) -> Option<LevelFilter> {
    match s.to_ascii_lowercase().as_str() {
        "off" => Some(LevelFilter::Off),
        "error" => Some(LevelFilter::Error),
        "warn" => Some(LevelFilter::Warn),
        "info" => Some(LevelFilter::Info),
        "debug" => Some(LevelFilter::Debug),
        "trace" => Some(LevelFilter::Trace),
        _ => None,
    }
}

struct AndroidLogger {
    filter: LogFilter,
}

impl Log for AndroidLogger {
    fn enabled(&self, metadata: &Metadata<'_>) -> bool {
        self.filter.enabled(metadata.target(), metadata.level())
    }

    fn log(&self, record: &Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        let prio = match record.level() {
            Level::Error => ANDROID_LOG_ERROR,
            Level::Warn => ANDROID_LOG_WARN,
            Level::Info => ANDROID_LOG_INFO,
            Level::Debug => ANDROID_LOG_DEBUG,
            Level::Trace => ANDROID_LOG_VERBOSE,
        };
        let line = format!("{}: {}", record.target(), record.args());
        log_write(prio, &line);
    }

    fn flush(&self) {}
}
