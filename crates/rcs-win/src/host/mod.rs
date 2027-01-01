pub mod audio;
pub mod capture;
pub mod encoder;
pub mod input;
mod nvidia;
mod power;
pub mod screen;

use crate::clipboard::ClipboardSync;
use crate::log_store::LogStore;
use anyhow::{Context, Result};
use rcs_net::{now_micros, HostEvent, HostServer, HostServerConfig};
use rcs_protocol::MediaCodec;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct HostStartParams {
    pub bind_addr: SocketAddr,
    pub token: String,
    pub fps: u32,
    pub bitrate_kbps: u32,
    pub monitor: u32,
    pub audio_enabled: bool,
    pub relay_addr: Option<String>,
    pub relay_token: String,
    pub device_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct HostStatus {
    pub running: bool,
    pub bind_addr: String,
    pub resolution: String,
    pub connected_clients: Vec<String>,
    pub last_error: Option<String>,
}

pub struct HostController {
    running: Arc<AtomicBool>,
    status: Arc<Mutex<HostStatus>>,
    /// Takes whether the user stopped sharing.
    stop_tx: Mutex<Option<tokio::sync::oneshot::Sender<bool>>>,
}

impl HostController {
    pub fn new() -> Self {
        Self {
            running: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(HostStatus::default())),
            stop_tx: Mutex::new(None),
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn status(&self) -> HostStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn start(&self, params: HostStartParams, logs: LogStore) -> Result<()> {
        if self.is_running() {
            return Ok(());
        }

        screen::restore_leftover();
        let capturer =
            capture::DxgiCapturer::new(params.monitor).context("初始化 DXGI 桌面捕获失败")?;
        let width = capturer.width & !1;
        let height = capturer.height & !1;

        let (stop_tx, stop_rx) = tokio::sync::oneshot::channel();
        *self.stop_tx.lock().unwrap() = Some(stop_tx);
        self.running.store(true, Ordering::Release);

        if let Ok(mut st) = self.status.lock() {
            st.running = true;
            st.bind_addr = params.bind_addr.to_string();
            st.resolution = format!("{width}x{height}");
            st.connected_clients.clear();
            st.last_error = None;
        }

        let running_flag = self.running.clone();
        let status_ref = self.status.clone();

        std::thread::spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .worker_threads(2)
                .build()
            {
                Ok(r) => r,
                Err(e) => {
                    logs.error(format!("创建 Host 异步运行时失败: {e}"));
                    running_flag.store(false, Ordering::Release);
                    return;
                }
            };

            let res = rt.block_on(run_host_async(
                capturer,
                width,
                height,
                params,
                running_flag.clone(),
                status_ref.clone(),
                stop_rx,
                logs.clone(),
            ));

            if let Err(err) = res {
                let msg = format!("{err:#}");
                logs.error(format!("被控端异常停止: {msg}"));
                if let Ok(mut st) = status_ref.lock() {
                    st.last_error = Some(msg);
                }
            }
            running_flag.store(false, Ordering::Release);
            if let Ok(mut st) = status_ref.lock() {
                st.running = false;
                st.connected_clients.clear();
            }
            logs.info("Windows 被控端已停止");
        });

        Ok(())
    }

    /// `by_user` tells the clients not to come back. Without it, they take this for a restart.
    pub fn stop(&self, by_user: bool) {
        self.running.store(false, Ordering::Release);
        if let Ok(mut guard) = self.stop_tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(by_user);
            }
        }
    }

    /// Gives a host that was told to stop the time to put the desktop back.
    pub fn wait_stopped(&self, limit: Duration) {
        let since = Instant::now();
        while self.status().running && since.elapsed() < limit {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// How long a changed desktop waits for a client to come back.
const KEEP_RESOLUTION: Duration = Duration::from_secs(10);

/// After a change of size, Windows needs a moment before the screen can be captured again.
fn recapture(capturer: &mut capture::DxgiCapturer) -> Result<()> {
    let since = Instant::now();
    loop {
        match capturer.recreate() {
            Ok(()) => return Ok(()),
            Err(err) if since.elapsed() > Duration::from_secs(5) => return Err(err),
            Err(_) => std::thread::sleep(Duration::from_millis(100)),
        }
    }
}

/// Windows timers tick every 15.6 ms by default, too coarse to pace packets.
struct FineTimer;

impl FineTimer {
    fn new() -> Self {
        unsafe { windows::Win32::Media::timeBeginPeriod(1) };
        Self
    }
}

impl Drop for FineTimer {
    fn drop(&mut self) {
        unsafe { windows::Win32::Media::timeEndPeriod(1) };
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_host_async(
    capturer: capture::DxgiCapturer,
    width: u32,
    height: u32,
    params: HostStartParams,
    running: Arc<AtomicBool>,
    status: Arc<Mutex<HostStatus>>,
    mut stop_rx: tokio::sync::oneshot::Receiver<bool>,
    logs: LogStore,
) -> Result<()> {
    let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Host".into());
    let relay_addr = params
        .relay_addr
        .clone()
        .filter(|s| !s.trim().is_empty());
    let mut server = HostServer::bind(HostServerConfig {
        bind_addr: params.bind_addr,
        token: params.token.clone(),
        relay_token: params.relay_token.clone(),
        host_name,
        width,
        height,
        fps: params.fps,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: if params.audio_enabled {
            Some(MediaCodec::PcmS16Le48kStereo)
        } else {
            None
        },
        relay_addr: relay_addr.clone(),
        device_id: Some(params.device_id.clone()),
        platform: Some("windows".into()),
    })?;

    if let Some(ref r) = relay_addr {
        logs.info(format!(
            "已启用公网信令/中继注册: {r} (设备号: {})",
            params.device_id
        ));
    }

    logs.info(format!(
        "Windows 被控端已启动: {} ({}x{} @ {}fps, {}kbps)",
        params.bind_addr, width, height, params.fps, params.bitrate_kbps
    ));

    let keyframe_requested = Arc::new(AtomicBool::new(true));
    let media_tx = server.media_sender();
    // The configured bitrate is the upper limit; slower connections get less.
    media_tx.set_max_video_bitrate(params.bitrate_kbps);
    let rt_handle = tokio::runtime::Handle::current();

    let audio_thread = if params.audio_enabled {
        Some(audio::spawn_wasapi_loopback(
            media_tx.clone(),
            running.clone(),
        ))
    } else {
        None
    };

    let vid_running = running.clone();
    let vid_kf = keyframe_requested.clone();
    let vid_tx = media_tx.clone();
    let vid_rt = rt_handle.clone();
    let vid_logs = logs.clone();
    let target_fps = params.fps.clamp(15, 240);
    let bitrate_kbps = params.bitrate_kbps;

    let bounds = Arc::new(Mutex::new(capturer.bounds));
    let video_bounds = bounds.clone();
    let switch = Arc::new(AtomicBool::new(false));
    let switch_requested = switch.clone();
    let video_thread = std::thread::spawn(move || {
        let mut capturer = capturer;
        let mut encoder = match encoder::MfH264Encoder::new(width, height, target_fps, bitrate_kbps)
        {
            Ok(e) => e,
            Err(err) => {
                vid_logs.error(format!("初始化 H.264 编码器失败: {err:#}"));
                return;
            }
        };

        let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
        let mut last_send = Instant::now();
        let mut last_keyframe = Instant::now();
        let mut current_kbps = bitrate_kbps;
        let mut can_adapt = true;
        let mut max_height = 0;
        // The size pictures are made from. It follows the desktop only when a client changes it.
        let mut base = (width, height);
        let mut desktop = capturer.device_name().ok().map(|name| screen::Screen::new(&name));
        let mut resolution = rcs_protocol::Resolution::Original;
        let mut chosen_at = Instant::now();
        let tell = |desktop: &Option<screen::Screen>, error: Option<String>| {
            if let Some(Ok(info)) = desktop.as_ref().map(|d| d.info(error)) {
                vid_rt.block_on(vid_tx.set_display(info));
            }
        };
        tell(&desktop, None);
        let _timer = FineTimer::new();

        while vid_running.load(Ordering::Relaxed) {
            let choice = vid_rt.block_on(vid_tx.resolution());
            if choice.is_some() {
                chosen_at = Instant::now();
            }
            // A client that lost its connection is soon back, and every change blanks the monitor.
            let wanted = choice.or((chosen_at.elapsed() > KEEP_RESOLUTION).then_some(rcs_protocol::Resolution::Original));
            if let (Some(desktop_now), Some(wanted)) = (&mut desktop, wanted.filter(|w| *w != resolution)) {
                resolution = wanted;
                let error = match desktop_now.set(wanted) {
                    Ok(None) => None,
                    Ok(Some(reason)) => {
                        vid_logs.warn(format!("不能完全跟随主控端屏幕，已选最接近的分辨率: {reason}"));
                        Some("显卡不支持完全匹配，已选最接近的分辨率".to_string())
                    }
                    Err(err) => {
                        vid_logs.warn(format!("切换桌面分辨率失败: {err:#}"));
                        Some(format!("{err:#}"))
                    }
                };
                if let Err(err) = recapture(&mut capturer) {
                    vid_logs.warn(format!("切换分辨率后无法抓屏，正在恢复: {err:#}"));
                    let _ = desktop_now.restore();
                    let _ = recapture(&mut capturer);
                }
                *video_bounds.lock().unwrap() = capturer.bounds;
                let size = (capturer.width & !1, capturer.height & !1);
                if size != base {
                    base = size;
                    max_height = u32::MAX;
                    vid_logs.info(format!("桌面分辨率 {}×{}", size.0, size.1));
                }
                tell(&desktop, error);
            }
            let active_clients = vid_rt.block_on(vid_tx.client_count());
            if active_clients == 0 {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            if switch_requested.swap(false, Ordering::AcqRel) {
                if desktop.as_ref().is_some_and(|d| d.is_changed()) {
                    // Each screen goes back before the next one is changed.
                    let _ = desktop.as_mut().map(screen::Screen::restore);
                    let _ = recapture(&mut capturer);
                }
                match capturer.next_display() {
                    Ok(Some(next)) => {
                        capturer = next;
                        *video_bounds.lock().unwrap() = capturer.bounds;
                        desktop = capturer.device_name().ok().map(|name| screen::Screen::new(&name));
                        vid_kf.store(true, Ordering::Release);
                        vid_logs.info(format!("切换显示器 {}×{}", capturer.width, capturer.height));
                    }
                    Ok(None) => vid_logs.info("没有其他可用显示器".to_string()),
                    Err(err) => vid_logs.warn(format!("切换显示器失败 {err:#}")),
                }
                // The choice then applies to this screen.
                resolution = rcs_protocol::Resolution::Original;
                tell(&desktop, None);
            }
            let wanted = vid_rt.block_on(vid_tx.video_max_height());
            if wanted != max_height {
                max_height = wanted;
                let (w, h) = rcs_protocol::scaled_size(base.0, base.1, wanted);
                match encoder::MfH264Encoder::new(w, h, target_fps, current_kbps) {
                    Ok(new) => {
                        encoder = new;
                        can_adapt = true;
                        vid_kf.store(true, Ordering::Release);
                        vid_logs.info(format!("画面大小 {w}×{h}"));
                    }
                    Err(err) => vid_logs.warn(format!("调整画面大小失败，保持原来的画面: {err:#}")),
                }
            }
            if can_adapt {
                if let Some(kbps) = vid_rt.block_on(vid_tx.video_bitrate_kbps()) {
                    if kbps.abs_diff(current_kbps) > current_kbps / 25 {
                        match encoder.set_bitrate(kbps) {
                            Ok(()) => current_kbps = kbps,
                            Err(err) => {
                                can_adapt = false;
                                vid_logs.warn(format!(
                                    "编码器不支持动态码率，网络变差时将丢帧: {err:#}"
                                ));
                            }
                        }
                    }
                }
            }

            let force_kf = vid_kf.swap(false, Ordering::AcqRel)
                || last_keyframe.elapsed() >= Duration::from_secs(3);

            let timeout_ms = (frame_interval.as_millis() as u32).clamp(4, 16);
            let frame_opt = match capturer.capture_frame(timeout_ms) {
                Ok(f) => f,
                Err(err) => {
                    vid_logs.warn(format!("DXGI 抓屏警告: {err:#}"));
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };

            let (bgra_slice, cap_w, cap_h) = if let Some(fresh) = frame_opt {
                fresh
            } else if force_kf || last_send.elapsed() >= Duration::from_millis(250) {
                capturer.last_frame()
            } else {
                continue;
            };

            let ts = now_micros();
            match encoder.encode_bgra(bgra_slice, cap_w, cap_h, force_kf) {
                Ok(encoded_list) => {
                    for enc in encoded_list {
                        if enc.is_keyframe {
                            last_keyframe = Instant::now();
                        }
                        let tx = vid_tx.clone();
                        vid_rt.spawn(async move {
                            tx.send_video_frame(
                                MediaCodec::H264AnnexB,
                                enc.is_keyframe,
                                ts,
                                &enc.data,
                            )
                            .await;
                        });
                    }
                    last_send = Instant::now();
                }
                Err(err) => {
                    vid_logs.warn(format!("H.264 编码异常: {err:#}"));
                }
            }
        }
    });

    let clipboard = ClipboardSync::new();
    let mut clipboard_tick = tokio::time::interval(Duration::from_millis(250));
    clipboard_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut stopped_by_user = false;
    loop {
        tokio::select! {
            _ = clipboard_tick.tick() => {
                if media_tx.client_count().await > 0 {
                    if let Some(text) = clipboard.poll_local_change() {
                        let byte_len = text.len();
                        media_tx.broadcast_clipboard(text).await;
                        logs.info(format!("已同步本机剪贴板到远端 ({byte_len} 字节)"));
                    }
                } else {
                    clipboard.refresh_baseline();
                }
            }
            ev = server.next_event() => {
                match ev {
                    Some(HostEvent::ClientConnected { peer_addr, client_name, profile }) => {
                        let sender = media_tx.clone();
                        tokio::spawn(async move {
                            if let Ok(Some(jpeg)) = tokio::task::spawn_blocking(crate::wallpaper::thumbnail).await {
                                let _ = sender.send_wallpaper(peer_addr, &jpeg).await;
                            }
                        });
                        let label = format!("{client_name} ({peer_addr})");
                        logs.info(format!("主控端已连接: {label}, 模式={profile:?}"));
                        if let Ok(mut st) = status.lock() {
                            st.connected_clients.push(label);
                        }
                        clipboard.refresh_baseline();
                        keyframe_requested.store(true, Ordering::Release);
                    }
                    Some(HostEvent::ClientDisconnected { peer_addr }) => {
                        logs.info(format!("主控端已断开: {peer_addr}"));
                        let needle = format!("({peer_addr})");
                        if let Ok(mut st) = status.lock() {
                            st.connected_clients.retain(|c| !c.contains(&needle));
                        }
                    }
                    Some(HostEvent::Input(rcs_protocol::InputEvent::NextDisplay)) => {
                        switch.store(true, Ordering::Release);
                    }
                    Some(HostEvent::Input(ev)) => {
                        input::inject_input(&ev, *bounds.lock().unwrap());
                    }
                    Some(HostEvent::RequestKeyFrame) => {
                        keyframe_requested.store(true, Ordering::Release);
                    }
                    Some(HostEvent::ClipboardText(text)) => {
                        match clipboard.apply_remote(&text) {
                            Ok(true) => logs.info(format!("已同步远端剪贴板到本机 ({} 字节)", text.len())),
                            Ok(false) => {}
                            Err(err) => logs.warn(format!("写入本机剪贴板失败: {err:#}")),
                        }
                    }
                    Some(HostEvent::Power(action)) => {
                        logs.info(format!("主控端要求电源操作: {action:?}"));
                        power::run(action, logs.clone());
                    }
                    Some(HostEvent::UpdateConfig { fps, bitrate_kbps, profile }) => {
                        logs.info(format!("收到画质调整请求: {fps}fps / {bitrate_kbps}kbps / {profile:?}"));
                    }
                    None => break,
                }
            }
            by_user = &mut stop_rx => {
                stopped_by_user = by_user == Ok(true);
                break;
            }
        }
    }

    running.store(false, Ordering::Release);
    for event in server.release_held() {
        input::inject_input(&event, *bounds.lock().unwrap());
    }
    if stopped_by_user {
        server.stop_sharing().await;
    } else {
        server.shutdown().await;
    }
    let _ = video_thread.join();
    if let Some(h) = audio_thread {
        let _ = h.join();
    }
    Ok(())
}
