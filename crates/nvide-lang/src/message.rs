//! JSON-RPC messages with a `Content-Length` header, as language servers send them.

use serde_json::Value;
use std::io::{self, BufRead, Read, Write};

/// A longer message is a fault of the server.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const MAX_HEADER: u64 = 8 * 1024;

/// Reads one message. `Ok(None)` is the end of the stream between two messages.
/// The inner error is a body that is not JSON, after which reading can go on.
pub fn read(reader: &mut impl BufRead) -> io::Result<Option<serde_json::Result<Value>>> {
    let mut length = None;
    let mut header = reader.take(MAX_HEADER);
    let mut first = true;
    loop {
        let mut line = Vec::new();
        if header.read_until(b'\n', &mut line)? == 0 && first {
            return Ok(None);
        }
        first = false;
        let line = std::str::from_utf8(&line).ok();
        let line = line.and_then(|line| line.strip_suffix("\r\n"));
        let line = line.ok_or_else(|| broken("the header is broken"))?;
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            if name.eq_ignore_ascii_case("content-length") {
                length = value.trim().parse::<usize>().ok();
            }
        }
    }
    let length = length
        .filter(|length| *length <= MAX_MESSAGE)
        .ok_or_else(|| broken("the message has no usable length"))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Some(serde_json::from_slice(&body)))
}

pub fn write(writer: &mut impl Write, message: &Value) -> io::Result<()> {
    let body = message.to_string();
    write!(writer, "Content-Length: {}\r\n\r\n{body}", body.len())?;
    writer.flush()
}

fn broken(problem: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn messages_survive_the_wire_and_a_bad_body_does_not_end_the_stream() -> io::Result<()> {
        let mut wire = Vec::new();
        write(&mut wire, &json!({"text": "é😀"}))?;
        wire.extend(b"content-length: 3\r\nContent-Type: x\r\n\r\n{,}");
        write(&mut wire, &json!(2))?;
        let mut reader = wire.as_slice();
        assert!(matches!(read(&mut reader)?, Some(Ok(value)) if value["text"] == "é😀"));
        assert!(matches!(read(&mut reader)?, Some(Err(_))));
        assert!(matches!(read(&mut reader)?, Some(Ok(value)) if value == 2));
        assert!(read(&mut reader)?.is_none());
        Ok(())
    }

    #[test]
    fn broken_headers_are_errors() {
        let long = "x".repeat(MAX_HEADER as usize + 1);
        for wire in [
            "\r\n",
            "Content-Length: x\r\n\r\n",
            "Content-Length: 99999999999\r\n\r\n",
            "Content-Length: 5\r\n\r\n{}",
            "Content-Length: 2",
            "Content-Length: 2\n\n{}",
            &long,
        ] {
            assert!(read(&mut wire.as_bytes()).is_err(), "{wire:.40}");
        }
    }
}
