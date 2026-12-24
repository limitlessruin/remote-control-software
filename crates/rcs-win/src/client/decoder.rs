use anyhow::{Context, Result};
use std::ptr;
use windows::core::{GUID, Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264DecoderMFT, ICodecAPI, IMFMediaType, IMFSample, IMFTransform, MFCreateMediaType,
    MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFVideoFormat_H264,
    MFVideoFormat_NV12, MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE,
    MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE, MFSTARTUP_NOSOCKET, MF_VERSION,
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
                let _ = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(true));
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

        let taken_sample = std::mem::ManuallyDrop::into_inner(output_buffers[0].pSample.clone());
        let _ = std::mem::ManuallyDrop::into_inner(output_buffers[0].pEvents.clone());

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
            width: self.width,
            height: self.height,
            bgra: self.bgra_buf.clone(),
        }))
    }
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
