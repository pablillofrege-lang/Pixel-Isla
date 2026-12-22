//! The client half of WebSocket (RFC 6455) over a plain TCP stream, enough
//! to talk to OBS on this PC: handshake text, masked frames out, frames in.
//! No network code here: callers feed bytes in and write bytes out.

use super::hash::{base64_encode, sha1};

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
/// A message bigger than this is refused: OBS sends small JSON.
pub const MAX_MESSAGE: usize = 1 << 20;

#[must_use]
pub fn handshake_request(host: &str, port: u16, key: &str, protocol: Option<&str>) -> String {
    let mut request = format!(
        "GET / HTTP/1.1\r\nHost: {host}:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n\
         Sec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n"
    );
    if let Some(protocol) = protocol {
        request.push_str(&format!("Sec-WebSocket-Protocol: {protocol}\r\n"));
    }
    request.push_str("\r\n");
    request
}

/// What a server answers in `Sec-WebSocket-Accept` for `key`.
#[must_use]
pub fn accept_for(key: &str) -> String {
    base64_encode(&sha1(format!("{key}{GUID}").as_bytes()))
}

/// Whether `head` (the server's HTTP answer up to the blank line) accepts the upgrade for `key`.
#[must_use]
pub fn upgrade_accepted(head: &str, key: &str) -> bool {
    let mut lines = head.split("\r\n");
    let status_ok = lines
        .next()
        .is_some_and(|status| status.split(' ').nth(1) == Some("101"));
    let accept = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.trim()
            .eq_ignore_ascii_case("sec-websocket-accept")
            .then(|| value.trim().to_owned())
    });
    status_ok && accept.as_deref() == Some(accept_for(key).as_str())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Opcode {
    Continuation,
    Text,
    Binary,
    Close,
    Ping,
    Pong,
}

impl Opcode {
    fn code(self) -> u8 {
        match self {
            Opcode::Continuation => 0x0,
            Opcode::Text => 0x1,
            Opcode::Binary => 0x2,
            Opcode::Close => 0x8,
            Opcode::Ping => 0x9,
            Opcode::Pong => 0xA,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0x0 => Opcode::Continuation,
            0x1 => Opcode::Text,
            0x2 => Opcode::Binary,
            0x8 => Opcode::Close,
            0x9 => Opcode::Ping,
            0xA => Opcode::Pong,
            _ => return None,
        })
    }
}

fn encode(opcode: Opcode, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut frame = vec![0x80 | opcode.code()];
    let flag = if mask.is_some() { 0x80 } else { 0 };
    match payload.len() {
        len if len < 126 => frame.push(flag | len as u8),
        len if len <= usize::from(u16::MAX) => {
            frame.push(flag | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            frame.push(flag | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    match mask {
        Some(key) => {
            frame.extend_from_slice(&key);
            frame.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
        }
        None => frame.extend_from_slice(payload),
    }
    frame
}

/// A frame from the client: always masked, as the standard demands.
#[must_use]
pub fn encode_client_frame(opcode: Opcode, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    encode(opcode, payload, Some(mask))
}

/// A frame from a server (never masked); used by the tests' stand-in server.
#[must_use]
pub fn encode_server_frame(opcode: Opcode, payload: &[u8]) -> Vec<u8> {
    encode(opcode, payload, None)
}

#[derive(Debug, PartialEq, Eq)]
pub enum Incoming {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close,
}

#[derive(Debug, PartialEq, Eq)]
pub enum FrameError {
    /// An opcode or a size the standard does not allow, or a message over [`MAX_MESSAGE`].
    Protocol,
    NotText,
}

/// Collects bytes from the socket and hands out whole messages.
#[derive(Debug, Default)]
pub struct FrameReader {
    buffer: Vec<u8>,
    partial: Vec<u8>,
    partial_opcode: Option<Opcode>,
}

impl FrameReader {
    pub fn push(&mut self, bytes: &[u8]) {
        self.buffer.extend_from_slice(bytes);
    }

    /// The next whole message, `Ok(None)` while more bytes are needed.
    ///
    /// # Errors
    /// On a frame that breaks the protocol; the connection should be dropped.
    pub fn next_message(&mut self) -> Result<Option<Incoming>, FrameError> {
        loop {
            let Some((frame_len, header_len, opcode, fin, payload_len)) = self.peek()? else {
                return Ok(None);
            };
            let payload = self.buffer[header_len..header_len + payload_len].to_vec();
            self.buffer.drain(..frame_len);
            match opcode {
                Opcode::Ping => return Ok(Some(Incoming::Ping(payload))),
                Opcode::Pong => return Ok(Some(Incoming::Pong)),
                Opcode::Close => return Ok(Some(Incoming::Close)),
                Opcode::Text | Opcode::Binary => {
                    if self.partial_opcode.is_some() {
                        return Err(FrameError::Protocol);
                    }
                    self.partial = payload;
                    self.partial_opcode = Some(opcode);
                }
                Opcode::Continuation => {
                    if self.partial_opcode.is_none()
                        || self.partial.len() + payload.len() > MAX_MESSAGE
                    {
                        return Err(FrameError::Protocol);
                    }
                    self.partial.extend_from_slice(&payload);
                }
            }
            if fin && let Some(kind) = self.partial_opcode.take() {
                let message = std::mem::take(&mut self.partial);
                return Ok(Some(if kind == Opcode::Text {
                    Incoming::Text(String::from_utf8(message).map_err(|_| FrameError::NotText)?)
                } else {
                    Incoming::Binary(message)
                }));
            }
        }
    }

    /// Sizes of the first frame if it is complete: (frame, header, opcode, fin, payload).
    #[allow(clippy::type_complexity)]
    fn peek(&self) -> Result<Option<(usize, usize, Opcode, bool, usize)>, FrameError> {
        let b = &self.buffer;
        if b.len() < 2 {
            return Ok(None);
        }
        let fin = b[0] & 0x80 != 0;
        let opcode = Opcode::from_code(b[0] & 0x0F).ok_or(FrameError::Protocol)?;
        if b[0] & 0x70 != 0 || b[1] & 0x80 != 0 {
            // Reserved bits, or a masked frame from a server.
            return Err(FrameError::Protocol);
        }
        let (header_len, payload_len) = match b[1] & 0x7F {
            126 => {
                if b.len() < 4 {
                    return Ok(None);
                }
                (4, usize::from(u16::from_be_bytes([b[2], b[3]])))
            }
            127 => {
                if b.len() < 10 {
                    return Ok(None);
                }
                let len = u64::from_be_bytes([b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9]]);
                (10, usize::try_from(len).map_err(|_| FrameError::Protocol)?)
            }
            len => (2, usize::from(len)),
        };
        if payload_len > MAX_MESSAGE {
            return Err(FrameError::Protocol);
        }
        if b.len() < header_len + payload_len {
            return Ok(None);
        }
        Ok(Some((
            header_len + payload_len,
            header_len,
            opcode,
            fin,
            payload_len,
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_accept_key_matches_the_rfc_example() {
        assert_eq!(
            accept_for("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        let head = "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nSec-WebSocket-Accept: s3pPLMBiTxaQ9kYGzzhZRbK+xOo=\r\n";
        assert!(upgrade_accepted(head, "dGhlIHNhbXBsZSBub25jZQ=="));
        assert!(!upgrade_accepted(head, "otra-clave"));
        assert!(!upgrade_accepted("HTTP/1.1 400 Bad Request\r\n", "x"));
    }

    #[test]
    fn a_masked_client_frame_has_the_rfc_layout() {
        // RFC 6455 §5.7: a masked "Hello".
        let frame = encode_client_frame(Opcode::Text, b"Hello", [0x37, 0xfa, 0x21, 0x3d]);
        assert_eq!(
            frame,
            [
                0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58
            ]
        );
    }

    #[test]
    fn server_frames_of_every_size_come_out_whole_even_in_pieces() {
        for size in [0usize, 5, 125, 126, 300, 70_000] {
            let text = "x".repeat(size);
            let frame = encode_server_frame(Opcode::Text, text.as_bytes());
            let mut reader = FrameReader::default();
            // One byte at a time: nothing comes out early.
            for (i, byte) in frame.iter().enumerate() {
                assert_eq!(reader.next_message(), Ok(None), "size {size} byte {i}");
                reader.push(&[*byte]);
            }
            assert_eq!(reader.next_message(), Ok(Some(Incoming::Text(text))));
            assert_eq!(reader.next_message(), Ok(None));
        }
    }

    #[test]
    fn fragments_are_joined_and_control_frames_pass_between_them() {
        let mut reader = FrameReader::default();
        let mut first = encode_server_frame(Opcode::Text, b"ho");
        first[0] &= 0x7F; // not final
        reader.push(&first);
        reader.push(&encode_server_frame(Opcode::Ping, b"?"));
        let mut last = encode_server_frame(Opcode::Continuation, b"la");
        last[0] |= 0x80;
        reader.push(&last);
        assert_eq!(
            reader.next_message(),
            Ok(Some(Incoming::Ping(b"?".to_vec())))
        );
        assert_eq!(
            reader.next_message(),
            Ok(Some(Incoming::Text("hola".into())))
        );
    }

    #[test]
    fn broken_frames_are_refused() {
        let mut reader = FrameReader::default();
        reader.push(&[0x81, 0x85, 1, 2, 3, 4]); // masked from a server
        assert_eq!(reader.next_message(), Err(FrameError::Protocol));
        let mut reader = FrameReader::default();
        reader.push(&[0x83, 0x00]); // reserved opcode
        assert_eq!(reader.next_message(), Err(FrameError::Protocol));
        let mut reader = FrameReader::default();
        let mut huge = vec![0x81, 127];
        huge.extend_from_slice(&(u64::MAX).to_be_bytes());
        reader.push(&huge);
        assert_eq!(reader.next_message(), Err(FrameError::Protocol));
        let mut reader = FrameReader::default();
        reader.push(&encode_server_frame(Opcode::Text, &[0xff, 0xfe]));
        assert_eq!(reader.next_message(), Err(FrameError::NotText));
    }
}
