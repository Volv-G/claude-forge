//! A minimal WebSocket codec (RFC 6455) for the one DevTools connection of a capture: plain TCP on
//! loopback, no TLS, no extensions. The client half drives the browser; the server half exists for
//! the fake DevTools endpoint of the tests.
//!
//! What it does: the HTTP/1.1 upgrade handshake (verifying `Sec-WebSocket-Accept` with the SHA-1
//! below), masked client frames, unmasked server frames, 16- and 64-bit lengths, fragmented
//! messages, ping/pong and close. Frames and messages over [`MAX_MESSAGE`] are refused.

use base64::Engine as _;
use std::io;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// The largest message accepted (a 2x screenshot in base64 is a few MB).
pub const MAX_MESSAGE: usize = 64 * 1024 * 1024;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) const OP_CONT: u8 = 0x0;
pub(crate) const OP_TEXT: u8 = 0x1;
pub(crate) const OP_BINARY: u8 = 0x2;
pub(crate) const OP_CLOSE: u8 = 0x8;
pub(crate) const OP_PING: u8 = 0x9;
pub(crate) const OP_PONG: u8 = 0xA;

fn bad(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.into())
}

/// SHA-1 of `data` (only for the handshake's accept key; not used for anything secret).
pub fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x6745_2301, 0xEFCD_AB89, 0x98BA_DCFE, 0x1032_5476, 0xC3D2_E1F0];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 80];
        for (i, word) in chunk.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6),
            };
            let t = a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = t;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, v) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&v.to_be_bytes());
    }
    out
}

/// The `Sec-WebSocket-Accept` value for a `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    base64::engine::general_purpose::STANDARD.encode(sha1(format!("{key}{GUID}").as_bytes()))
}

/// Read an HTTP head (up to and including the blank line), byte by byte so nothing after it is
/// consumed. Capped at 16 KB.
async fn read_head<S: AsyncRead + Unpin>(stream: &mut S) -> io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        if stream.read(&mut byte).await? == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "connection closed during the WebSocket handshake"));
        }
        head.push(byte[0]);
        if head.len() > 16 * 1024 {
            return Err(bad("WebSocket handshake head too large"));
        }
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    head.lines().skip(1).find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

/// The client handshake: send the upgrade request for `path` on `host` (`127.0.0.1:<port>`) and
/// check the server's `101` and accept key.
pub async fn client_handshake<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S, host: &str, path: &str) -> io::Result<()> {
    let key = base64::engine::general_purpose::STANDARD.encode(rand::random::<[u8; 16]>());
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
    );
    stream.write_all(req.as_bytes()).await?;
    stream.flush().await?;
    let head = read_head(stream).await?;
    let status = head.lines().next().unwrap_or("");
    if status.split_whitespace().nth(1) != Some("101") {
        return Err(bad(format!("WebSocket upgrade refused: {status}")));
    }
    if header(&head, "Sec-WebSocket-Accept") != Some(accept_key(&key).as_str()) {
        return Err(bad("WebSocket upgrade: wrong Sec-WebSocket-Accept"));
    }
    Ok(())
}

/// The server handshake (the test fake): read the upgrade request, answer `101`; returns the path.
#[cfg(test)]
pub async fn server_handshake<S: AsyncRead + AsyncWrite + Unpin>(stream: &mut S) -> io::Result<String> {
    let head = read_head(stream).await?;
    let path = head.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("/").to_string();
    let key = header(&head, "Sec-WebSocket-Key").ok_or_else(|| bad("no Sec-WebSocket-Key"))?;
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n",
        accept_key(key)
    );
    stream.write_all(resp.as_bytes()).await?;
    stream.flush().await?;
    Ok(path)
}

/// Encode one frame (FIN set). `mask`: client frames are masked with a random key.
pub fn encode_frame(opcode: u8, payload: &[u8], mask: bool) -> Vec<u8> {
    encode_frame_fin(opcode, payload, mask, true)
}

pub(crate) fn encode_frame_fin(opcode: u8, payload: &[u8], mask: bool, fin: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(if fin { 0x80 } else { 0 } | (opcode & 0x0F));
    let mask_bit = if mask { 0x80 } else { 0 };
    let len = payload.len();
    if len < 126 {
        out.push(mask_bit | len as u8);
    } else if len <= u16::MAX as usize {
        out.push(mask_bit | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(mask_bit | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if mask {
        let key: [u8; 4] = rand::random();
        out.extend_from_slice(&key);
        out.extend(payload.iter().enumerate().map(|(i, b)| b ^ key[i % 4]));
    } else {
        out.extend_from_slice(payload);
    }
    out
}

/// A message as received: data messages reassembled from their fragments, control frames as they come.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Incoming {
    Text(String),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close,
}

/// The reading half of a connection.
pub struct FrameReader<R> {
    inner: R,
    max: usize,
    partial: Option<(u8, Vec<u8>)>,
}

impl<R: AsyncRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        FrameReader { inner, max: MAX_MESSAGE, partial: None }
    }

    #[cfg(test)]
    pub fn with_max(inner: R, max: usize) -> Self {
        FrameReader { inner, max, partial: None }
    }

    /// The next message; fragments are joined, masked frames (from a client) unmasked.
    pub async fn next(&mut self) -> io::Result<Incoming> {
        loop {
            let mut hdr = [0u8; 2];
            self.inner.read_exact(&mut hdr).await?;
            let fin = hdr[0] & 0x80 != 0;
            let opcode = hdr[0] & 0x0F;
            let masked = hdr[1] & 0x80 != 0;
            let len = match hdr[1] & 0x7F {
                126 => {
                    let mut b = [0u8; 2];
                    self.inner.read_exact(&mut b).await?;
                    u16::from_be_bytes(b) as u64
                }
                127 => {
                    let mut b = [0u8; 8];
                    self.inner.read_exact(&mut b).await?;
                    u64::from_be_bytes(b)
                }
                n => n as u64,
            };
            let so_far = self.partial.as_ref().map(|(_, p)| p.len()).unwrap_or(0) as u64;
            if len > self.max as u64 || so_far + len > self.max as u64 {
                return Err(bad(format!("WebSocket message larger than {} bytes", self.max)));
            }
            let key = if masked {
                let mut k = [0u8; 4];
                self.inner.read_exact(&mut k).await?;
                Some(k)
            } else {
                None
            };
            let mut payload = vec![0u8; len as usize];
            self.inner.read_exact(&mut payload).await?;
            if let Some(k) = key {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= k[i % 4];
                }
            }
            match opcode {
                OP_PING => return Ok(Incoming::Ping(payload)),
                OP_PONG => return Ok(Incoming::Pong),
                OP_CLOSE => return Ok(Incoming::Close),
                OP_TEXT | OP_BINARY => {
                    if self.partial.is_some() {
                        return Err(bad("WebSocket: new message inside a fragmented one"));
                    }
                    if fin {
                        return Ok(finish(opcode, payload)?);
                    }
                    self.partial = Some((opcode, payload));
                }
                OP_CONT => {
                    let Some((op, mut buf)) = self.partial.take() else {
                        return Err(bad("WebSocket: continuation without a message"));
                    };
                    buf.extend_from_slice(&payload);
                    if fin {
                        return Ok(finish(op, buf)?);
                    }
                    self.partial = Some((op, buf));
                }
                other => return Err(bad(format!("WebSocket: unknown opcode {other}"))),
            }
        }
    }
}

fn finish(opcode: u8, payload: Vec<u8>) -> io::Result<Incoming> {
    if opcode == OP_TEXT {
        String::from_utf8(payload).map(Incoming::Text).map_err(|_| bad("WebSocket: text message is not UTF-8"))
    } else {
        Ok(Incoming::Binary(payload))
    }
}

/// The writing half of a connection. `mask` is true for the client side.
pub struct FrameWriter<W> {
    inner: W,
    mask: bool,
}

impl<W: AsyncWrite + Unpin> FrameWriter<W> {
    pub fn new(inner: W, mask: bool) -> Self {
        FrameWriter { inner, mask }
    }

    pub async fn send(&mut self, opcode: u8, payload: &[u8]) -> io::Result<()> {
        self.inner.write_all(&encode_frame(opcode, payload, self.mask)).await?;
        self.inner.flush().await
    }

    pub async fn send_text(&mut self, text: &str) -> io::Result<()> {
        self.send(OP_TEXT, text.as_bytes()).await
    }

    #[cfg(test)]
    pub async fn send_raw(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_all(bytes).await?;
        self.inner.flush().await
    }
}
