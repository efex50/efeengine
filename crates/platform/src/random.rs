//! Secure random bytes: the operating system natively, `crypto.getRandomValues` in the browser.

use crate::{Error, ErrorKind, Result};

/// Fills `buf` with cryptographically secure random bytes.
pub fn random_bytes(buf: &mut [u8]) -> Result<()> {
    #[cfg(not(target_family = "wasm"))]
    return getrandom::fill(buf).map_err(|e| Error::new(ErrorKind::Io, "random_bytes", e.to_string()));
    #[cfg(target_family = "wasm")]
    return web(buf);
}

#[cfg(target_family = "wasm")]
fn web(buf: &mut [u8]) -> Result<()> {
    use wasm_bindgen::{JsCast, JsValue};

    let failed = |_: JsValue| Error::new(ErrorKind::Unsupported, "random_bytes", "crypto.getRandomValues failed");
    let crypto = js_sys::Reflect::get(&js_sys::global(), &"crypto".into()).map_err(failed)?;
    let fill = js_sys::Reflect::get(&crypto, &"getRandomValues".into()).map_err(failed)?;
    let fill: js_sys::Function = fill.dyn_into().map_err(failed)?;
    // the call refuses shared memory and more than 64 KiB at once
    for chunk in buf.chunks_mut(65536) {
        let array = js_sys::Uint8Array::new_with_length(chunk.len() as u32);
        fill.call1(&crypto, &array).map_err(failed)?;
        array.copy_to(chunk);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fills_differently_each_time() {
        let (mut a, mut b) = ([0u8; 32], [0u8; 32]);
        random_bytes(&mut a).unwrap();
        random_bytes(&mut b).unwrap();
        assert_ne!(a, b);
        assert_ne!(a, [0; 32]);
    }
}
