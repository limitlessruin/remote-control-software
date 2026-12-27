use crate::downmix::Downmix;
use crate::resample::{from_i16, to_i16, Resampler, Stereo};
use anyhow::{Context, Result};
use rcs_net::{now_micros, HostMediaSender};
use rcs_protocol::MediaCodec;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tracing::{info, warn};
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioCaptureClient, IAudioClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK,
    WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

const TARGET_RATE: u32 = 48_000;
const FRAME_SAMPLES: usize = 480; // 10ms @ 48kHz stereo = 1920 bytes

pub fn spawn_wasapi_loopback(
    media_tx: HostMediaSender,
    running: Arc<AtomicBool>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        if let Err(err) = run_capture_loop(media_tx, running) {
            warn!("WASAPI loopback capture stopped: {err:#}");
        }
    })
}

fn run_capture_loop(
    media_tx: HostMediaSender,
    running: Arc<AtomicBool>,
) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = capture_inner(media_tx, running);
        CoUninitialize();
        res
    }
}

unsafe fn capture_inner(
    media_tx: HostMediaSender,
    running: Arc<AtomicBool>,
) -> Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator
        .GetDefaultAudioEndpoint(eRender, eConsole)
        .context("GetDefaultAudioEndpoint failed")?;
    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let mix_fmt_ptr = audio_client.GetMixFormat()?;
    let fmt: WAVEFORMATEX = *mix_fmt_ptr;

    let mut channel_mask = 0;
    let is_float = if fmt.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if fmt.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
        let ext = *(mix_fmt_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        channel_mask = ext.dwChannelMask;
        sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else {
        false
    };

    let src_rate = fmt.nSamplesPerSec;
    let src_channels = fmt.nChannels.max(1) as usize;
    let bits_per_sample = fmt.wBitsPerSample;

    info!(
        "WASAPI loopback: {} Hz, {} ch (mask {:#x}), {} bit, float={}",
        src_rate, src_channels, channel_mask, bits_per_sample, is_float
    );

    audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        AUDCLNT_STREAMFLAGS_LOOPBACK,
        200_000, // 20ms buffer (100ns units)
        0,
        mix_fmt_ptr,
        None,
    )?;
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));

    let capture_client: IAudioCaptureClient = audio_client.GetService()?;
    audio_client.Start()?;

    let mut downmix = Downmix::new(src_channels, channel_mask);
    let mut resampler = Resampler::new(src_rate, TARGET_RATE);
    let mut captured: Vec<Stereo> = Vec::new();
    let mut pcm_accum: Vec<u8> = Vec::with_capacity(FRAME_SAMPLES * 4 * 2);

    while running.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(5));
        loop {
            let packet_len = capture_client.GetNextPacketSize()?;
            if packet_len == 0 {
                break;
            }
            let mut data_ptr = std::ptr::null_mut();
            let mut frames_avail = 0u32;
            let mut flags = 0u32;
            capture_client.GetBuffer(&mut data_ptr, &mut frames_avail, &mut flags, None, None)?;

            let silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
            let frames = frames_avail as usize;
            captured.clear();
            if silent || data_ptr.is_null() {
                resampler.process(std::iter::repeat_n([0.0; 2], frames), &mut captured);
            } else if is_float && bits_per_sample == 32 {
                let samples =
                    std::slice::from_raw_parts(data_ptr as *const f32, frames * src_channels);
                let stereo =
                    samples.chunks_exact(src_channels).map(|s| downmix.mix(s.iter().copied()));
                resampler.process(stereo, &mut captured);
            } else if bits_per_sample == 16 {
                let samples =
                    std::slice::from_raw_parts(data_ptr as *const i16, frames * src_channels);
                let stereo = samples
                    .chunks_exact(src_channels)
                    .map(|s| downmix.mix(s.iter().copied().map(from_i16)));
                resampler.process(stereo, &mut captured);
            }
            for sample in captured.iter().flatten() {
                pcm_accum.extend_from_slice(&to_i16(*sample).to_le_bytes());
            }

            capture_client.ReleaseBuffer(frames_avail)?;

            let chunk_bytes = FRAME_SAMPLES * 4;
            while pcm_accum.len() >= chunk_bytes {
                let chunk: Vec<u8> = pcm_accum.drain(..chunk_bytes).collect();
                media_tx.send_audio_frame(MediaCodec::PcmS16Le48kStereo, now_micros(), chunk);
            }
        }
    }

    let _ = audio_client.Stop();
    Ok(())
}
