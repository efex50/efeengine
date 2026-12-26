//! Little-endian reader and writer over byte slices.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    /// Fewer bytes than the data says there are.
    Truncated,
    /// Bytes left over after the message.
    Trailing,
    BadMagic,
    UnsupportedVersion(u16),
    UnknownKind(u8),
    /// A count or length above its limit (the name says which).
    Limit(&'static str),
    /// A value that is not allowed (the name says which).
    Invalid(&'static str),
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Truncated => f.write_str("truncated message"),
            Self::Trailing => f.write_str("trailing bytes"),
            Self::BadMagic => f.write_str("not an efeengine packet"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported protocol version {v}"),
            Self::UnknownKind(k) => write!(f, "unknown message kind {k}"),
            Self::Limit(what) => write!(f, "limit exceeded: {what}"),
            Self::Invalid(what) => write!(f, "invalid value: {what}"),
        }
    }
}

impl std::error::Error for WireError {}

#[derive(Debug, Clone, Copy)]
pub struct Reader<'a> {
    buf: &'a [u8],
}

macro_rules! read_le {
    ($($name:ident: $t:ty),*) => {$(
        pub fn $name(&mut self) -> Result<$t, WireError> {
            Ok(<$t>::from_le_bytes(self.array()?))
        }
    )*};
}

impl<'a> Reader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len()
    }

    pub fn bytes(&mut self, n: usize) -> Result<&'a [u8], WireError> {
        let (head, tail) = self.buf.split_at_checked(n).ok_or(WireError::Truncated)?;
        self.buf = tail;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let mut a = [0; N];
        a.copy_from_slice(self.bytes(N)?);
        Ok(a)
    }

    read_le!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64);

    /// A finite `f32`; NaN and infinities are rejected.
    pub fn f32(&mut self) -> Result<f32, WireError> {
        let v = f32::from_le_bytes(self.array()?);
        if v.is_finite() { Ok(v) } else { Err(WireError::Invalid("non-finite float")) }
    }

    /// A finite `f64`.
    pub fn f64(&mut self) -> Result<f64, WireError> {
        let v = f64::from_le_bytes(self.array()?);
        if v.is_finite() { Ok(v) } else { Err(WireError::Invalid("non-finite float")) }
    }

    pub fn bool(&mut self) -> Result<bool, WireError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(WireError::Invalid("bool")),
        }
    }

    /// An element count: at most `max`, and the remaining bytes must be able to hold that many
    /// elements of `min_size` bytes, so it is safe to allocate for.
    pub fn count(&mut self, max: usize, min_size: usize, what: &'static str) -> Result<usize, WireError> {
        let n = self.u16()? as usize;
        if n > max {
            return Err(WireError::Limit(what));
        }
        if n.saturating_mul(min_size) > self.buf.len() {
            return Err(WireError::Truncated);
        }
        Ok(n)
    }

    /// A `u16`-length-prefixed byte string of at most `max` bytes.
    pub fn blob(&mut self, max: usize, what: &'static str) -> Result<&'a [u8], WireError> {
        let n = self.u16()? as usize;
        if n > max {
            return Err(WireError::Limit(what));
        }
        self.bytes(n)
    }

    pub fn str(&mut self, max: usize, what: &'static str) -> Result<&'a str, WireError> {
        std::str::from_utf8(self.blob(max, what)?).map_err(|_| WireError::Invalid(what))
    }

    pub fn finish(self) -> Result<(), WireError> {
        if self.buf.is_empty() { Ok(()) } else { Err(WireError::Trailing) }
    }
}

#[derive(Debug, Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

macro_rules! write_le {
    ($($name:ident: $t:ty),*) => {$(
        pub fn $name(&mut self, v: $t) {
            self.buf.extend_from_slice(&v.to_le_bytes());
        }
    )*};
}

impl Writer {
    pub fn new() -> Self {
        Self::default()
    }

    write_le!(u8: u8, i8: i8, u16: u16, i16: i16, u32: u32, i32: i32, u64: u64, i64: i64, f32: f32, f64: f64);

    pub fn bool(&mut self, v: bool) {
        self.u8(u8::from(v));
    }

    pub fn bytes(&mut self, v: &[u8]) {
        self.buf.extend_from_slice(v);
    }

    /// Element count. Encoding more than `u16::MAX` elements is a caller bug that the limits
    /// prevent; it saturates and the peer rejects the message.
    pub fn count(&mut self, n: usize) {
        self.u16(u16::try_from(n).unwrap_or(u16::MAX));
    }

    pub fn blob(&mut self, v: &[u8]) {
        self.count(v.len());
        self.bytes(v);
    }
}
