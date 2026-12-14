//! Minimal WebSocket client: upgrade handshake and frame codec.

use std::io;
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::{Buf, BytesMut};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub const OP_CONT: u8 = 0x0;
pub const OP_TEXT: u8 = 0x1;
pub const OP_BIN: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
pub const OP_PING: u8 = 0x9;
pub const OP_PONG: u8 = 0xA;

/// Largest accepted incoming frame. The bridge sends at most 64 KiB.
pub const MAX_FRAME: usize = 1 << 20;
const MAX_HEADERS: usize = 16 * 1024;

fn err(msg: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::Other, msg.into())
}

/// Small xorshift generator for frame masks and the handshake key.
/// Masks only have to be unpredictable to intermediaries, not secret.
pub struct Rng(u64);

impl Rng {
    pub fn new() -> Self {
        let mut seed = [0u8; 8];
        let _ = getrandom::getrandom(&mut seed);
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        Rng((u64::from_le_bytes(seed) ^ t) | 1)
    }

    pub fn next_u32(&mut self) -> u32 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        (self.0.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 32) as u32
    }
}

impl Default for Rng {
    fn default() -> Self {
        Self::new()
    }
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

/// Sends the HTTP/1.1 upgrade request and checks for `101`.
/// Returns bytes already received after the response headers.
pub async fn handshake<S>(
    s: &mut S,
    rng: &mut Rng,
    host_header: &str,
    target: &str,
) -> io::Result<BytesMut>
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut key = [0u8; 16];
    for c in key.chunks_mut(4) {
        c.copy_from_slice(&rng.next_u32().to_le_bytes());
    }
    let req = format!(
        "GET {target} HTTP/1.1\r\nHost: {host_header}\r\nUpgrade: websocket\r\n\
         Connection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n\r\n",
        base64(&key)
    );
    s.write_all(req.as_bytes()).await?;
    s.flush().await?;

    let mut buf = BytesMut::with_capacity(1024);
    let end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        if buf.len() > MAX_HEADERS {
            return Err(err("WebSocket handshake response too large"));
        }
        if s.read_buf(&mut buf).await? == 0 {
            return Err(err("connection closed during WebSocket handshake"));
        }
    };
    let head = buf.split_to(end);
    if !head.starts_with(b"HTTP/1.1 101") {
        let line = head[..].split(|&b| b == b'\r').next().unwrap_or(&[]);
        // Include the (short) response body: a bridge in debug mode explains the refusal there.
        let lower = String::from_utf8_lossy(&head).to_lowercase();
        let want = lower
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0)
            .min(300);
        let mut body = buf.to_vec();
        while body.len() < want {
            let mut tmp = BytesMut::new();
            match tokio::time::timeout(std::time::Duration::from_secs(2), s.read_buf(&mut tmp)).await {
                Ok(Ok(n)) if n > 0 => body.extend_from_slice(&tmp),
                _ => break,
            }
        }
        body.truncate(want);
        let body = String::from_utf8_lossy(&body).trim().to_string();
        let mut msg = format!("bridge refused the upgrade: {}", String::from_utf8_lossy(line));
        if !body.is_empty() {
            msg.push_str(&format!(" - {body}"));
        }
        return Err(err(msg));
    }
    Ok(buf)
}

/// Encodes one masked client frame into `out` (which is cleared first).
pub fn encode_frame(out: &mut Vec<u8>, rng: &mut Rng, opcode: u8, payload: &[u8]) {
    out.clear();
    out.push(0x80 | opcode);
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= 0xffff {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    let mask = rng.next_u32().to_le_bytes();
    out.extend_from_slice(&mask);
    out.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
}

/// Decodes one frame from the front of `buf`; `None` means more data is needed.
pub fn decode_frame(buf: &mut BytesMut) -> io::Result<Option<(u8, BytesMut)>> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let opcode = buf[0] & 0x0f;
    let masked = buf[1] & 0x80 != 0;
    let (len, mut off) = match buf[1] & 0x7f {
        126 => {
            if buf.len() < 4 {
                return Ok(None);
            }
            (usize::from(u16::from_be_bytes([buf[2], buf[3]])), 4usize)
        }
        127 => {
            if buf.len() < 10 {
                return Ok(None);
            }
            let mut b = [0u8; 8];
            b.copy_from_slice(&buf[2..10]);
            let l = u64::from_be_bytes(b);
            if l > MAX_FRAME as u64 {
                return Err(err("WebSocket frame too large"));
            }
            (l as usize, 10)
        }
        n => (usize::from(n), 2),
    };
    if len > MAX_FRAME {
        return Err(err("WebSocket frame too large"));
    }
    let mut mask = [0u8; 4];
    if masked {
        if buf.len() < off + 4 {
            return Ok(None);
        }
        mask.copy_from_slice(&buf[off..off + 4]);
        off += 4;
    }
    if buf.len() < off + len {
        return Ok(None);
    }
    buf.advance(off);
    let mut payload = buf.split_to(len);
    if masked {
        for (b, m) in payload.iter_mut().zip(mask.iter().cycle()) {
            *b ^= m;
        }
    }
    Ok(Some((opcode, payload)))
}

/// Reads until a full frame is available. Cancel-safe: partial data stays in `buf`.
/// Returns `None` on end of stream.
pub async fn read_frame<S>(s: &mut S, buf: &mut BytesMut) -> io::Result<Option<(u8, BytesMut)>>
where
    S: AsyncRead + Unpin,
{
    loop {
        if let Some(f) = decode_frame(buf)? {
            return Ok(Some(f));
        }
        if s.read_buf(buf).await? == 0 {
            return Ok(None);
        }
    }
}

pub async fn write_all_flush<S>(s: &mut S, data: &[u8]) -> io::Result<()>
where
    S: AsyncWrite + Unpin,
{
    s.write_all(data).await?;
    s.flush().await
}
