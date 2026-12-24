//! `Content-Length` framing of the protocol with bounded headers and bodies
//! (`lsp_server::Message::read` allocates whatever length a header claims).

use lsp_server::Message;
use std::io::{BufRead, Error, ErrorKind, Read, Result};

/// The largest message body accepted.
pub const MAX_MESSAGE: u64 = 32 * 1024 * 1024;
const MAX_HEADER_LINE: u64 = 8 * 1024;

fn invalid(what: impl Into<String>) -> Error {
    Error::new(ErrorKind::InvalidData, what.into())
}

/// The next message, `None` at end of input. `InvalidData` errors are recoverable: reading
/// may continue with the next header.
pub fn read(input: &mut impl BufRead) -> Result<Option<Message>> {
    let mut length: Option<u64> = None;
    loop {
        let mut line = Vec::new();
        input.by_ref().take(MAX_HEADER_LINE).read_until(b'\n', &mut line)?;
        if line.is_empty() {
            return Ok(None);
        }
        let Some(header) = line.strip_suffix(b"\r\n") else { return Err(invalid("malformed header line")) };
        if header.is_empty() {
            break;
        }
        let header = std::str::from_utf8(header).map_err(|_| invalid("header is not UTF-8"))?;
        let (name, value) = header.split_once(": ").ok_or_else(|| invalid(format!("malformed header: {header}")))?;
        if name.eq_ignore_ascii_case("Content-Length") {
            length = Some(value.parse().map_err(|_| invalid(format!("bad Content-Length: {value}")))?);
        }
    }
    let length = length.ok_or_else(|| invalid("no Content-Length"))?;
    if length > MAX_MESSAGE {
        std::io::copy(&mut input.by_ref().take(length), &mut std::io::sink())?;
        return Err(invalid(format!("message of {length} bytes is larger than {MAX_MESSAGE}")));
    }
    let mut body = Vec::new();
    input.by_ref().take(length).read_to_end(&mut body)?;
    if u64::try_from(body.len()).map_or(true, |n| n < length) {
        return Ok(None);
    }
    serde_json::from_slice(&body).map(Some).map_err(|e| invalid(format!("malformed message: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_bodies_are_skipped() {
        let body = r#"{"method":"exit","params":null}"#;
        let big = MAX_MESSAGE + 1;
        let mut head = format!("Content-Length: {big}\r\n\r\n").into_bytes();
        head.resize(head.len() + usize::try_from(big).unwrap(), b' ');
        head.extend(format!("Content-Length: {}\r\n\r\n{body}", body.len()).into_bytes());
        let mut input = head.as_slice();
        assert_eq!(read(&mut input).unwrap_err().kind(), ErrorKind::InvalidData);
        assert!(matches!(read(&mut input), Ok(Some(Message::Notification(_)))));
        assert!(matches!(read(&mut input), Ok(None)));
    }
}
