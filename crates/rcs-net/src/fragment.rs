use bytes::{Bytes, BytesMut};
use rcs_protocol::{
    MediaCodec, MediaKind, MediaPacketHeader, ProtocolError, DEFAULT_MAX_FRAGMENT_PAYLOAD,
    MEDIA_FLAG_END_OF_FRAME, MEDIA_FLAG_KEYFRAME, MEDIA_HEADER_LEN,
};
use std::collections::BTreeMap;

#[derive(Debug, Clone)]
pub struct ReassembledFrame {
    pub kind: MediaKind,
    pub codec: MediaCodec,
    pub is_keyframe: bool,
    pub frame_id: u32,
    pub timestamp_us: u64,
    pub data: Bytes,
}

/// Fragments a single encoded media frame into MTU-safe QUIC datagram payloads.
pub fn fragment_media_frame(
    kind: MediaKind,
    codec: MediaCodec,
    is_keyframe: bool,
    frame_id: u32,
    timestamp_us: u64,
    payload: &[u8],
    max_fragment_payload: usize,
) -> Vec<Bytes> {
    let chunk_size = max_fragment_payload.max(256).min(u16::MAX as usize);
    if payload.is_empty() {
        return Vec::new();
    }

    let chunks: Vec<&[u8]> = payload.chunks(chunk_size).collect();
    let frag_count = chunks.len();
    assert!(
        frag_count <= u16::MAX as usize,
        "media frame too large to fragment ({} bytes)",
        payload.len()
    );

    let mut out = Vec::with_capacity(frag_count);
    for (idx, chunk) in chunks.into_iter().enumerate() {
        let mut flags = 0u8;
        if is_keyframe {
            flags |= MEDIA_FLAG_KEYFRAME;
        }
        if idx + 1 == frag_count {
            flags |= MEDIA_FLAG_END_OF_FRAME;
        }
        let header = MediaPacketHeader {
            kind,
            codec,
            flags,
            frame_id,
            timestamp_us,
            frag_index: idx as u16,
            frag_count: frag_count as u16,
            payload_len: chunk.len() as u16,
        };
        let mut buf = BytesMut::with_capacity(MEDIA_HEADER_LEN + chunk.len());
        header.encode_into(&mut buf);
        buf.extend_from_slice(chunk);
        out.push(buf.freeze());
    }
    out
}

pub fn fragment_media_frame_default(
    kind: MediaKind,
    codec: MediaCodec,
    is_keyframe: bool,
    frame_id: u32,
    timestamp_us: u64,
    payload: &[u8],
) -> Vec<Bytes> {
    fragment_media_frame(
        kind,
        codec,
        is_keyframe,
        frame_id,
        timestamp_us,
        payload,
        DEFAULT_MAX_FRAGMENT_PAYLOAD,
    )
}

struct PendingFrame {
    kind: MediaKind,
    codec: MediaCodec,
    is_keyframe: bool,
    timestamp_us: u64,
    frag_count: u16,
    received: usize,
    total_bytes: usize,
    fragments: Vec<Option<Bytes>>,
}

#[derive(Debug, Default)]
pub struct ReassembleOutput {
    pub frame: Option<ReassembledFrame>,
    pub dropped_frames: u64,
}

/// Sliding-window frame reassembler with zero head-of-line blocking.
pub struct FrameReassembler {
    max_in_flight: usize,
    pending: BTreeMap<u32, PendingFrame>,
    last_completed_id: Option<u32>,
}

impl FrameReassembler {
    pub fn new(max_in_flight: usize) -> Self {
        Self {
            max_in_flight: max_in_flight.max(2),
            pending: BTreeMap::new(),
            last_completed_id: None,
        }
    }

    pub fn push_datagram(&mut self, datagram: Bytes) -> Result<ReassembleOutput, ProtocolError> {
        let (header, payload) = MediaPacketHeader::decode(datagram)?;
        let mut output = ReassembleOutput::default();

        if let Some(last) = self.last_completed_id {
            if header.frame_id <= last {
                return Ok(output);
            }
        }

        // Fast path: single-fragment frame.
        if header.frag_count == 1 {
            self.last_completed_id = Some(header.frame_id);
            output.dropped_frames += self.evict_older_than(header.frame_id);
            output.frame = Some(ReassembledFrame {
                kind: header.kind,
                codec: header.codec,
                is_keyframe: header.is_keyframe(),
                frame_id: header.frame_id,
                timestamp_us: header.timestamp_us,
                data: payload,
            });
            return Ok(output);
        }

        let entry = self
            .pending
            .entry(header.frame_id)
            .or_insert_with(|| PendingFrame {
                kind: header.kind,
                codec: header.codec,
                is_keyframe: header.is_keyframe(),
                timestamp_us: header.timestamp_us,
                frag_count: header.frag_count,
                received: 0,
                total_bytes: 0,
                fragments: vec![None; header.frag_count as usize],
            });

        let idx = header.frag_index as usize;
        if idx < entry.fragments.len() && entry.fragments[idx].is_none() {
            entry.total_bytes += payload.len();
            entry.fragments[idx] = Some(payload);
            entry.received += 1;
        }

        let completed = entry.received == entry.frag_count as usize;
        if completed {
            let pending = self.pending.remove(&header.frame_id).unwrap();
            let mut merged = BytesMut::with_capacity(pending.total_bytes);
            for frag in pending.fragments {
                if let Some(part) = frag {
                    merged.extend_from_slice(&part);
                }
            }
            self.last_completed_id = Some(header.frame_id);
            output.dropped_frames += self.evict_older_than(header.frame_id);
            output.frame = Some(ReassembledFrame {
                kind: pending.kind,
                codec: pending.codec,
                is_keyframe: pending.is_keyframe,
                frame_id: header.frame_id,
                timestamp_us: pending.timestamp_us,
                data: merged.freeze(),
            });
        } else {
            while self.pending.len() > self.max_in_flight {
                if let Some((&oldest_id, _)) = self.pending.iter().next() {
                    self.pending.remove(&oldest_id);
                    output.dropped_frames += 1;
                }
            }
        }

        Ok(output)
    }

    fn evict_older_than(&mut self, frame_id: u32) -> u64 {
        let stale: Vec<u32> = self
            .pending
            .keys()
            .copied()
            .filter(|&id| id < frame_id)
            .collect();
        let count = stale.len() as u64;
        for id in stale {
            self.pending.remove(&id);
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reassemble_out_of_order_and_drop_stale() {
        let mut reassembler = FrameReassembler::new(4);

        // Frame 1: incomplete (drop one fragment)
        let f1_payload = vec![0xAAu8; 3000];
        let f1_frags = fragment_media_frame(
            MediaKind::Video,
            MediaCodec::H264AnnexB,
            true,
            1,
            1000,
            &f1_payload,
            1100,
        );
        assert_eq!(f1_frags.len(), 3);
        assert!(reassembler.push_datagram(f1_frags[0].clone()).unwrap().frame.is_none());

        // Frame 2: complete, delivered out of order -> evicts stale Frame 1
        let f2_payload = (0..2500u32).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        let f2_frags = fragment_media_frame(
            MediaKind::Video,
            MediaCodec::H264AnnexB,
            false,
            2,
            2000,
            &f2_payload,
            1100,
        );
        assert_eq!(f2_frags.len(), 3);
        assert!(reassembler.push_datagram(f2_frags[2].clone()).unwrap().frame.is_none());
        assert!(reassembler.push_datagram(f2_frags[0].clone()).unwrap().frame.is_none());
        let res = reassembler.push_datagram(f2_frags[1].clone()).unwrap();
        assert_eq!(res.dropped_frames, 1);
        let frame = res.frame.unwrap();
        assert_eq!(frame.frame_id, 2);
        assert_eq!(&frame.data[..], &f2_payload[..]);
    }
}
