use bytes::{Buf, BufMut, Bytes, BytesMut};
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use thiserror::Error;

pub const PROTOCOL_VERSION: u32 = 1;
pub const ALPN_RCS: &[u8] = b"rcs/1";
/// Kept safely under WireGuard / PPPoE / mobile MTU + QUIC + 13B relay header so datagrams never fragment at IP layer.
pub const DEFAULT_MAX_FRAGMENT_PAYLOAD: usize = 1080;
pub const MEDIA_HEADER_LEN: usize = 22;

pub const MEDIA_FLAG_KEYFRAME: u8 = 0x01;
pub const MEDIA_FLAG_END_OF_FRAME: u8 = 0x02;
/// A big-endian u16 transport sequence number follows the payload.
pub const MEDIA_FLAG_SEQUENCED: u8 = 0x04;

/// Datagram kinds besides [`MediaKind`]. Receivers skip kinds they do not know.
pub const MEDIA_KIND_PADDING: u8 = 3;
pub const MEDIA_KIND_FEEDBACK: u8 = 0x10;

/// The client reports the arrival time of every sequenced datagram.
pub const FEATURE_MEDIA_FEEDBACK: u32 = 1;
/// The client can decode Opus. Other clients get PCM.
pub const FEATURE_OPUS_AUDIO: u32 = 2;
pub const FEATURE_DISPLAY_SWITCH: u32 = 4;
/// The host understands [`ControlMessage::SetMaxHeight`].
pub const FEATURE_SCALING: u32 = 8;
/// The client understands [`ControlMessage::Display`]. A host that sends it accepts
/// [`ControlMessage::SetResolution`].
pub const FEATURE_RESOLUTION: u32 = 16;
/// The host understands [`ControlMessage::Power`].
pub const FEATURE_POWER: u32 = 32;
const FEATURE_MAGIC: [u8; 4] = *b"RCSF";

/// First byte 0x01 guarantees zero collision with QUIC v1/v2 packets (whose first byte has bit 6 or bit 7 set).
pub const MAGIC_PROBE: [u8; 4] = [0x01, b'R', b'C', b'P'];
pub const MAGIC_PROBE_ACK: [u8; 4] = [0x01, b'R', b'C', b'A'];
pub const MAGIC_PUNCH: [u8; 4] = [0x01, b'R', b'C', b'H'];
pub const MAGIC_RELAY_REG: [u8; 4] = [0x01, b'R', b'C', b'R'];
pub const MAGIC_RELAY_DATA: [u8; 4] = [0x01, b'R', b'C', b'D'];

pub const RELAY_HEADER_LEN: usize = 13; // 4B magic + 8B session_id + 1B role
pub const RELAY_ROLE_HOST: u8 = 0;
pub const RELAY_ROLE_CLIENT: u8 = 1;

pub fn is_rcs_udp_control(buf: &[u8]) -> bool {
    buf.len() >= 4 && buf[0] == 0x01 && buf[1] == b'R' && buf[2] == b'C'
}

pub fn encode_probe(nonce: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&MAGIC_PROBE);
    out[4..12].copy_from_slice(&nonce.to_be_bytes());
    out
}

pub fn decode_probe(buf: &[u8]) -> Option<u64> {
    if buf.len() >= 12 && buf[0..4] == MAGIC_PROBE {
        Some(u64::from_be_bytes(buf[4..12].try_into().ok()?))
    } else {
        None
    }
}

pub fn encode_probe_ack(nonce: u64, addr: SocketAddr) -> Vec<u8> {
    let mut out = Vec::with_capacity(31);
    out.extend_from_slice(&MAGIC_PROBE_ACK);
    out.extend_from_slice(&nonce.to_be_bytes());
    match addr.ip() {
        IpAddr::V4(v4) => {
            out.push(4);
            out.extend_from_slice(&v4.octets());
        }
        IpAddr::V6(v6) => {
            out.push(6);
            out.extend_from_slice(&v6.octets());
        }
    }
    out.extend_from_slice(&addr.port().to_be_bytes());
    out
}

pub fn decode_probe_ack(buf: &[u8]) -> Option<(u64, SocketAddr)> {
    if buf.len() < 19 || buf[0..4] != MAGIC_PROBE_ACK {
        return None;
    }
    let nonce = u64::from_be_bytes(buf[4..12].try_into().ok()?);
    let ver = buf[12];
    match ver {
        4 if buf.len() >= 19 => {
            let ip = Ipv4Addr::new(buf[13], buf[14], buf[15], buf[16]);
            let port = u16::from_be_bytes([buf[17], buf[18]]);
            Some((nonce, SocketAddr::new(IpAddr::V4(ip), port)))
        }
        6 if buf.len() >= 31 => {
            let octets: [u8; 16] = buf[13..29].try_into().ok()?;
            let port = u16::from_be_bytes([buf[29], buf[30]]);
            Some((nonce, SocketAddr::new(IpAddr::V6(Ipv6Addr::from(octets)), port)))
        }
        _ => None,
    }
}

pub fn encode_punch(session_id: u64) -> [u8; 12] {
    let mut out = [0u8; 12];
    out[0..4].copy_from_slice(&MAGIC_PUNCH);
    out[4..12].copy_from_slice(&session_id.to_be_bytes());
    out
}

pub fn encode_relay_reg(session_id: u64, role: u8) -> [u8; RELAY_HEADER_LEN] {
    let mut out = [0u8; RELAY_HEADER_LEN];
    out[0..4].copy_from_slice(&MAGIC_RELAY_REG);
    out[4..12].copy_from_slice(&session_id.to_be_bytes());
    out[12] = role;
    out
}

pub fn decode_relay_reg(buf: &[u8]) -> Option<(u64, u8)> {
    if buf.len() >= RELAY_HEADER_LEN && buf[0..4] == MAGIC_RELAY_REG {
        let sid = u64::from_be_bytes(buf[4..12].try_into().ok()?);
        Some((sid, buf[12]))
    } else {
        None
    }
}

pub fn encode_relay_data(session_id: u64, role: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(RELAY_HEADER_LEN + payload.len());
    out.extend_from_slice(&MAGIC_RELAY_DATA);
    out.extend_from_slice(&session_id.to_be_bytes());
    out.push(role);
    out.extend_from_slice(payload);
    out
}

pub fn decode_relay_data(buf: &[u8]) -> Option<(u64, u8, &[u8])> {
    if buf.len() > RELAY_HEADER_LEN && buf[0..4] == MAGIC_RELAY_DATA {
        let sid = u64::from_be_bytes(buf[4..12].try_into().ok()?);
        Some((sid, buf[12], &buf[RELAY_HEADER_LEN..]))
    } else {
        None
    }
}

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
    MouseMoveAbsolute { x: f32, y: f32 },
    MouseMoveRelative { dx: i32, dy: i32 },
    MouseButton { button: MouseButton, pressed: bool },
    MouseWheel { dx: i32, dy: i32 },
    Key { hid_usage: u16, pressed: bool },
    Gamepad(GamepadState),
    NextDisplay,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PowerAction {
    Sleep,
    Restart,
}

/// What size the host's desktop should have while the client is connected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Resolution {
    Original,
    /// The shape of the client's screen, given by its width and height.
    Shape(u32, u32),
    /// One of [`DisplayInfo::sizes`].
    Listed(u32, u32),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisplayInfo {
    pub current: (u32, u32),
    /// The size the desktop goes back to.
    pub original: (u32, u32),
    /// The sizes the monitor offers, largest first.
    pub sizes: Vec<(u32, u32)>,
    /// Why the last request was not met, or not exactly.
    pub error: Option<String>,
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
    /// Superseded by `OpenTools`. Kept because the encoding numbers the variants.
    OpenSsh { protocol_version: u32, token: String },
    SshReady(Result<(), String>),
    /// Turns the connection into a tool channel. Each further stream carries one request.
    OpenTools { protocol_version: u32, token: String },
    ToolsReady(Result<(), String>),
    /// The host shrinks the picture to this height before encoding it. 0 keeps the original size.
    /// Only for hosts with [`FEATURE_SCALING`]; others end the connection.
    SetMaxHeight(u32),
    /// Only for hosts that have sent `Display`.
    SetResolution(Resolution),
    /// Only for clients with [`FEATURE_RESOLUTION`]. Sent at the start and after every change.
    Display(DisplayInfo),
    /// Only for hosts with [`FEATURE_POWER`].
    Power(PowerAction),
}

/// The size of the encoded picture: no higher than `max_height`, in the same shape, and even.
pub fn scaled_size(width: u32, height: u32, max_height: u32) -> (u32, u32) {
    if max_height == 0 || max_height >= height {
        return (width & !1, height & !1);
    }
    let scaled = (u64::from(width) * u64::from(max_height) + u64::from(height) / 2) / u64::from(height);
    (((scaled as u32 + 1) & !1).max(2), (max_height & !1).max(2))
}

impl ControlMessage {
    pub fn to_bytes(&self) -> Result<Vec<u8>, ProtocolError> {
        Ok(bincode::serialize(self)?)
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ProtocolError> {
        Ok(bincode::deserialize(bytes)?)
    }

    /// Appends feature bits behind the message. Peers that do not know them ignore the extra bytes.
    pub fn to_bytes_with_features(&self, features: u32) -> Result<Vec<u8>, ProtocolError> {
        let mut out = self.to_bytes()?;
        out.extend_from_slice(&FEATURE_MAGIC);
        out.extend_from_slice(&features.to_be_bytes());
        Ok(out)
    }

    pub fn from_bytes_with_features(bytes: &[u8]) -> Result<(Self, u32), ProtocolError> {
        let msg = Self::from_bytes(bytes)?;
        let rest = bytes.get(bincode::serialized_size(&msg)? as usize..).unwrap_or_default();
        let features = match rest.split_first_chunk::<4>() {
            Some((magic, bits)) if *magic == FEATURE_MAGIC && bits.len() >= 4 => {
                u32::from_be_bytes([bits[0], bits[1], bits[2], bits[3]])
            }
            _ => 0,
        };
        Ok((msg, features))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerInfo {
    pub device_id: String,
    pub name: String,
    pub platform: String,
    pub lan_addrs: Vec<String>,
    pub public_addr: Option<String>,
    pub quic_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum RelayMessage {
    RegisterHost {
        token: String,
        peer: PeerInfo,
    },
    Registered {
        accepted: bool,
        reason: Option<String>,
        relay_udp_port: u16,
    },
    UpdatePeerAddr {
        device_id: String,
        public_addr: Option<String>,
        lan_addrs: Vec<String>,
    },
    ListPeers {
        token: String,
    },
    PeerList {
        peers: Vec<PeerInfo>,
    },
    RequestConnect {
        token: String,
        target_device_id: String,
        client_public_addr: Option<String>,
        client_lan_addrs: Vec<String>,
    },
    ConnectOffer {
        accepted: bool,
        reason: Option<String>,
        session_id: u64,
        host_public_addr: Option<String>,
        host_lan_addrs: Vec<String>,
        relay_udp_port: u16,
    },
    IncomingConnect {
        session_id: u64,
        client_public_addr: Option<String>,
        client_lan_addrs: Vec<String>,
        relay_udp_port: u16,
    },
    Heartbeat {
        device_id: String,
    },
}

/// The reasons in `RelayMessage`. They are texts, so older apps show them as they are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RelayRefusal {
    WrongToken,
    /// Contains how long to wait.
    LockedOut(String),
    Offline { device: String },
    Busy,
    Other(String),
}

const WRONG_TOKEN: &str = "invalid token";
const LOCKED_OUT: (&str, &str) = ("中继密码错误次数过多，请在 ", "后再试");
const OFFLINE: (&str, &str) = ("device '", "' is offline");
const BUSY: &str = "relay is busy";

impl std::fmt::Display for RelayRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::WrongToken => f.write_str(WRONG_TOKEN),
            Self::LockedOut(wait) => write!(f, "{}{wait}{}", LOCKED_OUT.0, LOCKED_OUT.1),
            Self::Offline { device } => write!(f, "{}{device}{}", OFFLINE.0, OFFLINE.1),
            Self::Busy => f.write_str(BUSY),
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

impl From<&str> for RelayRefusal {
    fn from(reason: &str) -> Self {
        let inner = |(start, end): (&str, &str)| Some(reason.strip_prefix(start)?.strip_suffix(end)?.to_owned());
        if reason == WRONG_TOKEN {
            Self::WrongToken
        } else if reason == BUSY {
            Self::Busy
        } else if let Some(wait) = inner(LOCKED_OUT) {
            Self::LockedOut(wait)
        } else if let Some(device) = inner(OFFLINE) {
            Self::Offline { device }
        } else {
            Self::Other(reason.into())
        }
    }
}

const CLIENT_IP_MAGIC: [u8; 4] = *b"RCSI";

impl RelayMessage {
    /// Appends where the relay saw the client. Hosts that do not know this ignore the extra bytes.
    pub fn to_bytes_with_client_ip(&self, ip: IpAddr) -> Result<Vec<u8>, ProtocolError> {
        let mut out = bincode::serialize(self)?;
        out.extend_from_slice(&CLIENT_IP_MAGIC);
        let ip = match ip {
            IpAddr::V4(ip) => ip.to_ipv6_mapped(),
            IpAddr::V6(ip) => ip,
        };
        out.extend_from_slice(&ip.octets());
        Ok(out)
    }

    /// The address is `None` if the relay is older.
    pub fn from_bytes_with_client_ip(bytes: &[u8]) -> Result<(Self, Option<IpAddr>), ProtocolError> {
        let msg: Self = bincode::deserialize(bytes)?;
        let rest = bytes.get(bincode::serialized_size(&msg)? as usize..).unwrap_or_default();
        let ip = rest
            .strip_prefix(&CLIENT_IP_MAGIC)
            .and_then(|rest| rest.first_chunk::<16>())
            .map(|octets| IpAddr::from(*octets).to_canonical());
        Ok((msg, ip))
    }
}

/// Convert a Windows virtual-key code (VK_*) to USB HID Usage Page 0x07 code.
pub fn win_vk_to_hid(vk: u16) -> Option<u16> {
    let hid = match vk {
        0x41..=0x5A => 0x04 + (vk - 0x41),
        0x31..=0x39 => 0x1E + (vk - 0x31),
        0x30 => 0x27,
        0x0D => 0x28,
        0x1B => 0x29,
        0x08 => 0x2A,
        0x09 => 0x2B,
        0x20 => 0x2C,
        0xBD => 0x2D,
        0xBB => 0x2E,
        0xDB => 0x2F,
        0xDD => 0x30,
        0xDC => 0x31,
        0xBA => 0x33,
        0xDE => 0x34,
        0xC0 => 0x35,
        0xBC => 0x36,
        0xBE => 0x37,
        0xBF => 0x38,
        0x14 => 0x39,
        0x70..=0x7B => 0x3A + (vk - 0x70),
        0x2C => 0x46,
        0x91 => 0x47,
        0x13 => 0x48,
        0x2D => 0x49,
        0x24 => 0x4A,
        0x21 => 0x4B,
        0x2E => 0x4C,
        0x23 => 0x4D,
        0x22 => 0x4E,
        0x27 => 0x4F,
        0x25 => 0x50,
        0x28 => 0x51,
        0x26 => 0x52,
        0xA2 | 0x11 => 0xE0,
        0xA0 | 0x10 => 0xE1,
        0xA4 | 0x12 => 0xE2,
        0x5B => 0xE3,
        0xA3 => 0xE4,
        0xA1 => 0xE5,
        0xA5 => 0xE6,
        0x5C => 0xE7,
        _ => return None,
    };
    Some(hid)
}

/// Convert USB HID Usage Page 0x07 code back to Windows virtual-key code (VK_*).
pub fn hid_to_win_vk(hid: u16) -> Option<u16> {
    let vk = match hid {
        0x04..=0x1D => 0x41 + (hid - 0x04),
        0x1E..=0x26 => 0x31 + (hid - 0x1E),
        0x27 => 0x30,
        0x28 => 0x0D,
        0x29 => 0x1B,
        0x2A => 0x08,
        0x2B => 0x09,
        0x2C => 0x20,
        0x2D => 0xBD,
        0x2E => 0xBB,
        0x2F => 0xDB,
        0x30 => 0xDD,
        0x31 => 0xDC,
        0x33 => 0xBA,
        0x34 => 0xDE,
        0x35 => 0xC0,
        0x36 => 0xBC,
        0x37 => 0xBE,
        0x38 => 0xBF,
        0x39 => 0x14,
        0x3A..=0x45 => 0x70 + (hid - 0x3A),
        0x46 => 0x2C,
        0x47 => 0x91,
        0x48 => 0x13,
        0x49 => 0x2D,
        0x4A => 0x24,
        0x4B => 0x21,
        0x4C => 0x2E,
        0x4D => 0x23,
        0x4E => 0x22,
        0x4F => 0x27,
        0x50 => 0x25,
        0x51 => 0x28,
        0x52 => 0x26,
        0xE0 => 0xA2,
        0xE1 => 0xA0,
        0xE2 => 0xA4,
        0xE3 => 0x5B,
        0xE4 => 0xA3,
        0xE5 => 0xA1,
        0xE6 => 0xA5,
        0xE7 => 0x5C,
        _ => return None,
    };
    Some(vk)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scaling_keeps_the_shape_and_never_enlarges() {
        assert_eq!(scaled_size(2560, 1440, 0), (2560, 1440));
        assert_eq!(scaled_size(2560, 1440, 1080), (1920, 1080));
        assert_eq!(scaled_size(2560, 1440, 720), (1280, 720));
        assert_eq!(scaled_size(1920, 1080, 1440), (1920, 1080));
        assert_eq!(scaled_size(1710, 1107, 720), (1112, 720));
    }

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
    fn features_are_optional_in_both_directions() {
        let msg = ControlMessage::ClipboardText("hi".into());
        let extended = msg.to_bytes_with_features(FEATURE_MEDIA_FEEDBACK).unwrap();
        // An old peer reads the extended message, and a new peer reads the plain one.
        assert_eq!(ControlMessage::from_bytes(&extended).unwrap(), msg);
        assert_eq!(
            ControlMessage::from_bytes_with_features(&msg.to_bytes().unwrap()).unwrap(),
            (msg.clone(), 0)
        );
        assert_eq!(
            ControlMessage::from_bytes_with_features(&extended).unwrap(),
            (msg, FEATURE_MEDIA_FEEDBACK)
        );
    }

    #[test]
    fn relay_refusals_survive_as_texts() {
        for refusal in [
            RelayRefusal::WrongToken,
            RelayRefusal::LockedOut("30 秒".into()),
            RelayRefusal::Offline { device: "WIN-1".into() },
            RelayRefusal::Busy,
            RelayRefusal::Other("new".into()),
        ] {
            assert_eq!(RelayRefusal::from(&*refusal.to_string()), refusal);
        }
        // What relays that are in use send.
        assert_eq!(RelayRefusal::from("invalid token"), RelayRefusal::WrongToken);
        assert_eq!(RelayRefusal::from("device 'a' is offline"), RelayRefusal::Offline { device: "a".into() });
    }

    #[test]
    fn the_client_ip_is_optional_in_both_directions() {
        let msg = RelayMessage::IncomingConnect {
            session_id: 7,
            client_public_addr: Some("1.2.3.4:5".into()),
            client_lan_addrs: vec![],
            relay_udp_port: 29601,
        };
        for ip in ["203.0.113.7", "2408:1:2:3::4"] {
            let ip = ip.parse().unwrap();
            let extended = msg.to_bytes_with_client_ip(ip).unwrap();
            // What older hosts do.
            assert_eq!(bincode::deserialize::<RelayMessage>(&extended).unwrap(), msg);
            assert_eq!(RelayMessage::from_bytes_with_client_ip(&extended).unwrap(), (msg.clone(), Some(ip)));
            assert_eq!(RelayMessage::from_bytes_with_client_ip(&extended[..extended.len() - 1]).unwrap().1, None);
        }
        // What older relays send.
        let plain = bincode::serialize(&msg).unwrap();
        assert_eq!(RelayMessage::from_bytes_with_client_ip(&plain).unwrap(), (msg, None));
    }

    #[test]
    fn roundtrip_hid_vk() {
        for vk in [0x41u16, 0x5A, 0x30, 0x31, 0x0D, 0x1B, 0x20, 0x70, 0x7B, 0xA2, 0x5B] {
            let hid = win_vk_to_hid(vk).unwrap();
            assert_eq!(hid_to_win_vk(hid).unwrap(), vk);
        }
    }

    #[test]
    fn roundtrip_udp_probe_and_relay() {
        let probe = encode_probe(0x1122334455667788);
        assert!(is_rcs_udp_control(&probe));
        assert_eq!(decode_probe(&probe), Some(0x1122334455667788));

        let addr: SocketAddr = "203.0.113.42:54321".parse().unwrap();
        let ack = encode_probe_ack(99, addr);
        assert_eq!(decode_probe_ack(&ack), Some((99, addr)));

        let rdata = encode_relay_data(777, RELAY_ROLE_CLIENT, b"quic-ciphertext");
        let (sid, role, payload) = decode_relay_data(&rdata).unwrap();
        assert_eq!(sid, 777);
        assert_eq!(role, RELAY_ROLE_CLIENT);
        assert_eq!(payload, b"quic-ciphertext");
    }
}
