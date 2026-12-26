use std::{fmt, io};

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ErrorKind {
    NotFound,
    AlreadyExists,
    PermissionDenied,
    InvalidPath,
    InvalidData,
    Unsupported,
    NotReady,
    WouldBlock,
    Busy,
    QuotaExceeded,
    TooLarge,
    TimedOut,
    Disconnected,
    Cancelled,
    Integrity,
    Io,
}

#[derive(Debug, Clone)]
pub struct Error {
    pub kind: ErrorKind,
    /// The platform call that failed, e.g. `"fs.write"`.
    pub operation: &'static str,
    pub message: String,
}

impl Error {
    pub fn new(kind: ErrorKind, operation: &'static str, message: impl Into<String>) -> Self {
        Self { kind, operation, message: message.into() }
    }

    /// Maps a `std::io::Error`, keeping its message.
    pub fn io(operation: &'static str, error: io::Error) -> Self {
        use io::ErrorKind as Io;
        let kind = match error.kind() {
            Io::NotFound => ErrorKind::NotFound,
            Io::AlreadyExists => ErrorKind::AlreadyExists,
            Io::PermissionDenied | Io::ReadOnlyFilesystem => ErrorKind::PermissionDenied,
            Io::NotADirectory | Io::IsADirectory | Io::DirectoryNotEmpty | Io::InvalidFilename => ErrorKind::InvalidPath,
            Io::InvalidData | Io::InvalidInput | Io::UnexpectedEof => ErrorKind::InvalidData,
            Io::Unsupported => ErrorKind::Unsupported,
            Io::WouldBlock => ErrorKind::WouldBlock,
            Io::ResourceBusy | Io::AddrInUse => ErrorKind::Busy,
            Io::StorageFull | Io::QuotaExceeded => ErrorKind::QuotaExceeded,
            Io::FileTooLarge => ErrorKind::TooLarge,
            Io::TimedOut => ErrorKind::TimedOut,
            Io::ConnectionReset | Io::ConnectionAborted | Io::ConnectionRefused | Io::NotConnected | Io::BrokenPipe => {
                ErrorKind::Disconnected
            }
            Io::Interrupted => ErrorKind::Cancelled,
            _ => ErrorKind::Io,
        };
        Self::new(kind, operation, error.to_string())
    }

    #[cfg(target_family = "wasm")]
    pub(crate) fn unsupported(operation: &'static str) -> Self {
        Self::new(ErrorKind::Unsupported, operation, "not available on this target")
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {:?}: {}", self.operation, self.kind, self.message)
    }
}

impl std::error::Error for Error {}
