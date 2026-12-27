use crate::resample::{from_i16, to_i16, Resampler, Stereo};
use anyhow::Result;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::warn;
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);

const STREAM_RATE: u32 = 48_000;

pub struct AudioPlayer {
    queue: Arc<Mutex<VecDeque<i16>>>,
    running: Arc<AtomicBool>,
}

impl AudioPlayer {
    pub fn start() -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(48_000)));
        let running = Arc::new(AtomicBool::new(true));
        let q_clone = queue.clone();
        let r_clone = running.clone();
        std::thread::spawn(move || {
            if let Err(err) = run_render_loop(q_clone, r_clone) {
                warn!("WASAPI render loop stopped: {err:#}");
            }
        });
        Self { queue, running }
    }

    pub fn push_pcm_s16le(&self, data: &[u8]) {
        if let Ok(mut q) = self.queue.lock() {
            if q.len() > 9600 {
                let drop_n = q.len() - 4800;
                q.drain(..drop_n);
            }
            for chunk in data.chunks_exact(2) {
                q.push_back(i16::from_le_bytes([chunk[0], chunk[1]]));
            }
        }
    }
}

impl Drop for AudioPlayer {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Release);
    }
}

fn run_render_loop(queue: Arc<Mutex<VecDeque<i16>>>, running: Arc<AtomicBool>) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = render_inner(queue, running);
        CoUninitialize();
        res
    }
}

unsafe fn render_inner(queue: Arc<Mutex<VecDeque<i16>>>, running: Arc<AtomicBool>) -> Result<()> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let audio_client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let mix_fmt_ptr = audio_client.GetMixFormat()?;
    let fmt: WAVEFORMATEX = *mix_fmt_ptr;

    let is_float = if fmt.wFormatTag as u32 == WAVE_FORMAT_IEEE_FLOAT {
        true
    } else if fmt.wFormatTag as u32 == WAVE_FORMAT_EXTENSIBLE {
        let ext = *(mix_fmt_ptr as *const WAVEFORMATEXTENSIBLE);
        let sub = ext.SubFormat;
        sub == KSDATAFORMAT_SUBTYPE_IEEE_FLOAT
    } else {
        false
    };

    let channels = fmt.nChannels.max(1) as usize;
    let mut resampler = Resampler::new(STREAM_RATE, fmt.nSamplesPerSec);
    let mut ready: VecDeque<Stereo> = VecDeque::new();
    let bits = fmt.wBitsPerSample;

    audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        0,
        300_000,
        0,
        mix_fmt_ptr,
        None,
    )?;
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));

    let buffer_frames = audio_client.GetBufferSize()?;
    let render_client: IAudioRenderClient = audio_client.GetService()?;
    audio_client.Start()?;

    while running.load(Ordering::Acquire) {
        std::thread::sleep(Duration::from_millis(5));
        let padding = audio_client.GetCurrentPadding()?;
        let avail = buffer_frames.saturating_sub(padding);
        if avail == 0 {
            continue;
        }
        let data_ptr = render_client.GetBuffer(avail)?;
        let frames = avail as usize;
        {
            let mut q = queue.lock().unwrap();
            while ready.len() < frames && !q.is_empty() {
                // 1 ms at a time, so that the rest stays in the queue, which limits the delay.
                let n = q.len().min(96);
                let mut samples = q.drain(..n);
                let stereo = std::iter::from_fn(|| Some([samples.next()?, samples.next()?].map(from_i16)));
                resampler.process(stereo, &mut ready);
            }
        }
        // Silence if nothing has arrived in time.
        let mut next = || ready.pop_front().unwrap_or_default();

        if is_float && bits == 32 {
            let out = std::slice::from_raw_parts_mut(data_ptr as *mut f32, frames * channels);
            for frame in out.chunks_exact_mut(channels) {
                write_frame(frame, next());
            }
        } else if bits == 16 {
            let out = std::slice::from_raw_parts_mut(data_ptr as *mut i16, frames * channels);
            for frame in out.chunks_exact_mut(channels) {
                write_frame(frame, next().map(to_i16));
            }
        }
        render_client.ReleaseBuffer(avail, 0)?;
    }

    let _ = audio_client.Stop();
    Ok(())
}

/// Uses the first two channels and leaves the others silent.
fn write_frame<T: Copy + Default>(frame: &mut [T], stereo: [T; 2]) {
    frame.fill(T::default());
    for (out, sample) in frame.iter_mut().zip(stereo) {
        *out = sample;
    }
}
