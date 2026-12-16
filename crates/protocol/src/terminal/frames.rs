//! The terminal stream between the controller and an agent daemon: its own vsock connection per
//! attached terminal, so bulk bytes never ride the agent daemon API's connection.
//!
//! The connection starts as the agent daemon API: `hello` with the `terminal` role
//! ([`crate::agentd::ClientRole::Terminal`]), then `terminal.attach {id}`. After its result the
//! connection carries frames in both directions until either side closes it: a kind byte, the
//! payload length (`u32`, big-endian, at most [`MAX_PAYLOAD`]) and the payload. A peer skips
//! frames of a kind it doesn't know.
//!
//! **To the agent daemon**, [`ToAgentd`]:
//! - `input` (`0x01`): bytes typed into the terminal;
//! - `resize` (`0x02`): `cols` and `rows`, each a big-endian `u16`.
//!
//! **From the agent daemon**, [`FromAgentd`]:
//! - `output` (`0x81`): terminal output. The stream starts with a replay of the terminal's
//!   recent output; a chunk may split escape sequences and UTF-8 characters;
//! - `reset` (`0x82`): the stream fell behind the terminal's scrollback: what follows is its
//!   recent output again, so the client clears its screen first;
//! - `exit` (`0x83`, JSON [`TerminalExit`]): the shell exited; the agent daemon closes the
//!   connection after it.

use serde::{Deserialize, Serialize};

/// The largest frame payload.
pub const MAX_PAYLOAD: usize = 1 << 20;

/// The frame header: kind and payload length.
const HEADER: usize = 5;

const INPUT: u8 = 0x01;
const RESIZE: u8 = 0x02;
const OUTPUT: u8 = 0x81;
const RESET: u8 = 0x82;
const EXIT: u8 = 0x83;

/// A frame from the controller to the agent daemon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToAgentd {
    /// Bytes to type into the terminal.
    Input(Vec<u8>),
    /// A new terminal size.
    Resize {
        /// Columns.
        cols: u16,
        /// Rows.
        rows: u16,
    },
    /// A frame kind this build doesn't know (skipped).
    Unknown(u8),
}

/// A frame from the agent daemon to the controller.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromAgentd {
    /// Terminal output.
    Output(Vec<u8>),
    /// Clear the screen: the recent output follows again.
    Reset,
    /// The shell exited.
    Exit(TerminalExit),
    /// A frame kind this build doesn't know (skipped).
    Unknown(u8),
}

/// How a terminal's shell ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalExit {
    /// Its exit code, when it exited.
    pub code: Option<i32>,
    /// The signal that ended it, when one did.
    pub signal: Option<i32>,
}

impl TerminalExit {
    /// A one-line description: "exited", "exited with code 2", "ended by signal 9".
    pub fn describe(&self) -> String {
        match (self.code, self.signal) {
            (Some(0), _) => "exited".to_owned(),
            (Some(code), _) => format!("exited with code {code}"),
            (None, Some(signal)) => format!("ended by signal {signal}"),
            (None, None) => "ended".to_owned(),
        }
    }
}

/// A malformed frame stream.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FrameError {
    /// A frame announced more than [`MAX_PAYLOAD`] bytes.
    #[error("terminal frame of {0} bytes is too large")]
    TooLarge(usize),
    /// A known frame kind with a payload that doesn't fit it.
    #[error("malformed terminal frame of kind {0:#04x}")]
    Malformed(u8),
}

/// A frame that can be encoded and decoded.
pub trait Frame: Sized {
    /// The frame's bytes: header and payload. Panics if the payload exceeds [`MAX_PAYLOAD`]
    /// (callers chunk input and output below it).
    fn encode(&self) -> Vec<u8>;
    /// Decodes a frame of `kind` from its payload.
    fn decode(kind: u8, payload: &[u8]) -> Result<Self, FrameError>;
}

fn frame(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    let len: usize = parts.iter().map(|p| p.len()).sum();
    assert!(len <= MAX_PAYLOAD, "terminal frame payload of {len} bytes");
    let mut out = Vec::with_capacity(HEADER + len);
    out.push(kind);
    out.extend_from_slice(&u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
    for part in parts {
        out.extend_from_slice(part);
    }
    out
}

impl Frame for ToAgentd {
    fn encode(&self) -> Vec<u8> {
        match self {
            ToAgentd::Input(data) => frame(INPUT, &[data]),
            ToAgentd::Resize { cols, rows } => {
                frame(RESIZE, &[&cols.to_be_bytes(), &rows.to_be_bytes()])
            }
            ToAgentd::Unknown(kind) => frame(*kind, &[]),
        }
    }

    fn decode(kind: u8, payload: &[u8]) -> Result<Self, FrameError> {
        Ok(match kind {
            INPUT => ToAgentd::Input(payload.to_vec()),
            RESIZE => match payload {
                [c0, c1, r0, r1] => ToAgentd::Resize {
                    cols: u16::from_be_bytes([*c0, *c1]),
                    rows: u16::from_be_bytes([*r0, *r1]),
                },
                _ => return Err(FrameError::Malformed(kind)),
            },
            other => ToAgentd::Unknown(other),
        })
    }
}

impl Frame for FromAgentd {
    fn encode(&self) -> Vec<u8> {
        match self {
            FromAgentd::Output(data) => frame(OUTPUT, &[data]),
            FromAgentd::Reset => frame(RESET, &[]),
            FromAgentd::Exit(exit) => {
                let json = serde_json::to_vec(exit).unwrap_or_default();
                frame(EXIT, &[&json])
            }
            FromAgentd::Unknown(kind) => frame(*kind, &[]),
        }
    }

    fn decode(kind: u8, payload: &[u8]) -> Result<Self, FrameError> {
        Ok(match kind {
            OUTPUT => FromAgentd::Output(payload.to_vec()),
            RESET => FromAgentd::Reset,
            EXIT => FromAgentd::Exit(
                serde_json::from_slice(payload).map_err(|_| FrameError::Malformed(kind))?,
            ),
            other => FromAgentd::Unknown(other),
        })
    }
}

/// Splits a byte stream into frames.
#[derive(Debug, Default)]
pub struct Decoder {
    buf: Vec<u8>,
}

impl Decoder {
    /// Appends bytes read from the stream.
    pub fn push(&mut self, bytes: &[u8]) {
        self.buf.extend_from_slice(bytes);
    }

    /// The next complete frame, if one is buffered.
    pub fn next_frame<F: Frame>(&mut self) -> Result<Option<F>, FrameError> {
        let Some((&kind, rest)) = self.buf.split_first() else {
            return Ok(None);
        };
        let Some(len) = rest.first_chunk::<4>() else {
            return Ok(None);
        };
        let len = u32::from_be_bytes(*len) as usize;
        if len > MAX_PAYLOAD {
            return Err(FrameError::TooLarge(len));
        }
        if self.buf.len() < HEADER + len {
            return Ok(None);
        }
        let frame = F::decode(kind, &self.buf[HEADER..HEADER + len]);
        self.buf.drain(..HEADER + len);
        frame.map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<F: Frame + PartialEq + std::fmt::Debug>(frames: &[F]) {
        let bytes: Vec<u8> = frames.iter().flat_map(Frame::encode).collect();
        // Every split point: frames come out whole and in order.
        for split in 0..=bytes.len() {
            let mut decoder = Decoder::default();
            let mut out = Vec::new();
            for part in [&bytes[..split], &bytes[split..]] {
                decoder.push(part);
                while let Some(frame) = decoder.next_frame::<F>().unwrap() {
                    out.push(frame);
                }
            }
            assert_eq!(out, frames, "split at {split}");
        }
    }

    #[test]
    fn frames_round_trip_across_any_split() {
        round_trip(&[
            ToAgentd::Input(b"ls\r".to_vec()),
            ToAgentd::Resize { cols: 300, rows: 2 },
            ToAgentd::Input(Vec::new()),
        ]);
        round_trip(&[
            FromAgentd::Output(b"\x1b[2mhi\xff".to_vec()),
            FromAgentd::Reset,
            FromAgentd::Exit(TerminalExit {
                code: Some(0),
                signal: None,
            }),
        ]);
    }

    #[test]
    fn the_wire_format_is_kind_length_payload() {
        assert_eq!(
            ToAgentd::Resize { cols: 80, rows: 24 }.encode(),
            [2, 0, 0, 0, 4, 0, 80, 0, 24]
        );
        assert_eq!(
            FromAgentd::Output(b"x".to_vec()).encode(),
            [0x81, 0, 0, 0, 1, b'x']
        );
        let exit = FromAgentd::Exit(TerminalExit {
            code: None,
            signal: Some(9),
        })
        .encode();
        assert_eq!(&exit[5..], br#"{"code":null,"signal":9}"#);
    }

    #[test]
    fn unknown_kinds_are_skipped_and_bad_frames_rejected() {
        let mut decoder = Decoder::default();
        decoder.push(&[0x7f, 0, 0, 0, 2, 1, 2]);
        decoder.push(&ToAgentd::Input(b"a".to_vec()).encode());
        assert_eq!(
            decoder.next_frame::<ToAgentd>(),
            Ok(Some(ToAgentd::Unknown(0x7f)))
        );
        assert_eq!(
            decoder.next_frame::<ToAgentd>(),
            Ok(Some(ToAgentd::Input(b"a".to_vec())))
        );
        assert_eq!(decoder.next_frame::<ToAgentd>(), Ok(None));

        let mut decoder = Decoder::default();
        decoder.push(&[RESIZE, 0, 0, 0, 1, 9]);
        assert_eq!(
            decoder.next_frame::<ToAgentd>(),
            Err(FrameError::Malformed(RESIZE))
        );

        let mut decoder = Decoder::default();
        decoder.push(&[INPUT, 0xff, 0xff, 0xff, 0xff]);
        assert!(matches!(
            decoder.next_frame::<ToAgentd>(),
            Err(FrameError::TooLarge(_))
        ));
    }

    #[test]
    fn exits_describe_themselves() {
        let exit = |code, signal| TerminalExit { code, signal }.describe();
        assert_eq!(exit(Some(0), None), "exited");
        assert_eq!(exit(Some(2), None), "exited with code 2");
        assert_eq!(exit(None, Some(9)), "ended by signal 9");
        assert_eq!(exit(None, None), "ended");
    }
}
