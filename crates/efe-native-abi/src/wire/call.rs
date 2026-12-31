//! Bounded little-endian binary wire encoding for call input and output frames.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use super::codec::{Reader, WireError, Writer, malformed, too_large};
use crate::{CALL_INPUT_HEADER_SIZE, CALL_OUTPUT_HEADER_SIZE, MAX_CALL_INPUT_BYTES, MAX_CALL_OUTPUT_BYTES, MAX_PARAMS};

/// One typed value inside an encoded call input or output frame.
#[derive(Clone, Debug, PartialEq)]
pub enum CallValue {
    I32(i32),
    I64(i64),
    F32(f32),
    F64(f64),
    Bool(bool),
    Entity(u64),
    Str(String),
    Bytes(Vec<u8>),
    Struct { layout_hash: u64, bytes: Vec<u8> },
}

impl CallValue {
    /// Numeric wire tag matching [`ApiType::tag`].
    pub const fn tag(&self) -> u8 {
        match self {
            CallValue::I32(_) => 0,
            CallValue::I64(_) => 1,
            CallValue::F32(_) => 2,
            CallValue::F64(_) => 3,
            CallValue::Bool(_) => 4,
            CallValue::Entity(_) => 5,
            CallValue::Str(_) => 6,
            CallValue::Bytes(_) => 7,
            CallValue::Struct { .. } => 8,
        }
    }

    /// `true` if this value is a scalar permitted as a return value.
    pub const fn is_scalar(&self) -> bool {
        matches!(
            self,
            CallValue::I32(_) | CallValue::I64(_) | CallValue::F32(_) | CallValue::F64(_) | CallValue::Bool(_) | CallValue::Entity(_)
        )
    }
}

/// Decoded call input frame.
#[derive(Clone, Debug, PartialEq)]
pub struct CallInput {
    pub args: Vec<CallValue>,
}

/// One copy-back entry returned for a mutable `bytes` or `&Struct` parameter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writeback {
    Bytes { param_index: u32, bytes: Vec<u8> },
    Struct { param_index: u32, layout_hash: u64, bytes: Vec<u8> },
}

impl Writeback {
    /// Parameter index targeted by this writeback.
    pub const fn param_index(&self) -> u32 {
        match self {
            Writeback::Bytes { param_index, .. } | Writeback::Struct { param_index, .. } => *param_index,
        }
    }
}

/// Decoded call output frame.
#[derive(Clone, Debug, PartialEq)]
pub struct CallOutput {
    pub result: Option<CallValue>,
    pub writebacks: Vec<Writeback>,
}

fn encode_value(w: &mut Writer, val: &CallValue) -> Result<(), WireError> {
    w.u8(val.tag());
    match val {
        CallValue::I32(v) => w.u32(v.cast_unsigned()),
        CallValue::I64(v) => w.u64(v.cast_unsigned()),
        CallValue::F32(v) => w.u32(v.to_bits()),
        CallValue::F64(v) => w.u64(v.to_bits()),
        CallValue::Bool(v) => w.u8(u8::from(*v)),
        CallValue::Entity(v) => w.u64(*v),
        CallValue::Str(s) => {
            let n = u32::try_from(s.len()).map_err(|_| WireError::TooLarge(String::from("string exceeds u32")))?;
            w.u32(n);
            w.bytes(s.as_bytes());
        }
        CallValue::Bytes(b) => {
            let n = u32::try_from(b.len()).map_err(|_| WireError::TooLarge(String::from("bytes exceed u32")))?;
            w.u32(n);
            w.bytes(b);
        }
        CallValue::Struct { layout_hash, bytes } => {
            let n = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("struct exceeds u32")))?;
            w.u64(*layout_hash);
            w.u32(n);
            w.bytes(bytes);
        }
    }
    Ok(())
}

fn decode_value(r: &mut Reader<'_>, what: &str) -> Result<CallValue, WireError> {
    let tag = r.u8(what)?;
    match tag {
        0 => Ok(CallValue::I32(r.u32(what)?.cast_signed())),
        1 => Ok(CallValue::I64(r.u64(what)?.cast_signed())),
        2 => Ok(CallValue::F32(f32::from_bits(r.u32(what)?))),
        3 => Ok(CallValue::F64(f64::from_bits(r.u64(what)?))),
        4 => match r.u8(what)? {
            0 => Ok(CallValue::Bool(false)),
            1 => Ok(CallValue::Bool(true)),
            other => malformed(format!("{what}: invalid bool byte {other} (expected 0 or 1)")),
        },
        5 => Ok(CallValue::Entity(r.u64(what)?)),
        6 => {
            let n = usize::try_from(r.u32(what)?).map_err(|_| WireError::TooLarge(format!("{what}: string length overflow")))?;
            let raw = r.take(n, what)?;
            let s = core::str::from_utf8(raw).map_err(|_| WireError::Malformed(format!("{what}: invalid UTF-8")))?;
            Ok(CallValue::Str(s.to_string()))
        }
        7 => {
            let n = usize::try_from(r.u32(what)?).map_err(|_| WireError::TooLarge(format!("{what}: bytes length overflow")))?;
            Ok(CallValue::Bytes(r.take(n, what)?.to_vec()))
        }
        8 => {
            let layout_hash = r.u64(what)?;
            let n = usize::try_from(r.u32(what)?).map_err(|_| WireError::TooLarge(format!("{what}: struct length overflow")))?;
            Ok(CallValue::Struct { layout_hash, bytes: r.take(n, what)?.to_vec() })
        }
        other => malformed(format!("{what}: unknown value tag {other}")),
    }
}

/// Encodes a call input frame, enforcing [`MAX_CALL_INPUT_BYTES`].
pub fn encode_call_input(args: &[CallValue]) -> Result<Vec<u8>, WireError> {
    if args.len() > MAX_PARAMS {
        return too_large(format!("too many call arguments: {} (max {MAX_PARAMS})", args.len()));
    }
    let mut w = Writer::new();
    w.buf.reserve(CALL_INPUT_HEADER_SIZE);
    w.u32(u32::try_from(args.len()).map_err(|_| WireError::TooLarge(String::from("arg count overflow")))?);
    w.u32(0);
    for a in args {
        encode_value(&mut w, a)?;
        if u32::try_from(w.buf.len()).unwrap_or(u32::MAX) > MAX_CALL_INPUT_BYTES {
            return too_large(format!("call input exceeds max {MAX_CALL_INPUT_BYTES} bytes"));
        }
    }
    Ok(w.buf)
}

/// Decodes a call input frame, rejecting trailing bytes and oversized buffers.
pub fn decode_call_input(bytes: &[u8]) -> Result<CallInput, WireError> {
    let len_u32 = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("call input exceeds u32")))?;
    if len_u32 > MAX_CALL_INPUT_BYTES {
        return too_large(format!("call input is {len_u32} bytes (max {MAX_CALL_INPUT_BYTES})"));
    }
    let mut r = Reader::new(bytes);
    let count = r.u32("arg_count")?;
    let reserved = r.u32("reserved")?;
    if reserved != 0 {
        return malformed(format!("call input header reserved field must be 0, found {reserved}"));
    }
    let count_usize = usize::try_from(count).map_err(|_| WireError::TooLarge(String::from("arg_count overflow")))?;
    if count_usize > MAX_PARAMS {
        return too_large(format!("call input has {count_usize} arguments (max {MAX_PARAMS})"));
    }
    let mut args = Vec::with_capacity(count_usize);
    for i in 0..count_usize {
        args.push(decode_value(&mut r, &format!("arg[{i}]"))?);
    }
    if !r.is_eof() {
        return malformed(format!("trailing {} bytes in call input", bytes.len().saturating_sub(r.pos)));
    }
    Ok(CallInput { args })
}

/// Encodes a call output frame, enforcing [`MAX_CALL_OUTPUT_BYTES`].
pub fn encode_call_output(output: &CallOutput) -> Result<Vec<u8>, WireError> {
    let mut w = Writer::new();
    w.buf.reserve(CALL_OUTPUT_HEADER_SIZE);
    let result_count: u32 = u32::from(output.result.is_some());
    let wb_count = u32::try_from(output.writebacks.len()).map_err(|_| WireError::TooLarge(String::from("writeback count overflow")))?;
    w.u32(result_count);
    w.u32(wb_count);
    if let Some(res) = &output.result {
        if !res.is_scalar() {
            return malformed("call result must be a scalar value");
        }
        encode_value(&mut w, res)?;
    }
    let mut prev: Option<u32> = None;
    for wb in &output.writebacks {
        let idx = wb.param_index();
        if let Some(p) = prev
            && idx <= p
        {
            return malformed("writeback parameter indices must be strictly ascending");
        }
        prev = Some(idx);
        w.u32(idx);
        match wb {
            Writeback::Bytes { bytes, .. } => {
                w.u8(7);
                let n = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("writeback bytes exceed u32")))?;
                w.u32(n);
                w.bytes(bytes);
            }
            Writeback::Struct { layout_hash, bytes, .. } => {
                w.u8(8);
                let n = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("writeback struct exceeds u32")))?;
                w.u64(*layout_hash);
                w.u32(n);
                w.bytes(bytes);
            }
        }
        if u32::try_from(w.buf.len()).unwrap_or(u32::MAX) > MAX_CALL_OUTPUT_BYTES {
            return too_large(format!("call output exceeds max {MAX_CALL_OUTPUT_BYTES} bytes"));
        }
    }
    Ok(w.buf)
}

/// Decodes a call output frame, rejecting trailing bytes, non-scalar results, and unordered writebacks.
pub fn decode_call_output(bytes: &[u8]) -> Result<CallOutput, WireError> {
    let len_u32 = u32::try_from(bytes.len()).map_err(|_| WireError::TooLarge(String::from("call output exceeds u32")))?;
    if len_u32 > MAX_CALL_OUTPUT_BYTES {
        return too_large(format!("call output is {len_u32} bytes (max {MAX_CALL_OUTPUT_BYTES})"));
    }
    let mut r = Reader::new(bytes);
    let result_count = r.u32("result_count")?;
    let wb_count = r.u32("writeback_count")?;
    if result_count > 1 {
        return malformed(format!("call output has {result_count} results (ABI v1 allows 0 or 1)"));
    }
    let wb_usize = usize::try_from(wb_count).map_err(|_| WireError::TooLarge(String::from("writeback_count overflow")))?;
    if wb_usize > MAX_PARAMS {
        return too_large(format!("call output has {wb_usize} writebacks (max {MAX_PARAMS})"));
    }
    let result = if result_count == 1 {
        let val = decode_value(&mut r, "result")?;
        if !val.is_scalar() {
            return malformed("call output result must be a scalar value");
        }
        Some(val)
    } else {
        None
    };
    let mut writebacks = Vec::with_capacity(wb_usize);
    let mut prev: Option<u32> = None;
    for i in 0..wb_usize {
        let what = format!("writeback[{i}]");
        let param_index = r.u32(&what)?;
        if let Some(p) = prev
            && param_index <= p
        {
            return malformed(format!("{what}: parameter index {param_index} is not strictly greater than {p}"));
        }
        prev = Some(param_index);
        let tag = r.u8(&what)?;
        match tag {
            7 => {
                let n = usize::try_from(r.u32(&what)?).map_err(|_| WireError::TooLarge(format!("{what}: bytes length overflow")))?;
                writebacks.push(Writeback::Bytes { param_index, bytes: r.take(n, &what)?.to_vec() });
            }
            8 => {
                let layout_hash = r.u64(&what)?;
                let n = usize::try_from(r.u32(&what)?).map_err(|_| WireError::TooLarge(format!("{what}: struct length overflow")))?;
                writebacks.push(Writeback::Struct { param_index, layout_hash, bytes: r.take(n, &what)?.to_vec() });
            }
            other => return malformed(format!("{what}: invalid writeback tag {other} (expected bytes=7 or struct=8)")),
        }
    }
    if !r.is_eof() {
        return malformed(format!("trailing {} bytes in call output", bytes.len().saturating_sub(r.pos)));
    }
    Ok(CallOutput { result, writebacks })
}
