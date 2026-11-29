//! Bridge protocol between the host and an adapter that runs libOBD2.
//!
//! Wire format: every message is `COBS(payload ‖ crc16_le(payload)) ‖ 0x00`,
//! where `payload = [type, seq, body...]`. The CRC is CRC-16/CCITT-FALSE.
//!
//! | type | name        | body                                                      |
//! |------|-------------|-----------------------------------------------------------|
//! | 0x01 | HELLO       | -                                                         |
//! | 0x02 | CONNECT     | protocol (0 = ISO 9141-2, 1 = DS2)                        |
//! | 0x03 | SERVICE     | libobd2_sid_t (u8)                                        |
//! | 0x04 | DS2_RAW     | ecu address, payload...                                   |
//! | 0x05 | DISCONNECT  | -                                                         |
//! | 0x06 | READ_DTCS   | - (RESULT data: 3 bytes per code, mode $03 A, B, status)  |
//! | 0x07 | CLEAR_DTCS  | -                                                         |
//! | 0x81 | HELLO_ACK   | fw major, fw minor, protocol mask, service mask u16 LE, name |
//! | 0x82 | RESULT      | response u16 LE, timeout u16 LE, data...                  |
//! | 0x90 | FRAME_TAP   | dir (0 tx, 1 rx, 2 pulse), t_ms u32 LE, byte, rx error    |
//! | 0x91 | LOG         | UTF-8 text                                                |
//!
//! Service mask bit n is `libobd2_sid_t` n; bit 15 ([`SERVICE_MASK_DTC`]) means
//! the adapter can read and clear the fault memory.
//!
//! Every request gets exactly one HELLO_ACK or RESULT with the same `seq`.
//! FRAME_TAP and LOG may arrive at any time (`seq` 0).
//! The firmware side lives in libOBD2 (`include/bridge_proto.h`).

use crate::line::{Dir, RxError, TapEvent};
use crate::{DiagError, ObdStatus, Result};
use std::time::Duration;

/// HELLO_ACK service-mask bit: READ_DTCS / CLEAR_DTCS are supported.
pub const SERVICE_MASK_DTC: u16 = 1 << 15;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Hello,
    Connect { protocol: u8 },
    Service { sid: u8 },
    Ds2Raw { addr: u8, payload: Vec<u8> },
    Disconnect,
    ReadDtcs,
    ClearDtcs,
    HelloAck { fw: (u8, u8), protocols: u8, services: u16, name: String },
    Result { status: ObdStatus, data: Vec<u8> },
    FrameTap(TapEvent),
    Log(String),
}

impl Message {
    fn kind(&self) -> u8 {
        match self {
            Message::Hello => 0x01,
            Message::Connect { .. } => 0x02,
            Message::Service { .. } => 0x03,
            Message::Ds2Raw { .. } => 0x04,
            Message::Disconnect => 0x05,
            Message::ReadDtcs => 0x06,
            Message::ClearDtcs => 0x07,
            Message::HelloAck { .. } => 0x81,
            Message::Result { .. } => 0x82,
            Message::FrameTap(_) => 0x90,
            Message::Log(_) => 0x91,
        }
    }

    /// Encodes into a complete wire frame, delimiter included.
    pub fn encode(&self, seq: u8) -> Vec<u8> {
        let mut p = vec![self.kind(), seq];
        match self {
            Message::Hello | Message::Disconnect | Message::ReadDtcs | Message::ClearDtcs => {}
            Message::Connect { protocol } => p.push(*protocol),
            Message::Service { sid } => p.push(*sid),
            Message::Ds2Raw { addr, payload } => {
                p.push(*addr);
                p.extend_from_slice(payload);
            }
            Message::HelloAck { fw, protocols, services, name } => {
                p.extend_from_slice(&[fw.0, fw.1, *protocols]);
                p.extend_from_slice(&services.to_le_bytes());
                p.extend_from_slice(name.as_bytes());
            }
            Message::Result { status, data } => {
                p.extend_from_slice(&status.response.to_le_bytes());
                p.extend_from_slice(&status.timeout.to_le_bytes());
                p.extend_from_slice(data);
            }
            Message::FrameTap(ev) => {
                p.push(match ev.dir {
                    Dir::Tx => 0,
                    Dir::Rx => 1,
                    Dir::Pulse => 2,
                });
                p.extend_from_slice(&(ev.at.as_millis() as u32).to_le_bytes());
                p.push(ev.byte);
                p.push(match ev.error {
                    None => 0,
                    Some(RxError::Parity) => 1,
                    Some(RxError::Framing) => 2,
                    Some(RxError::Overrun) => 3,
                    Some(RxError::Noise) => 4,
                });
            }
            Message::Log(s) => p.extend_from_slice(s.as_bytes()),
        }
        let crc = crc16(&p);
        p.extend_from_slice(&crc.to_le_bytes());
        let mut out = cobs_encode(&p);
        out.push(0);
        out
    }

    /// Decodes one frame (without the 0x00 delimiter). Returns `(seq, message)`.
    pub fn decode(frame: &[u8]) -> Result<(u8, Message)> {
        let bad = |m: &str| DiagError::Protocol(m.to_string());
        let p = cobs_decode(frame).ok_or_else(|| bad("bad COBS frame"))?;
        if p.len() < 4 {
            return Err(bad("frame too short"));
        }
        let (body, crc) = p.split_at(p.len() - 2);
        if crc16(body).to_le_bytes() != [crc[0], crc[1]] {
            return Err(bad("CRC mismatch"));
        }
        let (kind, seq, b) = (body[0], body[1], &body[2..]);
        let need = |n: usize| if b.len() >= n { Ok(()) } else { Err(bad("body too short")) };
        let msg = match kind {
            0x01 => Message::Hello,
            0x02 => {
                need(1)?;
                Message::Connect { protocol: b[0] }
            }
            0x03 => {
                need(1)?;
                Message::Service { sid: b[0] }
            }
            0x04 => {
                need(1)?;
                Message::Ds2Raw { addr: b[0], payload: b[1..].to_vec() }
            }
            0x05 => Message::Disconnect,
            0x06 => Message::ReadDtcs,
            0x07 => Message::ClearDtcs,
            0x81 => {
                need(5)?;
                Message::HelloAck {
                    fw: (b[0], b[1]),
                    protocols: b[2],
                    services: u16::from_le_bytes([b[3], b[4]]),
                    name: String::from_utf8_lossy(&b[5..]).into_owned(),
                }
            }
            0x82 => {
                need(4)?;
                Message::Result {
                    status: ObdStatus {
                        response: u16::from_le_bytes([b[0], b[1]]),
                        timeout: u16::from_le_bytes([b[2], b[3]]),
                    },
                    data: b[4..].to_vec(),
                }
            }
            0x90 => {
                need(7)?;
                Message::FrameTap(TapEvent {
                    dir: match b[0] {
                        0 => Dir::Tx,
                        1 => Dir::Rx,
                        _ => Dir::Pulse,
                    },
                    at: Duration::from_millis(u32::from_le_bytes([b[1], b[2], b[3], b[4]]) as u64),
                    byte: b[5],
                    error: match b[6] {
                        1 => Some(RxError::Parity),
                        2 => Some(RxError::Framing),
                        3 => Some(RxError::Overrun),
                        4 => Some(RxError::Noise),
                        _ => None,
                    },
                })
            }
            0x91 => Message::Log(String::from_utf8_lossy(b).into_owned()),
            k => return Err(DiagError::Protocol(format!("unknown message type 0x{k:02X}"))),
        };
        Ok((seq, msg))
    }
}

/// Splits a byte stream into frames at 0x00 delimiters.
#[derive(Default)]
pub struct Deframer {
    buf: Vec<u8>,
}

impl Deframer {
    /// Feeds bytes; returns the complete frames they finish.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut frames = Vec::new();
        for &b in bytes {
            if b == 0 {
                if !self.buf.is_empty() {
                    frames.push(std::mem::take(&mut self.buf));
                }
            } else if self.buf.len() < 1024 {
                self.buf.push(b);
            }
        }
        frames
    }
}

pub fn crc16(data: &[u8]) -> u16 {
    let mut crc: u16 = 0xFFFF;
    for &b in data {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 { (crc << 1) ^ 0x1021 } else { crc << 1 };
        }
    }
    crc
}

pub fn cobs_encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 254 + 2);
    let mut code_idx = 0;
    out.push(0);
    let mut code: u8 = 1;
    for &b in data {
        if b == 0 {
            out[code_idx] = code;
            code_idx = out.len();
            out.push(0);
            code = 1;
        } else {
            out.push(b);
            code += 1;
            if code == 0xFF {
                out[code_idx] = code;
                code_idx = out.len();
                out.push(0);
                code = 1;
            }
        }
    }
    out[code_idx] = code;
    out
}

pub fn cobs_decode(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        let code = data[i] as usize;
        if code == 0 || i + code > data.len() {
            return None;
        }
        out.extend_from_slice(&data[i + 1..i + code]);
        i += code;
        if code < 0xFF && i < data.len() {
            out.push(0);
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc_matches_ccitt_false_check_value() {
        assert_eq!(crc16(b"123456789"), 0x29B1);
    }

    #[test]
    fn cobs_round_trips() {
        for data in [vec![], vec![0], vec![0, 0], vec![1, 2, 0, 3], (1..=255u8).collect(), vec![0x11; 600]] {
            let enc = cobs_encode(&data);
            assert!(!enc.contains(&0), "{data:?}");
            assert_eq!(cobs_decode(&enc).unwrap(), data);
        }
    }

    #[test]
    fn messages_round_trip_through_a_stream() {
        let msgs = [
            Message::Hello,
            Message::Connect { protocol: 1 },
            Message::Service { sid: 2 },
            Message::Ds2Raw { addr: 0x12, payload: vec![0x04, 0x00] },
            Message::ReadDtcs,
            Message::ClearDtcs,
            Message::HelloAck { fw: (0, 1), protocols: 3, services: 7, name: "stm32f4".into() },
            Message::Result { status: ObdStatus { response: 0x0301, timeout: 0 }, data: vec![0, 1, 0] },
            Message::FrameTap(TapEvent {
                at: Duration::from_millis(1234),
                dir: Dir::Rx,
                byte: 0x55,
                error: Some(RxError::Parity),
            }),
            Message::Log("hi".into()),
        ];
        let mut wire = Vec::new();
        for (i, m) in msgs.iter().enumerate() {
            wire.extend(m.encode(i as u8));
        }
        let mut d = Deframer::default();
        let frames: Vec<_> = wire.chunks(3).flat_map(|c| d.push(c)).collect();
        let back: Vec<_> = frames.iter().map(|f| Message::decode(f).unwrap()).collect();
        for (i, (seq, m)) in back.into_iter().enumerate() {
            assert_eq!(seq, i as u8);
            assert_eq!(m, msgs[i]);
        }
    }

    #[test]
    fn corrupted_frame_is_rejected() {
        let mut f = Message::Service { sid: 1 }.encode(9);
        f.pop();
        f[2] ^= 0x40;
        assert!(Message::decode(&f).is_err());
    }
}
