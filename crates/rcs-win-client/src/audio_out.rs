use anyhow::Result;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::warn;
use windows::core::GUID;
use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEX, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::Media::Multimedia::WAVE_FORMAT_IEEE_FLOAT;

const WAVE_FORMAT_EXTENSIBLE: u32 = 0xFFFE;
const KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: GUID =
    GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

pub struct AudioPlayer {
    queue: Arc<Mutex<VecDeque<i16>>>,
}

impl AudioPlayer {
    pub fn start() -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(48_000)));
        let q_clone = queue.clone();
        std::thread::spawn(move || {
            if let Err(err) = run_render_loop(q_clone) {
                warn!("WASAPI render loop stopped: {err:#}");
            }
        });
        Self { queue }
    }

    pub fn push_pcm_s16le(&self, data: &[u8]) {
        if let Ok(mut q) = self.queue.lock() {
            // Keep max ~100ms audio latency (48000 * 2 * 0.1 = 9600 samples)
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

fn run_render_loop(queue: Arc<Mutex<VecDeque<i16>>>) -> Result<()> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let res = render_inner(queue);
        CoUninitialize();
        res
    }
}

unsafe fn render_inner(queue: Arc<Mutex<VecDeque<i16>>>) -> Result<()> {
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

    let channels = fmt.nChannels as usize;
    let bits = fmt.wBitsPerSample;

    audio_client.Initialize(
        AUDCLNT_SHAREMODE_SHARED,
        0,
        300_000, // 30ms buffer
        0,
        mix_fmt_ptr,
        None,
    )?;
    CoTaskMemFree(Some(mix_fmt_ptr as *const _));

    let buffer_frames = audio_client.GetBufferSize()?;
    let render_client: IAudioRenderClient = audio_client.GetService()?;
    audio_client.Start()?;

    loop {
        std::thread::sleep(Duration::from_millis(5));
        let padding = audio_client.GetCurrentPadding()?;
        let avail = buffer_frames.saturating_sub(padding);
        if avail == 0 {
            continue;
        }
        let data_ptr = render_client.GetBuffer(avail)?;
        let mut q = queue.lock().unwrap();

        if is_float && bits == 32 {
            let out = std::slice::from_raw_parts_mut(data_ptr as *mut f32, avail as usize * channels);
            for frame in 0..avail as usize {
                let l = q.pop_front().unwrap_or(0) as f32 / 32768.0;
                let r = q.pop_front().unwrap_or(0) as f32 / 32768.0;
                let base = frame * channels;
                out[base] = l;
                if channels >= 2 {
                    out[base + 1] = r;
                }
                for ch in 2..channels {
                    out[base + ch] = 0.0;
                }
            }
        } else if bits == 16 {
            let out = std::slice::from_raw_parts_mut(data_ptr as *mut i16, avail as usize * channels);
            for frame in 0..avail as usize {
                let l = q.pop_front().unwrap_or(0);
                let r = q.pop_front().unwrap_or(0);
                let base = frame * channels;
                out[base] = l;
                if channels >= 2 {
                    out[base + 1] = r;
                }
                for ch in 2..channels {
                    out[base + ch] = 0;
                }
            }
        }
        drop(q);
        render_client.ReleaseBuffer(avail, 0)?;
    }
}
