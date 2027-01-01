//! Formatting for float literals and data segments.

use efevm::ModuleData;

// ---------------------------------------------------------------------------------------------
// Floats

pub(super) fn f32_text(bits: u32) -> String {
    let v = f32::from_bits(bits);
    if v.is_nan() {
        if bits == 0x7fc0_0000 {
            "nan".into()
        } else {
            format!("nan:0x{bits:08x}")
        }
    } else {
        format!("{v:?}")
    }
}

pub(super) fn f64_text(bits: u64) -> String {
    let v = f64::from_bits(bits);
    if v.is_nan() {
        if bits == 0x7ff8_0000_0000_0000 {
            "nan".into()
        } else {
            format!("nan:0x{bits:016x}")
        }
    } else {
        format!("{v:?}")
    }
}

// ---------------------------------------------------------------------------------------------
// Data

fn align8(x: u64) -> u64 {
    x.saturating_add(7) & !7
}

fn data_items(bytes: &[u8]) -> Vec<String> {
    let printable = |b: &u8| (0x20..=0x7e).contains(b);
    let mut items = Vec::new();
    let mut rest = bytes;
    while let Some((&first, tail)) = rest.split_first() {
        let run = rest.iter().take_while(|b| printable(b)).count();
        if run >= 3 {
            let (text, after) = rest.split_at(run);
            let mut s = String::from("\"");
            for &b in text {
                match b {
                    b'"' => s.push_str("\\\""),
                    b'\\' => s.push_str("\\\\"),
                    _ => s.push(char::from(b)),
                }
            }
            s.push('"');
            items.push(s);
            rest = after;
        } else {
            // A run of fewer than 3 printable bytes is printed byte by byte.
            items.push(format!("0x{first:02x}"));
            rest = tail;
        }
    }
    items
}

pub(super) fn data_lines(d: &ModuleData) -> Vec<String> {
    let mut out = Vec::new();
    let mut cursor: u64 = 1024;
    let mut pad = 0u32;
    for (n, seg) in d.data.iter().enumerate() {
        if seg.bytes.is_empty() {
            out.push(format!("; warning: empty data segment {n} at offset {} cannot be expressed", seg.offset));
            continue;
        }
        let s = align8(cursor);
        if seg.offset < 1024 {
            out.push(format!("; warning: data segment at offset {} cannot be expressed (below 1024)", seg.offset));
            continue;
        }
        if seg.offset == s {
            // fits as is
        } else if seg.offset > s && seg.offset % 8 == 0 {
            out.push(format!("pad{pad} resb {}", seg.offset.saturating_sub(s)));
            pad = pad.saturating_add(1);
        } else {
            out.push(format!("; warning: data segment at offset {} cannot be expressed", seg.offset));
            continue;
        }
        let items = data_items(&seg.bytes);
        let lines: Vec<String> = items.chunks(12).map(|c| c.join(", ")).collect();
        out.push(format!("data{n} db {}", lines.join(",\n    ")));
        cursor = seg.offset.saturating_add(u64::try_from(seg.bytes.len()).unwrap_or(u64::MAX));
    }
    out
}
