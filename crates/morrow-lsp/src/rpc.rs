//! Bounded LSP base-protocol framing: `Content-Length: N\r\n\r\n<body>`.

use std::io::{self, BufRead, Read, Write};

/// Largest message body accepted, so malformed or hostile input never exhausts memory.
pub const MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Longest accepted header line.
const MAX_HEADER_LINE: usize = 8 * 1024;

/// Most header lines accepted for one message.
const MAX_HEADER_LINES: usize = 64;

/// Result of reading one framed message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Frame {
    /// A complete message body.
    Message(String),
    /// A framing problem; the stream was resynchronized past the bad message.
    Invalid(String),
    /// The input ended cleanly between messages.
    Eof,
}

/// Read one header line (without its line terminator), bounded by `MAX_HEADER_LINE`.
/// Returns `None` at end of input.
fn read_header_line<R: BufRead>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut line = Vec::new();
    let limit = u64::try_from(MAX_HEADER_LINE).unwrap_or(u64::MAX);
    let read = reader.by_ref().take(limit).read_until(b'\n', &mut line)?;
    if read == 0 {
        return Ok(None);
    }
    if line.last() != Some(&b'\n') && line.len() >= MAX_HEADER_LINE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "header line too long",
        ));
    }
    while matches!(line.last(), Some(b'\n' | b'\r')) {
        line.pop();
    }
    Ok(Some(line))
}

/// Read the next framed message from `reader`.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Frame> {
    let mut content_length: Option<usize> = None;
    let mut saw_header = false;
    let mut lines = 0usize;
    loop {
        let Some(line) = read_header_line(reader)? else {
            return if saw_header {
                Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "input ended inside message headers",
                ))
            } else {
                Ok(Frame::Eof)
            };
        };
        if line.is_empty() {
            if saw_header {
                break;
            }
            // Tolerate stray blank lines between messages.
            continue;
        }
        saw_header = true;
        lines = lines.saturating_add(1);
        if lines > MAX_HEADER_LINES {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "too many header lines",
            ));
        }
        let text = String::from_utf8_lossy(&line);
        if let Some((name, value)) = text.split_once(':')
            && name.trim().eq_ignore_ascii_case("content-length")
        {
            content_length = value.trim().parse().ok();
            if content_length.is_none() {
                return Ok(Frame::Invalid(format!(
                    "invalid Content-Length `{}`",
                    value.trim()
                )));
            }
        }
    }
    let Some(len) = content_length else {
        return Ok(Frame::Invalid(String::from(
            "missing Content-Length header",
        )));
    };
    let len_u64 = u64::try_from(len).unwrap_or(u64::MAX);
    if len > MAX_MESSAGE_BYTES {
        // Skip the oversized body so the stream stays in sync.
        let skipped = io::copy(&mut reader.by_ref().take(len_u64), &mut io::sink())?;
        if skipped < len_u64 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "input ended inside message body",
            ));
        }
        return Ok(Frame::Invalid(format!(
            "message of {len} bytes exceeds the {MAX_MESSAGE_BYTES}-byte limit"
        )));
    }
    let mut body = Vec::with_capacity(len);
    reader.by_ref().take(len_u64).read_to_end(&mut body)?;
    if body.len() < len {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "input ended inside message body",
        ));
    }
    Ok(String::from_utf8(body).map_or_else(
        |_| Frame::Invalid(String::from("message body is not UTF-8")),
        Frame::Message,
    ))
}

/// Write one framed message and flush.
pub fn write_message<W: Write>(writer: &mut W, body: &str) -> io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body.as_bytes())?;
    writer.flush()
}

#[cfg(test)]
mod tests {
    use super::{Frame, read_message, write_message};
    use std::io::Cursor;

    #[test]
    fn reads_crlf_and_lf_headers_until_eof() {
        let input = b"Content-Length: 2\r\nContent-Type: x\r\n\r\n{}content-length:3\n\n[1]";
        let mut reader = Cursor::new(&input[..]);
        assert_eq!(
            read_message(&mut reader).unwrap(),
            Frame::Message("{}".into())
        );
        assert_eq!(
            read_message(&mut reader).unwrap(),
            Frame::Message("[1]".into())
        );
        assert_eq!(read_message(&mut reader).unwrap(), Frame::Eof);
    }

    #[test]
    fn rejects_oversized_and_truncated_messages() {
        let input = b"Content-Length: 99999999999\r\n\r\n";
        let mut reader = Cursor::new(&input[..]);
        assert!(read_message(&mut reader).is_err());

        let input = b"Content-Length: 10\r\n\r\nabc";
        let mut reader = Cursor::new(&input[..]);
        assert!(read_message(&mut reader).is_err());

        let input = b"X-Other: 1\r\n\r\nContent-Length: 1\r\n\r\n1";
        let mut reader = Cursor::new(&input[..]);
        assert!(matches!(
            read_message(&mut reader).unwrap(),
            Frame::Invalid(_)
        ));
        assert_eq!(
            read_message(&mut reader).unwrap(),
            Frame::Message("1".into())
        );
    }

    #[test]
    fn writes_content_length_in_bytes() {
        let mut out = Vec::new();
        write_message(&mut out, "\"é\"").unwrap();
        assert_eq!(out, "Content-Length: 4\r\n\r\n\"é\"".as_bytes());
    }
}
