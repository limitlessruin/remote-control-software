use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const PROTOCOL_VERSION: u32 = 1;
pub const ALPN_RCS: &[u8] = b"rcs/1";
/// Kept safely under Tailscale/WireGuard 1280 MTU + QUIC overhead so datagrams never fragment at IP layer.
pub const DEFAULT_MAX_FRAGMENT_PAYLOAD: usize = 1100;
pub const MEDIA_HEADER_LEN: usize = 22;

pub const MEDIA_FLAG_KEYFRAME: u8 = 0x01;
pub const MEDIA_FLAG_END_OF_FRAME: u8 = 0x02;

#[derive(Debug, Error)]
pub enum ProtocolError {
    #[error("packet too short: expected at least {expected} bytes, got {actual}")]
    PacketTooShort { expected: usize, actual: usize },
    #[error("invalid media kind: {0}")]
    InvalidMediaKind(u8),
    #[error("invalid media codec: {0}")]
    InvalidMediaCodec(u8),
    #[error("invalid fragment metadata: index={index}, count={count}")]
    InvalidFragment { index: u16, count: u16 },
    #[error("payload length mismatch: header={header}, actual={actual}")]
    PayloadLengthMismatch { header: usize, actual: usize },
    #[error("serialization error: {0}")]
    Serialization(#[from] bincode::Error),
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Video = 1,
    Audio = 2,
}

impl TryFrom<u8> for MediaKind {
    type Error = ProtocolError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::Video),
            2 => Ok(Self::Audio),
            other => Err(ProtocolError::InvalidMediaKind(other)),
        }
    }
}

#[repr(u8)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaCodec {
    H264AnnexB = 1,
    HevcAnnexB = 2,
    PcmS16Le48kStereo = 10,
    Opus48kStereo = 11,
}

impl TryFrom<u8> for MediaCodec {
    type Error = ProtocolError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        match value {
            1 => Ok(Self::H264AnnexB),
            2 => Ok(Self::HevcAnnexB),
            10 => Ok(Self::PcmS16Le48kStereo),
            11 => Ok(Self::Opus48kStereo),
            other => Err(ProtocolError::InvalidMediaCodec(other)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MediaPacketHeader {
    pub kind: MediaKind,
    pub codec: MediaCodec,
    pub flags: u8,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub frag_index: u16,
    pub frag_count: u16,
    pub payload_len: u16,
}

impl MediaPacketHeader {
    pub fn is_keyframe(&self) -> bool {
        (self.flags & MEDIA_FLAG_KEYFRAME) != 0
    }

    pub fn encode_into(&self, dst: &mut BytesMut) {
        dst.put_u8(self.kind as u8);
        dst.put_u8(self.codec as u8);
        dst.put_u8(self.flags);
        dst.put_u8(0); // reserved
        dst.put_u32(self.frame_id);
        dst.put_u64(self.timestamp_us);
        dst.put_u16(self.frag_index);
        dst.put_u16(self.frag_count);
        dst.put_u16(self.payload_len);
    }

    pub fn decode(mut data: Bytes) -> Result<(Self, Bytes), ProtocolError> {
        if data.len() < MEDIA_HEADER_LEN {
            return Err(ProtocolError::PacketTooShort {
                expected: MEDIA_HEADER_LEN,
                actual: data.len(),
            });
        }
        let kind = MediaKind::try_from(data.get_u8())?;
        let codec = MediaCodec::try_from(data.get_u8())?;
        let flags = data.get_u8();
        let _reserved = data.get_u8();
        let frame_id = data.get_u32();
        let timestamp_us = data.get_u64();
        let frag_index = data.get_u16();
        let frag_count = data.get_u16();
        let payload_len = data.get_u16();

        if frag_count == 0 || frag_index >= frag_count {
            return Err(ProtocolError::InvalidFragment {
                index: frag_index,
                count: frag_count,
            });
        }
        if data.len() < payload_len as usize {
            return Err(ProtocolError::PayloadLengthMismatch {
                header: payload_len as usize,
                actual: data.len(),
            });
        }
        let payload = data.split_to(payload_len as usize);
        Ok((
            Self {
                kind,
                codec,
                flags,
                frame_id,
                timestamp_us,
                frag_index,
                frag_count,
                payload_len,
            },
            payload,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamProfile {
    Office,
    Balanced,
    Gaming,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u32,
    pub token: String,
    pub client_name: String,
    pub preferred_fps: u32,
    pub preferred_bitrate_kbps: u32,
    pub preferred_codec: MediaCodec,
    pub profile: StreamProfile,
    pub want_audio: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HelloAck {
    pub accepted: bool,
    pub reason: Option<String>,
    pub host_name: String,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_codec: MediaCodec,
    pub audio_codec: Option<MediaCodec>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
    Back,
    Forward,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct GamepadState {
    pub controller_index: u8,
    pub buttons: u16,
    pub left_trigger: u8,
    pub right_trigger: u8,
    pub left_stick_x: i16,
    pub left_stick_y: i16,
    pub right_stick_x: i16,
    pub right_stick_y: i16,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum InputEvent {
    /// Normalized [0.0, 1.0] coordinates for DPI-independent office control.
    MouseMoveAbsolute { x: f32, y: f32 },
    /// Raw unaccelerated pointer delta for FPS / 3D gaming pointer lock.
    MouseMoveRelative { dx: i32, dy: i32 },
    MouseButton { button: MouseButton, pressed: bool },
    /// Scroll delta in standard wheel ticks * 120 (Windows WHEEL_DELTA units).
    MouseWheel { dx: i32, dy: i32 },
    /// USB HID Usage Page 0x07 keyboard usage code.
    Key { hid_usage: u16, pressed: bool },
    Gamepad(GamepadState),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum ControlMessage {
    Hello(Hello),
    HelloAck(HelloAck),
    Input(InputEvent),
    ClipboardText(String),
    RequestKeyFrame,
    Ping {
        seq: u64,
        client_time_us: u64,
    },
    Pong {
        seq: u64,
        client_time_us: u64,
        server_time_us: u64,
    },
    UpdateConfig {
        fps: u32,
        bitrate_kbps: u32,
        profile: StreamProfile,
    },
}

impl ControlMessage {
    pub fn to_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(bincode::serialize(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Ok(bincode::deserialize(bytes)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub direct_addrs: Vec<String>,
    pub quic_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayMessage {
    Register {
        token: String,
        peer: PeerInfo,
    },
    Registered {
        accepted: bool,
        reason: Option<String>,
    },
    ListPeers {
        token: String,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
    Heartbeat {
        device_id: String,
    },
}

/// Convert a Windows virtual-key code (VK_*) to USB HID Usage Page 0x07 code.
pub fn win_vk_to_hid(vk: u16) -> Option<u16> {
    let hid = match vk {
        0x41..=0x5A => 0x04 + (vk - 0x41), // A-Z
        0x31..=0x39 => 0x1E + (vk - 0x31), // 1-9
        0x30 => 0x27,                      // 0
        0x0D => 0x28,                      // Enter
        0x1B => 0x29,                      // Escape
        0x08 => 0x2A,                      // Backspace
        0x09 => 0x2B,                      // Tab
        0x20 => 0x2C,                      // Space
        0xBD => 0x2D,                      // -_
        0xBB => 0x2E,                      // =+
        0xDB => 0x2F,                      // [{
        0xDD => 0x30,                      // ]}
        0xDC => 0x31,                      // \|
        0xBA => 0x33,                      // ;:
        0xDE => 0x34,                      // '"
        0xC0 => 0x35,                      // `~
        0xBC => 0x36,                      // ,<
        0xBE => 0x37,                      // .>
        0xBF => 0x38,                      // /?
        0x14 => 0x39,                      // CapsLock
        0x70..=0x7B => 0x3A + (vk - 0x70), // F1-F12
        0x2C => 0x46,                      // PrintScreen
        0x91 => 0x47,                      // ScrollLock
        0x13 => 0x48,                      // Pause
        0x2D => 0x49,                      // Insert
        0x24 => 0x4A,                      // Home
        0x21 => 0x4B,                      // PageUp
        0x2E => 0x4C,                      // Delete
        0x23 => 0x4D,                      // End
        0x22 => 0x4E,                      // PageDown
        0x27 => 0x4F,                      // RightArrow
        0x25 => 0x50,                      // LeftArrow
        0x28 => 0x51,                      // DownArrow
        0x26 => 0x52,                      // UpArrow
        0xA2 | 0x11 => 0xE0,               // Left Control
        0xA0 | 0x10 => 0xE1,               // Left Shift
        0xA4 | 0x12 => 0xE2,               // Left Alt
        0x5B => 0xE3,                      // Left GUI (Win/Cmd)
        0xA3 => 0xE4,                      // Right Control
        0xA1 => 0xE5,                      // Right Shift
        0xA5 => 0xE6,                      // Right Alt
        0x5C => 0xE7,                      // Right GUI
        _ => return None,
    };
    Some(hid)
}

/// Convert USB HID Usage Page 0x07 code back to Windows virtual-key code (VK_*).
pub fn hid_to_win_vk(hid: u16) -> Option<u16> {
    let vk = match hid {
        0x04..=0x1D => 0x41 + (hid - 0x04), // A-Z
        0x1E..=0x26 => 0x31 + (hid - 0x1E), // 1-9
        0x27 => 0x30,                       // 0
        0x28 => 0x0D,                       // Enter
        0x29 => 0x1B,                       // Escape
        0x2A => 0x08,                       // Backspace
        0x2B => 0x09,                       // Tab
        0x2C => 0x20,                       // Space
        0x2D => 0xBD,                       // -_
        0x2E => 0xBB,                       // =+
        0x2F => 0xDB,                       // [{
        0x30 => 0xDD,                       // ]}
        0x31 => 0xDC,                       // \|
        0x33 => 0xBA,                       // ;:
        0x34 => 0xDE,                       // '"
        0x35 => 0xC0,                       // `~
        0x36 => 0xBC,                       // ,<
        0x37 => 0xBE,                       // .>
        0x38 => 0xBF,                       // /?
        0x39 => 0x14,                       // CapsLock
        0x3A..=0x45 => 0x70 + (hid - 0x3A), // F1-F12
        0x46 => 0x2C,                       // PrintScreen
        0x47 => 0x91,                       // ScrollLock
        0x48 => 0x13,                       // Pause
        0x49 => 0x2D,                       // Insert
        0x4A => 0x24,                       // Home
        0x4B => 0x21,                       // PageUp
        0x4C => 0x2E,                       // Delete
        0x4D => 0x23,                       // End
        0x4E => 0x22,                       // PageDown
        0x4F => 0x27,                       // Right
        0x50 => 0x25,                       // Left
        0x51 => 0x28,                       // Down
        0x52 => 0x26,                       // Up
        0xE0 => 0xA2,                       // Left Control
        0xE1 => 0xA0,                       // Left Shift
        0xE2 => 0xA4,                       // Left Alt
        0xE3 => 0x5B,                       // Left Win
        0xE4 => 0xA3,                       // Right Control
        0xE5 => 0xA1,                       // Right Shift
        0xE6 => 0xA5,                       // Right Alt
        0xE7 => 0x5C,                       // Right Win
        _ => return None,
    };
    Some(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_media_header() {
        let header = MediaPacketHeader {
            kind: MediaKind::Video,
            codec: MediaCodec::H264AnnexB,
            flags: MEDIA_FLAG_KEYFRAME | MEDIA_FLAG_END_OF_FRAME,
            frame_id: 42,
            timestamp_us: 123_456_789,
            frag_index: 0,
            frag_count: 1,
            payload_len: 5,
        };
        let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN + 5);
        header.encode_into(&mut buf);
        buf.extend_from_slice(b"hello");
        let (decoded, payload) = MediaPacketHeader::decode(buf.freeze()).unwrap();
        assert_eq!(decoded, header);
        assert_eq!(&payload[..], b"hello");
        assert!(decoded.is_keyframe());
    }

    #[test]
    fn roundtrip_control_message() {
        let msg = ControlMessage::Input(InputEvent::MouseMoveAbsolute { x: 0.25, y: 0.75 });
        let bytes = msg.to_bytes().unwrap();
        let decoded = ControlMessage::from_bytes(&bytes).unwrap();
        assert_eq!(decoded, msg);
    }

    #[test]
    fn roundtrip_hid_vk() {
        for vk in [0x41u16, 0x5A, 0x30, 0x31, 0x0D, 0x1B, 0x20, 0x70, 0x7B, 0xA2, 0x5B] {
            let hid = win_vk_to_hid(vk).unwrap();
            assert_eq!(hid_to_win_vk(hid).unwrap(), vk);
        }
    }
}
