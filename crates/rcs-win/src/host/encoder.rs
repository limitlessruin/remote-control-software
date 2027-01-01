use anyhow::{Context, Result};
use std::ptr;
use windows::core::{GUID, Interface, VARIANT};
use windows::Win32::Media::MediaFoundation::{
    CLSID_MSH264EncoderMFT, IMFActivate, IMFMediaEventGenerator, IMFMediaType, IMFSample, IMFShutdown,
    IMFTransform, MFCreateMediaType, MFCreateMemoryBuffer, MFCreateSample, MFStartup, MFTEnumEx,
    MFT_CATEGORY_VIDEO_ENCODER, MFT_ENUM_FLAG_ASYNCMFT, MFT_ENUM_FLAG_HARDWARE,
    MFT_ENUM_FLAG_SORTANDFILTER, MFT_ENUM_FLAG_SYNCMFT, MFT_MESSAGE_COMMAND_FLUSH,
    MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, MFT_MESSAGE_NOTIFY_END_STREAMING, MFT_MESSAGE_NOTIFY_START_OF_STREAM,
    MFT_OUTPUT_DATA_BUFFER, MFT_OUTPUT_STREAM_PROVIDES_SAMPLES, MFT_REGISTER_TYPE_INFO,
    MFVideoFormat_H264, MFVideoFormat_NV12, MFVideoInterlace_Progressive,
    MF_E_TRANSFORM_NEED_MORE_INPUT, MF_E_TRANSFORM_STREAM_CHANGE, MF_MT_AVG_BITRATE,
    MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE,
    MF_MT_MPEG2_PROFILE, MF_MT_SUBTYPE, MFSTARTUP_NOSOCKET, MF_TRANSFORM_ASYNC,
    MF_TRANSFORM_ASYNC_UNLOCK, MF_VERSION, MFMediaType_Video, METransformHaveOutput,
    METransformNeedInput, eAVEncH264VProfile_Main,
};
use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemFree, CLSCTX_INPROC_SERVER};
use windows::Win32::Media::MediaFoundation::ICodecAPI;
use tracing::{info, warn};

const CODECAPI_AV_LOW_LATENCY_MODE: GUID =
    GUID::from_u128(0x9c27891a_ed7a_40e1_88e8_b22727a024ee);
const CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE: GUID =
    GUID::from_u128(0x1c0608e9_370c_4710_8a58_cb6181c42423);
const CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE: GUID =
    GUID::from_u128(0xf7222374_2144_4815_b550_a37f8e12ee52);
const CODECAPI_AV_ENC_MPV_DEFAULT_B_PICTURE_COUNT: GUID =
    GUID::from_u128(0x8d390aac_dc5c_4200_b57f_814d04babab2);
const CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME: GUID =
    GUID::from_u128(0x398c1b98_8353_475a_9ef2_8f265d260345);
const CODECAPI_AV_ENC_COMMON_QUALITY_VS_SPEED: GUID =
    GUID::from_u128(0x98332df8_03cd_476b_89fa_3f9e442d1912);

pub struct EncodedFrame {
    pub data: Vec<u8>,
    pub is_keyframe: bool,
}

pub struct MfH264Encoder {
    mft: IMFTransform,
    event_gen: Option<IMFMediaEventGenerator>,
    codec_api: Option<ICodecAPI>,
    width: u32,
    height: u32,
    fps: u32,
    frame_index: u64,
    nv12_buf: Vec<u8>,
    scaled: Vec<u8>,
    cached_sps_pps: Vec<u8>,
    provides_samples: bool,
}

impl MfH264Encoder {
    pub fn new(width: u32, height: u32, fps: u32, bitrate_kbps: u32) -> Result<Self> {
        // NVIDIA's encoder reads rows of 16 pixels, and shows noise with other widths.
        let width = (width & !15).max(16);
        let height = height & !1;
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).context("MFStartup failed")?;

            let (mft, is_async, label) = Self::create_mft()?;
            info!("Initialized Media Foundation H.264 encoder: {label} (async={is_async})");

            let event_gen = if is_async {
                let attrs = mft.GetAttributes()?;
                let _ = attrs.SetUINT32(&MF_TRANSFORM_ASYNC_UNLOCK, 1);
                Some(mft.cast::<IMFMediaEventGenerator>()?)
            } else {
                None
            };

            let codec_api = mft.cast::<ICodecAPI>().ok();
            if let Some(api) = &codec_api {
                // Low-latency mode, zero B-frames, CBR rate control
                let _ = api.SetValue(&CODECAPI_AV_LOW_LATENCY_MODE, &VARIANT::from(true));
                let _ = api.SetValue(
                    &CODECAPI_AV_ENC_MPV_DEFAULT_B_PICTURE_COUNT,
                    &VARIANT::from(0u32),
                );
                let _ = api.SetValue(
                    &CODECAPI_AV_ENC_COMMON_RATE_CONTROL_MODE,
                    &VARIANT::from(0u32), // CBR
                );
                let _ = api.SetValue(
                    &CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE,
                    &VARIANT::from(bitrate_kbps.saturating_mul(1000)),
                );
                let _ = api.SetValue(
                    &CODECAPI_AV_ENC_COMMON_QUALITY_VS_SPEED,
                    &VARIANT::from(25u32),
                );
            }

            // Configure output type (H.264) FIRST (required by MF H.264 encoders)
            let out_type: IMFMediaType = MFCreateMediaType()?;
            out_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_H264)?;
            out_type.SetUINT32(&MF_MT_AVG_BITRATE, bitrate_kbps.saturating_mul(1000))?;
            out_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            out_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
            let _ = out_type.SetUINT32(&MF_MT_MPEG2_PROFILE, eAVEncH264VProfile_Main.0 as u32);
            mft.SetOutputType(0, &out_type, 0)
                .context("SetOutputType(H264) failed")?;

            // Configure input type (NV12)
            let in_type: IMFMediaType = MFCreateMediaType()?;
            in_type.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            in_type.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            in_type.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            in_type.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(width, height))?;
            in_type.SetUINT64(&MF_MT_FRAME_RATE, pack_u64(fps, 1))?;
            mft.SetInputType(0, &in_type, 0)
                .context("SetInputType(NV12) failed")?;

            let out_stream_info = mft.GetOutputStreamInfo(0)?;
            let provides_samples =
                (out_stream_info.dwFlags & MFT_OUTPUT_STREAM_PROVIDES_SAMPLES.0 as u32) != 0;

            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING, 0)?;
            mft.ProcessMessage(MFT_MESSAGE_NOTIFY_START_OF_STREAM, 0)?;

            Ok(Self {
                mft,
                event_gen,
                codec_api,
                width,
                height,
                fps,
                frame_index: 0,
                nv12_buf: vec![0u8; (width * height * 3 / 2) as usize],
                scaled: Vec::new(),
                cached_sps_pps: Vec::new(),
                provides_samples,
            })
        }
    }

    unsafe fn create_mft() -> Result<(IMFTransform, bool, String)> {
        let out_info = MFT_REGISTER_TYPE_INFO {
            guidMajorType: MFMediaType_Video,
            guidSubtype: MFVideoFormat_H264,
        };
        let mut activates: *mut Option<IMFActivate> = ptr::null_mut();
        let mut count = 0u32;

        // Try hardware encoders first (NVENC / AMF / QSV)
        let hr = MFTEnumEx(
            MFT_CATEGORY_VIDEO_ENCODER,
            MFT_ENUM_FLAG_HARDWARE
                | MFT_ENUM_FLAG_ASYNCMFT
                | MFT_ENUM_FLAG_SYNCMFT
                | MFT_ENUM_FLAG_SORTANDFILTER,
            None,
            Some(&out_info),
            &mut activates,
            &mut count,
        );
        if hr.is_ok() && !activates.is_null() && count > 0 {
            let slice = std::slice::from_raw_parts(activates, count as usize);
            let mut chosen = None;
            for act_opt in slice {
                if let Some(act) = act_opt {
                    if let Ok(mft) = act.ActivateObject::<IMFTransform>() {
                        let is_async = mft
                            .GetAttributes()
                            .and_then(|a| a.GetUINT32(&MF_TRANSFORM_ASYNC))
                            .unwrap_or(0)
                            != 0;
                        chosen = Some((mft, is_async, "Hardware H.264 MFT".to_string()));
                        break;
                    }
                }
            }
            CoTaskMemFree(Some(activates as *const _));
            if let Some(c) = chosen {
                return Ok(c);
            }
        }

        warn!("Hardware H.264 MFT unavailable, falling back to Microsoft H.264 Software MFT");
        let mft: IMFTransform =
            CoCreateInstance(&CLSID_MSH264EncoderMFT, None, CLSCTX_INPROC_SERVER)
                .context("CoCreateInstance(CLSID_MSH264EncoderMFT) failed")?;
        Ok((mft, false, "Microsoft H.264 MFT".to_string()))
    }

    pub fn force_keyframe(&self) {
        if let Some(api) = &self.codec_api {
            unsafe {
                let _ = api.SetValue(&CODECAPI_AV_ENC_VIDEO_FORCE_KEY_FRAME, &VARIANT::from(1u32));
            }
        }
    }

    /// Changes the bitrate while encoding. Fails if the encoder has no such control.
    pub fn set_bitrate(&self, bitrate_kbps: u32) -> Result<()> {
        let api = self.codec_api.as_ref().context("encoder has no ICodecAPI")?;
        unsafe {
            api.SetValue(
                &CODECAPI_AV_ENC_COMMON_MEAN_BIT_RATE,
                &VARIANT::from(bitrate_kbps.saturating_mul(1000)),
            )
            .context("set mean bitrate")
        }
    }

    pub fn encode_bgra(
        &mut self,
        bgra: &[u8],
        src_width: u32,
        src_height: u32,
        force_keyframe: bool,
    ) -> Result<Vec<EncodedFrame>> {
        if force_keyframe {
            self.force_keyframe();
        }
        let (mut bgra, mut src_width, mut src_height) = (bgra, src_width, src_height);
        if (src_width, src_height) != (self.width, self.height) && src_width >= self.width && src_height >= self.height {
            self.scaled.resize((self.width * self.height * 4) as usize, 0);
            let size = |w: u32, h: u32| (w as usize, h as usize);
            shrink_bgra(bgra, size(src_width, src_height), &mut self.scaled, size(self.width, self.height));
            (bgra, src_width, src_height) = (&self.scaled, self.width, self.height);
        }
        bgra_to_nv12(
            bgra,
            src_width as usize,
            src_height as usize,
            self.width as usize,
            self.height as usize,
            &mut self.nv12_buf,
        );

        unsafe {
            let sample = self.build_nv12_sample()?;
            if let Some(gen) = self.event_gen.clone() {
                self.encode_async(&gen, &sample)
            } else {
                self.encode_sync(&sample)
            }
        }
    }

    unsafe fn build_nv12_sample(&mut self) -> Result<IMFSample> {
        let len = self.nv12_buf.len() as u32;
        let buffer = MFCreateMemoryBuffer(len)?;
        let mut ptr_out: *mut u8 = ptr::null_mut();
        buffer.Lock(&mut ptr_out, None, None)?;
        ptr::copy_nonoverlapping(self.nv12_buf.as_ptr(), ptr_out, self.nv12_buf.len());
        buffer.Unlock()?;
        buffer.SetCurrentLength(len)?;

        let sample = MFCreateSample()?;
        sample.AddBuffer(&buffer)?;
        let duration = 10_000_000i64 / self.fps.max(1) as i64;
        let pts = self.frame_index as i64 * duration;
        self.frame_index += 1;
        sample.SetSampleTime(pts)?;
        sample.SetSampleDuration(duration)?;
        Ok(sample)
    }

    unsafe fn encode_sync(&mut self, sample: &IMFSample) -> Result<Vec<EncodedFrame>> {
        self.mft.ProcessInput(0, sample, 0)?;
        let mut frames = Vec::new();
        loop {
            match self.pull_one_output()? {
                Some(f) => frames.push(f),
                None => break,
            }
        }
        Ok(frames)
    }

    unsafe fn encode_async(
        &mut self,
        gen: &IMFMediaEventGenerator,
        sample: &IMFSample,
    ) -> Result<Vec<EncodedFrame>> {
        let mut frames = Vec::new();
        let mut sent = false;
        // Pump events until input is submitted and at least one output (or next NeedInput) arrives.
        for _ in 0..8 {
            let ev = gen.GetEvent(windows::Win32::Media::MediaFoundation::MEDIA_EVENT_GENERATOR_GET_EVENT_FLAGS(0))?;
            let ev_type = ev.GetType()?;
            if ev_type == METransformNeedInput.0 as u32 {
                if !sent {
                    self.mft.ProcessInput(0, sample, 0)?;
                    sent = true;
                } else {
                    break;
                }
            } else if ev_type == METransformHaveOutput.0 as u32 {
                if let Some(f) = self.pull_one_output()? {
                    frames.push(f);
                    if sent {
                        break;
                    }
                }
            }
        }
        Ok(frames)
    }

    unsafe fn pull_one_output(&mut self) -> Result<Option<EncodedFrame>> {
        let mut out_sample = None;
        if !self.provides_samples {
            let buf = MFCreateMemoryBuffer((self.width * self.height).max(262_144))?;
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
                return Ok(None);
            }
            if err.code() == MF_E_TRANSFORM_STREAM_CHANGE {
                return Ok(None);
            }
            return Err(err.into());
        }

        let Some(sample) = taken_sample else {
            return Ok(None);
        };
        let contiguous = sample.ConvertToContiguousBuffer()?;
        let mut data_ptr: *mut u8 = ptr::null_mut();
        let mut cur_len = 0u32;
        contiguous.Lock(&mut data_ptr, None, Some(&mut cur_len))?;
        let raw = std::slice::from_raw_parts(data_ptr, cur_len as usize).to_vec();
        contiguous.Unlock()?;

        if raw.is_empty() {
            return Ok(None);
        }

        let (has_sps, has_idr) = scan_h264_nals(&raw, &mut self.cached_sps_pps);
        let data = if has_idr && !has_sps && !self.cached_sps_pps.is_empty() {
            let mut prefixed = Vec::with_capacity(self.cached_sps_pps.len() + raw.len());
            prefixed.extend_from_slice(&self.cached_sps_pps);
            prefixed.extend_from_slice(&raw);
            prefixed
        } else {
            raw
        };

        Ok(Some(EncodedFrame {
            data,
            is_keyframe: has_idr,
        }))
    }
}

impl Drop for MfH264Encoder {
    fn drop(&mut self) {
        unsafe {
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_COMMAND_FLUSH, 0);
            let _ = self.mft.ProcessMessage(MFT_MESSAGE_NOTIFY_END_STREAMING, 0);
            // Graphics cards run only a few encoders, and keep one until it is shut down.
            if let Ok(shutdown) = self.mft.cast::<IMFShutdown>() {
                let _ = shutdown.Shutdown();
            }
        }
    }
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

/// Scans Annex-B NAL units, caching SPS/PPS (types 7 & 8) and reporting whether SPS and IDR (type 5) are present.
fn scan_h264_nals(data: &[u8], cached_sps_pps: &mut Vec<u8>) -> (bool, bool) {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 {
            if data[i + 2] == 1 {
                starts.push((i, 3usize));
                i += 3;
                continue;
            } else if i + 4 < data.len() && data[i + 2] == 0 && data[i + 3] == 1 {
                starts.push((i, 4usize));
                i += 4;
                continue;
            }
        }
        i += 1;
    }

    let mut has_sps = false;
    let mut has_idr = false;
    let mut sps_pps_tmp = Vec::new();
    for (idx, &(pos, sc_len)) in starts.iter().enumerate() {
        let nal_start = pos + sc_len;
        if nal_start >= data.len() {
            continue;
        }
        let nal_end = starts.get(idx + 1).map(|&(p, _)| p).unwrap_or(data.len());
        let nal_type = data[nal_start] & 0x1F;
        match nal_type {
            7 => {
                has_sps = true;
                sps_pps_tmp.extend_from_slice(&data[pos..nal_end]);
            }
            8 => {
                sps_pps_tmp.extend_from_slice(&data[pos..nal_end]);
            }
            5 => {
                has_idr = true;
            }
            _ => {}
        }
    }
    if !sps_pps_tmp.is_empty() {
        *cached_sps_pps = sps_pps_tmp;
    }
    (has_sps, has_idr)
}

/// Fast integer BGRA -> NV12 conversion (BT.601 studio swing).
/// Bilinear, which keeps small text readable down to half the size.
pub fn shrink_bgra(src: &[u8], (sw, sh): (usize, usize), dst: &mut [u8], (w, h): (usize, usize)) {
    // The pixel before the sampled point, and the weight of the next one in 1/256.
    let place = |i: usize, from: usize, to: usize| {
        let at = ((2 * i + 1) * from * 128 / to).saturating_sub(128);
        let first = (at >> 8).min(from - 1);
        (first, (first + 1).min(from - 1), (at & 255) as u32)
    };
    let columns: Vec<_> = (0..w).map(|x| place(x, sw, w)).collect();
    // Two colours at a time.
    let mix = |a: u32, b: u32, t: u32| {
        const M: u32 = 0x00FF_00FF;
        let low = ((a & M) * (256 - t) + (b & M) * t) >> 8 & M;
        let high = ((a >> 8 & M) * (256 - t) + (b >> 8 & M) * t) & !M;
        low | high
    };
    let strip = h.div_ceil(4);
    std::thread::scope(|scope| {
        for (n, rows) in dst[..w * h * 4].chunks_mut(strip * w * 4).enumerate() {
            let columns = &columns;
            scope.spawn(move || {
                for (y, out) in rows.chunks_exact_mut(w * 4).enumerate() {
                    let (top, bottom, ty) = place(n * strip + y, sh, h);
                    let (top, bottom) = (&src[top * sw * 4..][..sw * 4], &src[bottom * sw * 4..][..sw * 4]);
                    let pixel = |row: &[u8], x: usize| u32::from_le_bytes(row[x * 4..x * 4 + 4].try_into().unwrap());
                    for (out, &(x0, x1, tx)) in out.chunks_exact_mut(4).zip(columns) {
                        let upper = mix(pixel(top, x0), pixel(top, x1), tx);
                        let lower = mix(pixel(bottom, x0), pixel(bottom, x1), tx);
                        out.copy_from_slice(&mix(upper, lower, ty).to_le_bytes());
                    }
                }
            });
        }
    });
}

pub fn bgra_to_nv12(
    bgra: &[u8],
    src_w: usize,
    src_h: usize,
    w: usize,
    h: usize,
    nv12: &mut [u8],
) {
    // Sample the selected display directly into NV12. No second full-size BGRA frame.
    let same_size = src_w == w && src_h == h;
    let y_size = w * h;
    let (y_plane, uv_plane) = nv12.split_at_mut(y_size);
    let src_stride = src_w * 4;

    for row in (0..h).step_by(2) {
        let rows = |y: usize| {
            let start = if same_size { y } else { y * src_h / h } * src_stride;
            &bgra[start..start + src_stride]
        };
        let row0 = rows(row);
        let row1 = rows(row + 1);
        let (y0_out, y1_out) = y_plane[row * w..(row + 2) * w].split_at_mut(w);
        let uv_out = &mut uv_plane[(row / 2) * w..(row / 2 + 1) * w];

        for col in (0..w).step_by(2) {
            let (p00, p01) = if same_size {
                (col * 4, (col + 1) * 4)
            } else {
                (col * src_w / w * 4, (col + 1) * src_w / w * 4)
            };

            let b00 = row0[p00] as i32;
            let g00 = row0[p00 + 1] as i32;
            let r00 = row0[p00 + 2] as i32;

            let b01 = row0[p01] as i32;
            let g01 = row0[p01 + 1] as i32;
            let r01 = row0[p01 + 2] as i32;

            let b10 = row1[p00] as i32;
            let g10 = row1[p00 + 1] as i32;
            let r10 = row1[p00 + 2] as i32;

            let b11 = row1[p01] as i32;
            let g11 = row1[p01 + 1] as i32;
            let r11 = row1[p01 + 2] as i32;

            y0_out[col] = (((66 * r00 + 129 * g00 + 25 * b00 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y0_out[col + 1] =
                (((66 * r01 + 129 * g01 + 25 * b01 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y1_out[col] = (((66 * r10 + 129 * g10 + 25 * b10 + 128) >> 8) + 16).clamp(16, 235) as u8;
            y1_out[col + 1] =
                (((66 * r11 + 129 * g11 + 25 * b11 + 128) >> 8) + 16).clamp(16, 235) as u8;

            let r_avg = (r00 + r01 + r10 + r11) >> 2;
            let g_avg = (g00 + g01 + g10 + g11) >> 2;
            let b_avg = (b00 + b01 + b10 + b11) >> 2;

            let u = (((-38 * r_avg - 74 * g_avg + 112 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;
            let v = (((112 * r_avg - 94 * g_avg - 18 * b_avg + 128) >> 8) + 128).clamp(16, 240) as u8;
            uv_out[col] = u;
            uv_out[col + 1] = v;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{bgra_to_nv12, shrink_bgra};

    #[test]
    fn shrinking_to_half_averages_and_keeps_flat_areas() {
        let pixels: Vec<u8> = (0..8 * 4).flat_map(|i| if i % 2 == 0 { [0, 0, 0, 255] } else { [200, 100, 40, 255] }).collect();
        let mut out = vec![0; 4 * 2 * 4];
        shrink_bgra(&pixels, (8, 4), &mut out, (4, 2));
        assert!(out.chunks_exact(4).all(|p| p == [100, 50, 20, 255]), "{out:?}");
        let flat = [7, 130, 255, 255].repeat(2560 * 1440);
        let mut out = vec![0; 1920 * 1080 * 4];
        shrink_bgra(&flat, (2560, 1440), &mut out, (1920, 1080));
        assert!(out.chunks_exact(4).all(|p| p == [7, 130, 255, 255]));
    }

    #[test]
    fn switch_display_keeps_the_negotiated_canvas() {
        for (sw, sh) in [(2, 2), (4, 4), (6, 8), (7, 3)] {
            let mut src = vec![0; sw * sh * 4];
            for (index, pixel) in src.chunks_exact_mut(4).enumerate() {
                pixel.fill((index * 4) as u8);
            }
            let mut dst = [0; 24];
            bgra_to_nv12(&src, sw, sh, 4, 4, &mut dst);
            for y in 0..4 {
                for x in 0..4 {
                    let sample = ((y * sh / 4) * sw + x * sw / 4) * 4;
                    assert_eq!(dst[4 * y + x] as usize, 16 + (220 * sample + 128) / 256);
                }
            }
            assert_eq!(&dst[16..], &[128; 8]);
        }
    }
}
