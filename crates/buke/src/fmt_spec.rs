//! Strict format specifier parser shared by the checker and the runtime.
//!
//! Grammar: `[[fill]align][0][width][.precision][type]`
//! - `align`: `<`, `>`, or `^`; `fill`: any single char except `{`, `}`, `\n`, `\r`
//! - `0`: sign-aware zero padding (numbers only; not combined with `align`)
//! - `width` / `precision`: decimal integers in `0..=1000`
//! - `type`: `f`, `d`, or `x` (`precision` requires `f`)

/// Upper bound on width in a format specifier.
pub const MAX_FORMAT_WIDTH: u32 = 1000;
/// Upper bound on precision in a format specifier.
pub const MAX_FORMAT_PRECISION: u32 = 1000;

/// Horizontal alignment inside a padded field.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FmtAlign {
    Left,
    Right,
    Center,
}

/// Format presentation type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FmtType {
    /// Fixed-point decimal (`f`, default precision 6).
    Float,
    /// Decimal integer (`d`).
    Dec,
    /// Lowercase hexadecimal integer (`x`).
    Hex,
}

/// A parsed and validated f-string format specifier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatSpec {
    pub fill: Option<char>,
    pub align: Option<FmtAlign>,
    pub zero: bool,
    pub width: Option<u32>,
    pub precision: Option<u32>,
    pub ty: Option<FmtType>,
}

fn parse_align(c: char) -> Option<FmtAlign> {
    match c {
        '<' => Some(FmtAlign::Left),
        '>' => Some(FmtAlign::Right),
        '^' => Some(FmtAlign::Center),
        _ => None,
    }
}

fn parse_bounded_u32(it: &mut std::iter::Peekable<std::str::Chars<'_>>, limit: u32, what: &str) -> Result<Option<u32>, String> {
    let mut seen = false;
    let mut val = 0u32;
    let mut over = false;
    while let Some(&c) = it.peek() {
        let Some(d) = c.to_digit(10) else { break };
        it.next();
        seen = true;
        if !over {
            match val.checked_mul(10).and_then(|v| v.checked_add(d)) {
                Some(n) if n <= limit => val = n,
                _ => over = true,
            }
        }
    }
    if over {
        return Err(format!("format {what} exceeds maximum of {limit}"));
    }
    Ok(if seen { Some(val) } else { None })
}

/// Parses and validates a format specifier (the text after `:` inside `{expr:spec}`).
pub fn parse_spec(spec: &str) -> Result<FormatSpec, String> {
    if spec.is_empty() {
        return Err("empty format specifier".into());
    }
    let mut it = spec.chars().peekable();
    let mut fill = None;
    let mut align = None;

    if let Some(&c0) = it.peek() {
        let mut look = it.clone();
        look.next();
        if let Some(&c1) = look.peek()
            && let Some(a) = parse_align(c1)
        {
            if matches!(c0, '{' | '}' | '\n' | '\r') {
                return Err(format!("invalid fill character `{c0}` in format specifier"));
            }
            it.next();
            it.next();
            fill = Some(c0);
            align = Some(a);
        } else if let Some(a) = parse_align(c0) {
            it.next();
            align = Some(a);
        }
    }

    let mut zero = false;
    if it.peek() == Some(&'0') {
        if align.is_some() {
            return Err("zero padding cannot follow alignment (use `0>width` instead)".into());
        }
        it.next();
        zero = true;
    }

    let width = parse_bounded_u32(&mut it, MAX_FORMAT_WIDTH, "width")?;

    let precision = if it.peek() == Some(&'.') {
        it.next();
        match parse_bounded_u32(&mut it, MAX_FORMAT_PRECISION, "precision")? {
            Some(p) => Some(p),
            None => return Err("expected precision digits after `.` in format specifier".into()),
        }
    } else {
        None
    };

    let ty = match it.peek().copied() {
        Some('f') => {
            it.next();
            Some(FmtType::Float)
        }
        Some('d') => {
            it.next();
            Some(FmtType::Dec)
        }
        Some('x') => {
            it.next();
            Some(FmtType::Hex)
        }
        Some(other) => return Err(format!("invalid format specifier `{other}` (expected `f`, `d` or `x`)")),
        None => None,
    };

    if let Some(extra) = it.next() {
        return Err(format!("unexpected `{extra}` in format specifier"));
    }

    if precision.is_some() && ty != Some(FmtType::Float) {
        return Err(match ty {
            Some(FmtType::Dec) => "precision is not allowed with integer format `d`".into(),
            Some(FmtType::Hex) => "precision is not allowed with integer format `x`".into(),
            Some(FmtType::Float) | None => "precision requires format type `f`".into(),
        });
    }

    Ok(FormatSpec { fill, align, zero, width, precision, ty })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(target_arch = "wasm32")]
    use wasm_bindgen_test::wasm_bindgen_test as test;

    #[test]
    fn valid_specs() {
        assert_eq!(
            parse_spec(".2f"),
            Ok(FormatSpec { fill: None, align: None, zero: false, width: None, precision: Some(2), ty: Some(FmtType::Float) })
        );
        assert_eq!(
            parse_spec(">8"),
            Ok(FormatSpec { fill: None, align: Some(FmtAlign::Right), zero: false, width: Some(8), precision: None, ty: None })
        );
        assert_eq!(
            parse_spec("08.3f"),
            Ok(FormatSpec { fill: None, align: None, zero: true, width: Some(8), precision: Some(3), ty: Some(FmtType::Float) })
        );
        assert_eq!(
            parse_spec("x"),
            Ok(FormatSpec { fill: None, align: None, zero: false, width: None, precision: None, ty: Some(FmtType::Hex) })
        );
        assert_eq!(
            parse_spec("0>10"),
            Ok(FormatSpec { fill: Some('0'), align: Some(FmtAlign::Right), zero: false, width: Some(10), precision: None, ty: None })
        );
        assert_eq!(
            parse_spec("*^1000"),
            Ok(FormatSpec { fill: Some('*'), align: Some(FmtAlign::Center), zero: false, width: Some(1000), precision: None, ty: None })
        );
        assert!(parse_spec(".1000f").is_ok());
    }

    #[test]
    fn invalid_specs() {
        for bad in [
            "",
            "1001",
            "01001",
            ".1001f",
            "99999999999999999",
            ".f",
            ".",
            "q",
            "s",
            "X",
            ".2d",
            ".2x",
            ".2",
            ">05",
            "{>5",
            "}>5",
            "f extra",
        ] {
            assert!(parse_spec(bad).is_err(), "expected error for {bad:?}");
        }
    }
}
