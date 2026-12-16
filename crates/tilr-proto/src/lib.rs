//! Wire protocol shared by the tilr server and its clients.
//!
//! Every message travels as one packet: a flag byte followed by the protobuf
//! body, zstd-compressed when the flag says so. On WebSocket a packet is one
//! binary message; on the internal pane socket it is length-prefixed.

use bytes::{BufMut, Bytes, BytesMut};
use prost::Message;

include!(concat!(env!("OUT_DIR"), "/tilr.v1.rs"));

// Private to the daemon and its pane processes. Keep the existing Rust
// paths during the transition away from the legacy protocol.
#[cfg(feature = "internal")]
include!(concat!(env!("OUT_DIR"), "/tilrd.internal.v1.rs"));

pub mod local;

pub const PROTOCOL_VERSION: u32 = 1;

/// WebSocket close codes the server ends a connection with, besides the
/// standard ones; the close frame's reason is the text given here.
pub mod close {
    /// A newer connection of the same client (`Hello.client_id`) took over.
    /// The client does not reconnect this one.
    pub const SUPERSEDED: u16 = 4000;
    pub const SUPERSEDED_REASON: &str = "superseded";
    /// The client did not take what it was sent.
    pub const TOO_SLOW: u16 = 4001;
    pub const TOO_SLOW_REASON: &str = "too slow";
    /// The client went silent, or stopped answering the server's pings.
    pub const TIMEOUT: u16 = 4002;
    pub const TIMEOUT_REASON: &str = "timeout";
}

/// Modifier bits used in [`KeyInput::mods`] and [`MouseInput::mods`].
pub mod mods {
    pub const SHIFT: u32 = 1;
    pub const ALT: u32 = 2;
    pub const CTRL: u32 = 4;
    pub const SUPER: u32 = 8;
}

/// Attribute bits used in [`Style::attrs`].
pub mod attrs {
    pub const BOLD: u32 = 1;
    pub const ITALIC: u32 = 2;
    pub const FAINT: u32 = 4;
    pub const BLINK: u32 = 8;
    pub const INVERSE: u32 = 16;
    pub const INVISIBLE: u32 = 32;
    pub const STRIKETHROUGH: u32 = 64;
    pub const OVERLINE: u32 = 128;
}

const FLAG_PLAIN: u8 = 0;
const FLAG_ZSTD: u8 = 1;

/// Bodies smaller than this are sent uncompressed: zstd would not pay for
/// itself on a keystroke or a one-row diff.
const COMPRESS_THRESHOLD: usize = 256;
const ZSTD_LEVEL: i32 = 1;
/// Upper bound for a decompressed body, so a hostile packet cannot blow up
/// memory.
pub const MAX_BODY: usize = 64 << 20;

#[derive(Debug)]
pub enum DecodeError {
    Empty,
    UnknownFlag(u8),
    Zstd(std::io::Error),
    Proto(prost::DecodeError),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Empty => write!(f, "empty packet"),
            Self::UnknownFlag(flag) => write!(f, "unknown packet flag {flag}"),
            Self::Zstd(err) => write!(f, "zstd: {err}"),
            Self::Proto(err) => write!(f, "protobuf: {err}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Encode a message into a packet.
pub fn encode<M: Message>(msg: &M) -> Bytes {
    let len = msg.encoded_len();
    if len < COMPRESS_THRESHOLD {
        let mut buf = BytesMut::with_capacity(len + 1);
        buf.put_u8(FLAG_PLAIN);
        msg.encode(&mut buf).expect("buffer has capacity");
        return buf.freeze();
    }
    compressed(&msg.encode_to_vec())
}

/// A packet of an encoded message's `body`, as [`encode`] makes it: compressed
/// from the same size on.
pub fn encode_body(body: &[u8]) -> Bytes {
    if body.len() < COMPRESS_THRESHOLD {
        let mut buf = BytesMut::with_capacity(body.len() + 1);
        buf.put_u8(FLAG_PLAIN);
        buf.extend_from_slice(body);
        return buf.freeze();
    }
    compressed(body)
}

fn compressed(body: &[u8]) -> Bytes {
    let mut out = Vec::with_capacity(body.len() / 2 + 16);
    out.push(FLAG_ZSTD);
    let mut encoder = zstd::stream::Encoder::new(out, ZSTD_LEVEL).expect("zstd encoder");
    std::io::Write::write_all(&mut encoder, body).expect("write to vec");
    Bytes::from(encoder.finish().expect("write to vec"))
}

/// Decode a packet produced by [`encode`].
pub fn decode<M: Message + Default>(packet: &[u8]) -> Result<M, DecodeError> {
    let (&flag, body) = packet.split_first().ok_or(DecodeError::Empty)?;
    match flag {
        FLAG_PLAIN => M::decode(body).map_err(DecodeError::Proto),
        FLAG_ZSTD => {
            let decoder = zstd::stream::Decoder::new(body).map_err(DecodeError::Zstd)?;
            let mut plain = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(decoder, MAX_BODY as u64),
                &mut plain,
            )
            .map_err(DecodeError::Zstd)?;
            M::decode(plain.as_slice()).map_err(DecodeError::Proto)
        }
        other => Err(DecodeError::UnknownFlag(other)),
    }
}

#[cfg(feature = "internal")]
impl From<pane_command::Msg> for PaneCommand {
    fn from(msg: pane_command::Msg) -> Self {
        Self {
            msg: Some(msg),
            ..Default::default()
        }
    }
}

impl From<client_message::Msg> for ClientMessage {
    fn from(msg: client_message::Msg) -> Self {
        Self {
            msg: Some(msg),
            seq: 0,
            ..Default::default()
        }
    }
}

impl ClientMessage {
    /// The message named by `seq`, see [`ClientMessage::seq`].
    pub fn with_seq(msg: client_message::Msg, seq: u64) -> Self {
        Self {
            msg: Some(msg),
            seq,
            ..Default::default()
        }
    }
}

impl From<server_message::Msg> for ServerMessage {
    fn from(msg: server_message::Msg) -> Self {
        Self { msg: Some(msg) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(rows: u32) -> ServerMessage {
        server_message::Msg::Frame(Frame {
            pane_id: "7".into(),
            seq: 1,
            full: true,
            cols: 80,
            rows,
            changed: (0..rows)
                .map(|y| Row {
                    y,
                    runs: vec![Run {
                        style: 0,
                        text: "hello world ".repeat(6),
                        wide: false,
                        cluster: false,
                        link: 0,
                    }],
                })
                .collect(),
            ..Default::default()
        })
        .into()
    }

    #[test]
    fn small_message_stays_plain() {
        let msg = frame(0);
        let packet = encode(&msg);
        assert_eq!(packet[0], FLAG_PLAIN);
        assert_eq!(decode::<ServerMessage>(&packet).unwrap(), msg);
    }

    #[test]
    fn large_message_is_compressed() {
        let msg = frame(40);
        let packet = encode(&msg);
        assert_eq!(packet[0], FLAG_ZSTD);
        assert!(packet.len() < msg.encoded_len());
        assert_eq!(decode::<ServerMessage>(&packet).unwrap(), msg);
    }

    #[test]
    fn input_seq_and_frame_timing_round_trip() {
        let input = ClientMessage::with_seq(
            client_message::Msg::Raw(RawInput {
                pane_id: "7".into(),
                data: Bytes::from_static(b"ls\n"),
            }),
            42,
        );
        let decoded = decode::<ClientMessage>(&encode(&input)).unwrap();
        assert_eq!(decoded.seq, 42);
        assert_eq!(decoded, input);

        let timing = FrameTiming {
            wait_us: 1,
            parse_us: 2,
            build_us: 3,
            encode_us: 4,
            output_bytes: 5,
            reads: 6,
            input_us: u32::MAX,
        };
        let mut msg = frame(40);
        if let Some(server_message::Msg::Frame(frame)) = &mut msg.msg {
            frame.last_input_seq = 42;
            frame.timing = Some(timing);
        }
        let decoded = decode::<ServerMessage>(&encode(&msg)).unwrap();
        let Some(server_message::Msg::Frame(frame)) = &decoded.msg else {
            panic!("not a frame: {decoded:?}");
        };
        assert_eq!(frame.last_input_seq, 42);
        assert_eq!(frame.timing, Some(timing));
        assert_eq!(decoded, msg);
    }

    #[test]
    fn a_message_without_seq_reads_as_zero() {
        let packet = encode(&ClientMessage::from(client_message::Msg::Ping(Ping {
            nonce: 1,
        })));
        assert_eq!(decode::<ClientMessage>(&packet).unwrap().seq, 0);
    }

    #[test]
    fn rejects_garbage() {
        assert!(matches!(
            decode::<ServerMessage>(&[]),
            Err(DecodeError::Empty)
        ));
        assert!(matches!(
            decode::<ServerMessage>(&[9, 1, 2]),
            Err(DecodeError::UnknownFlag(9))
        ));
    }
}

pub mod input;
