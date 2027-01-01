use anyhow::{Context, Result};
use std::ptr;
use windows::core::{GUID, Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, ICodecAPI, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFVideoFormat_H264,
    MFVideoFormat_NV12, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_FRAME_SIZE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFSTARTUP_NOSOCKET, MF_VERSION,
    MFMediaType_Video,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

const CODECAPI_AV_LOW_LATENCY_MODE: GUID =
    GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);

pub struct DecodedFrame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

pub struct MfH264Decoder {
    mft: IMFTransform,
    width: u32,
    height: u32,
    provides_samples: bool,
    bgra_buf: Vec<u8>,
    /// The part of the decoded picture to show. Coded sizes are multiples of 16, so 1080 lines come as 1088.
    visible: (u32, u32),
}

impl MfH264Decoder {
    pub fn new(width: u32, height: u32) -> Result<Self> {
        let width = width & !1;
        let height = height & !1;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup failed")?;
            let mft: IMFTransform =
                CoCreateInstance(&CLSID_MSH264DecoderMFT, None, CLSCTX_INPROC_SERVER)
                    .context("CoCreateInstance(CLSID_MSH264DecoderMFT) failed")?;

            if let Ok(api) = mft.cast::<ICodecAPI>() {
                // Only a VT_UI4 is accepted here. Without this mode, pictures are held back.
                if let Err(err) = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(1u32)) {
                    tracing::warn!("The H.264 decoder will delay pictures: {err}");
                }
            }

            let in_type: IMFMediaType = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, ((width as u64) << 32) | (height as u64))?;
            mft.SetInputType(0, &in_type, 0)
                .context("SetInputType(H264) failed")?;

            Self::select_nv12_output(&mft)?;

            let info = mft.GetOutputStreamInfo(0)?;
            let provides_samples =
                (info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                mft,
                width,
                height,
                provides_samples,
                bgra_buf: vec![0u8; (width * height * 4) as usize],
                visible: (width, height),
            })
        }
    }

    unsafe fn select_nv12_output(mft: &IMFTransform) -> Result<()> {
        let mut idx = 0u32;
        loop {
            match mft.GetOutputAvailableType(0, idx) {
                Ok(mt) => {
                    if let Ok(sub) = mt.GetGUID(&MF_MT_SUBTYPE) {
                        if sub == MFVideoFormat_NV12 {
                            mft.SetOutputType(0, &mt, 0)?;
                            return Ok(());
                        }
                    }
                    idx += 1;
                }
                Err(_) => break,
            }
        }
        let out_type = MFCreateMediaType()?;
        out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
        mft.SetOutputType(0, &out_type, 0)?;
        Ok(())
    }

    pub fn decode(&mut self, annex_b: &[u8]) -> Result<Option<DecodedFrame>> {
        if annex_b.is_empty() {
            return Ok(None);
        }
        unsafe {
            let buffer = MFCreateMemoryBuffer(annex_b.len() as u32)?;
            let mut ptr_out: *mut u8 = ptr::null_mut();
            buffer.Lock(&mut ptr_out, None, None)?;
            ptr::copy_nonoverlapping(annex_b.as_ptr(), ptr_out, annex_b.len());
            buffer.Unlock()?;
            buffer.SetCurrentLength(annex_b.len() as u32)?;

            let sample: IMFSample = MFCreateSample()?;
            sample.AddBuffer(&buffer)?;
            let _ = self.mft.ProcessInput(0, &sample, 0);

            let mut latest: Option<DecodedFrame> = None;
            for _ in 0..4 {
                match self.pull_one()? {
                    PullResult::Frame(f) => latest = Some(f),
                    PullResult::StreamChange => {
                        Self::select_nv12_output(&self.mft)?;
                        if let Ok(mt) = self.mft.GetOutputCurrentType(0) {
                            if let Ok(sz) = mt.GetUINT64(&MF_MT_FRAME_SIZE) {
                                let w = (sz >> 32) as u32;
                                let h = (sz & 0xFFFF_FFFF) as u32;
                                if w > 0 && h > 0 {
                                    self.width = w;
                                    self.height = h;
                                    self.bgra_buf.resize((w * h * 4) as usize, 0);
                                    self.visible = visible_size(&mt).map_or((w, h), |(vw, vh)| (vw.min(w), vh.min(h)));
                                }
                            }
                        }
                    }
                    PullResult::NeedMoreInput => break,
                }
            }
            Ok(latest)
        }
    }

    unsafe fn pull_one(&mut self) -> Result<PullResult> {
        let mut out_sample = None;
        if !self.provides_samples {
            let buf = MFCreateMemoryBuffer((self.width * self.height * 3 / 2).max(65536))?;
            let s = MFCreateSample()?;
            s.AddBuffer(&buf)?;
            out_sample = Some(s);
        }

        let mut output_buffers = [MFT_OUTPUT_DATA_BUFFER {
            dwStreamID: 0,
            pSample: std::mem::ManuallyDrop::new(out_sample),
            dwStatus: 0,
            pEvents: std::mem::ManuallyDrop::new(None),
        }];
        let mut status = 0u32;
        let hr = self.mft.ProcessOutput(0, &mut output_buffers, &mut status);

        let taken_sample = std::mem::ManuallyDrop::take(&mut output_buffers[0].pSample);
        let _ = std::mem::ManuallyDrop::take(&mut output_buffers[0].pEvents);

        if let Err(err) = hr {
            if err.code() == MF_E_TRANSFORM_NEED_MORE_INPUT {
                return Ok(PullResult::NeedMoreInput);
            }
            if err.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                return Ok(PullResult::StreamChange);
            }
            return Err(err.into());
        }

        let Some(sample) = taken_sample else {
            return Ok(PullResult::NeedMoreInput);
        };
        let contiguous = sample.ConvertToContiguousBuffer()?;
        let mut data_ptr: *mut u8 = ptr::null_mut();
        let mut cur_len = 0u32;
        contiguous.Lock(&mut data_ptr, None, Some(&mut cur_len))?;
        let nv12 = std::slice::from_raw_parts(data_ptr, cur_len as usize);

        let w = self.width as usize;
        let h = self.height as usize;
        let needed = w * h * 3 / 2;
        if nv12.len() >= needed {
            self.bgra_buf.resize(w * h * 4, 0);
            nv12_to_bgra(nv12, w, h, &mut self.bgra_buf);
        }
        contiguous.Unlock()?;

        Ok(PullResult::Frame(DecodedFrame {
            width: self.visible.0,
            height: self.visible.1,
            bgra: crop(&self.bgra_buf, self.width as usize, self.visible),
        }))
    }
}

/// Reads the size from an `MFVideoArea`: two offsets of 4 bytes, then width and height.
unsafe fn visible_size(mt: &IMFMediaType) -> Option<(u32, u32)> {
    let mut area = [0u8; 16];
    mt.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, &mut area, None).ok()?;
    let number = |at: usize| u32::from_le_bytes([area[at], area[at + 1], area[at + 2], area[at + 3]]);
    Some((number(8), number(12))).filter(|&(w, h)| w > 0 && h > 0)
}

fn crop(bgra: &[u8], width: usize, (w, h): (u32, u32)) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    if w == width {
        return bgra[..w * h * 4].to_vec();
    }
    bgra.chunks_exact(width * 4).take(h).flat_map(|row| &row[..w * 4]).copied().collect()
}

enum PullResult {
    Frame(DecodedFrame),
    StreamChange,
    NeedMoreInput,
}

impl Drop for MfH264Decoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
        }
    }
}

/// Fast integer NV12 -> BGRA conversion.
pub fn nv12_to_bgra(nv12: &[u8], w: usize, h: usize, bgra: &mut [u8]) {
    let y_size = w * h;
    let y_plane = &nv12[..y_size];
    let uv_plane = &nv12[y_size..];

    for row in 0..h {
        let y_row = &y_plane[row * w..(row + 1) * w];
        let uv_row = &uv_plane[(row / 2) * w..(row / 2 + 1) * w];
        let out_row = &mut bgra[row * w * 4..(row + 1) * w * 4];

        for col in 0..w {
            let y = (y_row[col] as i32 - 16).max(0);
            let uv_idx = col & !1;
            let u = uv_row[uv_idx] as i32 - 128;
            let v = uv_row[uv_idx + 1] as i32 - 128;

            let c = 298 * y;
            let r = ((c + 409 * v + 128) >> 8).clamp(0, 255) as u8;
            let g = ((c - 100 * u - 208 * v + 128) >> 8).clamp(0, 255) as u8;
            let b = ((c + 516 * u + 128) >> 8).clamp(0, 255) as u8;

            let p = col * 4;
            out_row[p] = b;
            out_row[p + 1] = g;
            out_row[p + 2] = r;
            out_row[p + 3] = 255;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{crop, MfH264Decoder};
    use crate::host::encoder::MfH264Encoder;

    #[test]
    fn crop_drops_the_padding() {
        let picture: Vec<u8> = (0..4 * 3 * 4).collect();
        assert_eq!(crop(&picture, 4, (4, 2)), picture[..32]);
        assert_eq!(crop(&picture, 4, (2, 2)), [&picture[..8], &picture[16..24]].concat());
    }

    /// The host changes the size while the stream runs, and the client keeps its decoder.
    #[test]
    fn the_decoder_follows_a_new_size() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let (w, h) = (1920u32, 1080u32);
        let mut decoder = MfH264Decoder::new(w, h).unwrap();
        let screen = [40u8, 160, 90, 255].repeat((w * h) as usize);
        for (w2, h2) in [(1920, 1080), (1280, 720), (1920, 1080), (1280, 720)] {
            let mut encoder = MfH264Encoder::new(w2, h2, 60, 8000).unwrap();
            let mut shown = None;
            for n in 0..30 {
                for frame in encoder.encode_bgra(&screen, w, h, n == 0).unwrap() {
                    if let Some(picture) = decoder.decode(&frame.data).unwrap() {
                        shown = Some(picture);
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let shown = shown.expect("no picture");
            assert_eq!((shown.width, shown.height), (w2, h2));
            assert_eq!(shown.bgra.len(), (w2 * h2 * 4) as usize);
            let middle = ((h2 / 2 * w2 + w2 / 2) * 4) as usize;
            for (got, want) in shown.bgra[middle..middle + 3].iter().zip([40i32, 160, 90]) {
                assert!((i32::from(*got) - want).abs() < 14, "{:?}", &shown.bgra[middle..middle + 4]);
            }
        }
    }

    #[test]
    fn encoders_are_given_back() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        let picture = vec![90; 1280 * 720 * 4];
        for i in 0..20 {
            let mut encoder = crate::host::encoder::MfH264Encoder::new(1280, 720, 60, 4_000)
                .unwrap_or_else(|err| panic!("encoder {i}: {err:#}"));
            for n in 0..3 {
                encoder.encode_bgra(&picture, 1280, 720, n == 0).unwrap();
            }
        }
    }

    /// Odd sizes once came out as noise although every size was reported right.
    #[test]
    fn pictures_survive_sizes_of_any_width() {
        unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        }
        for (w, h) in [(2072u32, 1440u32), (2080, 1440), (1366, 768), (1554, 1080), (2560, 1178)] {
            // Bright in the left half and in the lower half.
            let picture: Vec<u8> = (0..h).flat_map(|y| (0..w).flat_map(move |x| {
                [if x < w / 2 { 220 } else { 30 }, 128, if y < h / 2 { 30 } else { 220 }, 255]
            })).collect();
            let mut encoder = crate::host::encoder::MfH264Encoder::new(w, h, 60, 12_000)
                .unwrap_or_else(|err| panic!("{w}x{h}: {err:#}"));
            let mut decoder = MfH264Decoder::new(1920, 1080).unwrap();
            let mut shown = None;
            for i in 0..30 {
                if shown.is_some() { break }
                for frame in encoder.encode_bgra(&picture, w, h, i == 0).unwrap() {
                    if let Some(decoded) = decoder.decode(&frame.data).unwrap() { shown = Some(decoded) }
                }
            }
            let shown = shown.expect("no picture");
            assert!(shown.width.abs_diff(w) < 16 && shown.height.abs_diff(h) < 2, "{}x{}", shown.width, shown.height);
            for (x, y) in [(1, 1), (3, 1), (1, 3), (3, 3)] {
                let at = ((shown.height * y / 4 * shown.width + shown.width * x / 4) * 4) as usize;
                let (blue, red) = (shown.bgra[at], shown.bgra[at + 2]);
                assert_eq!((blue > 128, red > 128), (x == 1, y == 3), "{w}x{h} at {x},{y}: {blue} {red}");
            }
        }
    }
}
