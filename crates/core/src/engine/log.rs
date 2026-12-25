use std::sync::{Mutex, TryLockError};

use efeengine_platform::thread::pool;
use once_cell::sync::Lazy;
use serde::{Deserialize, Serialize};

static GLOBAL_LOGGER: Lazy<LoggerHandle> = Lazy::new(|| {
    let (tx, rx) = flume::unbounded();
    let sink = Sink { logger: Box::new(NewDefaultLogger()), commands: rx.clone() };
    LoggerHandle { sender: tx, pending: rx, inline: Mutex::new(Some(sink)) }
});

pub type LoggerHandle = LoggerSender;

/// Queues messages for the logger, which runs on a dedicated worker once there is a thread pool and
/// on the logging thread until then (and for good without one).
pub struct LoggerSender {
    sender: flume::Sender<LogCommand>,
    /// The other end of `sender`, to see what is still queued.
    pending: flume::Receiver<LogCommand>,
    /// `None` once the logger moved to its worker.
    inline: Mutex<Option<Sink>>,
}

struct Sink {
    logger: Box<dyn Logger>,
    commands: flume::Receiver<LogCommand>,
}

impl Sink {
    fn handle(&mut self, command: LogCommand) {
        match command {
            LogCommand::Info(msg) => self.logger.info(&msg),
            LogCommand::Warn(msg) => self.logger.warn(&msg),
            LogCommand::Error(msg) => self.logger.error(&msg),
            LogCommand::Alert(msg) => self.logger.alert(&msg),
            LogCommand::Log(msg) => self.logger.log(&msg),
            LogCommand::Change(new_logger) => self.logger = new_logger,
        }
    }

    fn drain(&mut self) {
        while let Ok(command) = self.commands.try_recv() {
            self.handle(command);
        }
    }

    fn run(mut self) {
        while let Ok(command) = self.commands.recv() {
            self.handle(command);
        }
    }
}

enum LogCommand {
    Info(String),
    Warn(String),
    Error(String),
    Alert(String),
    Log(LogMsg),
    Change(Box<dyn Logger>),
}

impl LoggerSender {
    fn send_command(&self, com: LogCommand) {
        let _ = self.sender.send(com);
        // Never waits for the lock: its holder (maybe this thread, if a logger logs) drains the
        // queue, and looks at it again after unlocking.
        while !self.pending.is_empty() {
            let mut inline = match self.inline.try_lock() {
                Ok(guard) => guard,
                Err(TryLockError::Poisoned(e)) => e.into_inner(),
                Err(TryLockError::WouldBlock) => return,
            };
            let Some(sink) = inline.as_mut() else { return };
            // A logger never creates the pool: an engine with `Threads::Single` has none.
            let Some(Ok(worker)) = pool::global().map(|p| p.dedicated()) else {
                sink.drain();
                continue;
            };
            let sink = inline.take().expect("checked above");
            // Dropping the handle only queues the stop behind this job.
            worker.spawn(move || sink.run());
        }
    }
    fn info(&self, log: &str) {
        self.send_command(LogCommand::Info(log.to_string()));
    }

    fn warn(&self, log: &str) {
        self.send_command(LogCommand::Warn(log.to_string()));
    }

    fn error(&self, log: &str) {
        self.send_command(LogCommand::Error(log.to_string()));
    }

    fn alert(&self, log: &str) {
        self.send_command(LogCommand::Alert(log.to_string()));
    }

    fn log(&self, log: &LogMsg) {
        self.send_command(LogCommand::Log(log.clone()));
    }

    fn change(&self, new_logger: Box<dyn Logger>) {
        self.send_command(LogCommand::Change(new_logger));
    }
}

pub fn global_info(msg: &str) {
    GLOBAL_LOGGER.info(msg);
}

pub fn global_warn(msg: &str) {
    GLOBAL_LOGGER.warn(msg);
}

pub fn global_alert(msg: &str) {
    GLOBAL_LOGGER.alert(msg);
}

pub fn global_error(msg: &str) {
    GLOBAL_LOGGER.error(msg);
}

// print if debug feature present
pub fn debug_info(msg: &str) {
    if cfg!(feature = "debug_log") {
        GLOBAL_LOGGER.info(msg);
    }
}

pub fn debug_warn(msg: &str) {
    if cfg!(feature = "debug_log") {
        GLOBAL_LOGGER.warn(msg);
    }
}

pub fn debug_alert(msg: &str) {
    if cfg!(feature = "debug_log") {
        GLOBAL_LOGGER.alert(msg);
    }
}

pub fn debug_error(msg: &str) {
    if cfg!(feature = "debug_log") {
        GLOBAL_LOGGER.error(msg);
    }
}
//

/// Sets the global logger
///
/// Once set, the logger processes messages asynchronously
pub fn set_global_logger(logger: Box<dyn Logger>) {
    GLOBAL_LOGGER.change(logger);
}

pub trait Logger: Send {
    fn logger_name(&self) -> &str;
    fn info(&mut self, log: &str);
    fn warn(&mut self, log: &str);
    fn error(&mut self, log: &str);
    fn alert(&mut self, log: &str);
    fn log(&mut self, log: &LogMsg);
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum LogMsg {
    Info(String),
    Warn(String),
    Alert(String),
    Error(String),
}

impl LogMsg {
    pub fn get_msg(&self) -> String {
        match self {
            LogMsg::Info(a) => format!("info:{a}"),
            LogMsg::Warn(a) => format!("warn:{a}"),
            LogMsg::Alert(a) => format!("alert:{a}"),
            LogMsg::Error(a) => format!("error:{a}"),
        }
    }

    pub fn get_inner(&self) -> String {
        match self {
            LogMsg::Info(a) => a.clone(),
            LogMsg::Warn(a) => a.clone(),
            LogMsg::Alert(a) => a.clone(),
            LogMsg::Error(a) => a.clone(),
        }
    }
}

impl From<&str> for LogMsg {
    fn from(value: &str) -> Self {
        Self::Info(value.to_string())
    }
}

impl From<String> for LogMsg {
    fn from(v: String) -> Self {
        Self::Info(v)
    }
}

/// Logger that forwards to the `log` crate macros. Touches no platform API
/// (no SDL), so it is what headless engines use.
pub struct LogCrateLogger;

impl Logger for LogCrateLogger {
    fn logger_name(&self) -> &str {
        "log crate logger"
    }
    fn info(&mut self, log: &str) {
        ::log::info!("{log}");
    }
    fn warn(&mut self, log: &str) {
        ::log::warn!("{log}");
    }
    fn error(&mut self, log: &str) {
        ::log::error!("{log}");
    }
    fn alert(&mut self, log: &str) {
        ::log::error!("{log}");
    }
    fn log(&mut self, log: &LogMsg) {
        match log {
            LogMsg::Info(m) => self.info(m),
            LogMsg::Warn(m) => self.warn(m),
            LogMsg::Alert(m) => self.alert(m),
            LogMsg::Error(m) => self.error(m),
        }
    }
}

#[allow(non_snake_case)]
pub fn NewDefaultLogger() -> impl Logger {
    #[cfg(target_family = "wasm")]
    let l = web::Log;
    #[cfg(all(feature = "client", not(target_family = "wasm"), not(target_os = "android")))]
    let l = sdl3::Log;
    #[cfg(all(not(target_family = "wasm"), any(not(feature = "client"), target_os = "android")))]
    let l = LogCrateLogger;
    l
}

#[cfg(target_family = "wasm")]
mod web {
    mod bindings {
        use wasm_bindgen::prelude::wasm_bindgen;
        #[wasm_bindgen]
        unsafe extern "C" {
            pub fn alert(s: &str);
        }
        #[wasm_bindgen(js_namespace = console)]
        unsafe extern "C" {
            pub fn log(s: &str);
            pub fn warn(s: &str);
            pub fn error(s: &str);
        }
    }

    pub struct Log;

    impl crate::log::Logger for Log {
        fn logger_name(&self) -> &str {
            "default web logger"
        }

        fn info(&mut self, logmsg: &str) {
            bindings::log(logmsg);
        }

        fn warn(&mut self, log: &str) {
            bindings::warn(log);
        }

        fn error(&mut self, log: &str) {
            bindings::error(log);
        }

        fn alert(&mut self, log: &str) {
            // Workers have no `alert`.
            if efeengine_platform::thread::is_main_thread() {
                bindings::alert(log);
            } else {
                bindings::error(log);
            }
        }

        fn log(&mut self, log: &super::LogMsg) {
            match log {
                super::LogMsg::Info(_) => self.info(&log.get_msg()),
                super::LogMsg::Warn(_) => self.warn(&log.get_msg()),
                super::LogMsg::Alert(_) => self.alert(&log.get_msg()),
                super::LogMsg::Error(_) => self.error(&log.get_msg()),
            }
        }
    }
}

#[cfg(all(feature = "client", not(target_family = "wasm"), not(target_os = "android")))]
mod sdl3 {
    use crate::log::Logger;
    use sdl3_sys::log::SDL_Log;
    use std::ffi::CString;

    pub struct Log;

    /// Send `text` to `SDL_Log` as data: its first argument is a printf format.
    pub(super) fn sdl_log(text: &str) {
        // A script or a mod can log a NUL, which a C string cannot hold.
        let msg = CString::new(text).unwrap_or_else(|_| CString::new(text.replace('\0', "\\0")).expect("every NUL was replaced"));
        // SAFETY: the format is `%s` and `msg` is its one argument, a NUL-terminated string that
        // lives across the call.
        unsafe {
            SDL_Log(c"%s".as_ptr(), msg.as_ptr());
        }
    }

    impl Logger for Log {
        fn logger_name(&self) -> &str {
            "default sdl logger"
        }

        fn info(&mut self, log: &str) {
            sdl_log(log);
        }

        fn warn(&mut self, log: &str) {
            sdl_log(log);
        }

        fn error(&mut self, log: &str) {
            sdl_log(log);
        }

        fn alert(&mut self, log: &str) {
            sdl_log(log);
        }

        fn log(&mut self, log: &super::LogMsg) {
            match log {
                super::LogMsg::Info(_) => self.info(&log.get_msg()),
                super::LogMsg::Warn(_) => self.warn(&log.get_msg()),
                super::LogMsg::Alert(_) => self.alert(&log.get_msg()),
                super::LogMsg::Error(_) => self.error(&log.get_msg()),
            }
        }
    }
}

#[cfg(all(feature = "client", not(target_family = "wasm"), not(target_os = "android")))]
mod tests {
    use sdl3_sys::log::{SDL_LOG_CATEGORY_APPLICATION, SDL_Log, SDL_LogCritical};
    use std::ffi::CString;

    #[test]
    fn sdl_print() {
        // No `sdl3::init` here: SDL logging needs none, and dropping the context calls
        // `SDL_Quit`, which frees SDL's global state under the renderer tests running beside this
        // one (failed texture creation, black pixels, segfaults).
        let msg = CString::new("Hello from SDL3 Log!").unwrap();
        // SAFETY: a format without conversions, then one whose `%d` gets an `int`.
        unsafe {
            SDL_Log(msg.as_ptr());

            let error_msg = CString::new("Critical error code: %d").unwrap();
            SDL_LogCritical(SDL_LOG_CATEGORY_APPLICATION.0, error_msg.as_ptr(), 404);
        }
    }

    #[test]
    fn log_text_is_neither_a_format_nor_cut_at_nul() {
        // As a format these would read missing arguments and write through `%n`.
        super::sdl3::sdl_log("100% done %s %s %s %n\0 after the NUL");
    }
}
