pub mod audio_out;
pub mod decoder;
pub mod window;

use crate::clipboard::ClipboardSync;
use crate::log_store::LogStore;
use anyhow::{Context, Result};
use rcs_net::{ClientEvent, ClientSession};
use rcs_protocol::{MediaCodec, StreamProfile};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub enum ClientTarget {
    Direct(String),
    RelayDevice {
        relay_addr: String,
        relay_token: String,
        device_id: String,
        force_relay: bool,
    },
}

#[derive(Debug, Clone)]
pub struct ClientConnectParams {
    pub wallpaper_key: Option<String>,
    pub target: ClientTarget,
    pub token: String,
    pub profile: StreamProfile,
    pub audio_enabled: bool,
}

#[derive(Debug, Clone, Default)]
pub struct ClientLiveStatus {
    pub wallpaper_revision: u64,
    pub connecting: bool,
    pub connected: bool,
    pub host_name: String,
    pub route_label: String,
    pub last_error: Option<String>,
}

pub struct ClientLauncher {
    status: Arc<Mutex<ClientLiveStatus>>,
}

impl ClientLauncher {
    pub fn new() -> Self {
        Self {
            status: Arc::new(Mutex::new(ClientLiveStatus::default())),
        }
    }

    pub fn status(&self) -> ClientLiveStatus {
        self.status
            .lock()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn launch(&self, params: ClientConnectParams, logs: LogStore) {
        let status = self.status.clone();
        if let Ok(mut st) = status.lock() {
            st.connecting = true;
            st.last_error = None;
        }

        std::thread::spawn(move || {
            if let Err(err) = run_blocking_session(params, status.clone(), logs.clone()) {
                let msg = format!("{err:#}");
                logs.error(format!("远程连接失败: {msg}"));
                if let Ok(mut st) = status.lock() {
                    st.connecting = false;
                    st.connected = false;
                    st.last_error = Some(msg);
                }
            }
        });
    }
}

pub fn run_blocking_session(
    params: ClientConnectParams,
    status: Arc<Mutex<ClientLiveStatus>>,
    logs: LogStore,
) -> Result<()> {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()?;

    let client_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Client".into());

    let wallpaper_key = params.wallpaper_key.unwrap_or_else(|| match &params.target {
        ClientTarget::Direct(addr) => format!("addr:{addr}"),
        ClientTarget::RelayDevice { device_id, .. } => format!("id:{device_id}"),
    });
    let mut session = match params.target {
        ClientTarget::Direct(addr_str) => {
            let addr: SocketAddr = addr_str.parse().with_context(|| {
                format!("无效的地址格式 '{addr_str}'（应为 IP:端口，如 192.168.1.10:29500）")
            })?;
            logs.info(format!("正在直连远程主机 {addr} ..."));
            rt.block_on(ClientSession::connect(
                addr,
                params.token,
                client_name,
                params.profile,
            ))?
        }
        ClientTarget::RelayDevice {
            relay_addr,
            relay_token,
            device_id,
            force_relay,
        } => {
            logs.info(format!(
                "正在通过公网服务器 {relay_addr} 连接设备 [{device_id}]（P2P 打洞优先，自动中继兜底）..."
            ));
            rt.block_on(ClientSession::connect_via_relay(
                &relay_addr,
                relay_token,
                device_id,
                params.token,
                client_name,
                params.profile,
                force_relay,
            ))?
        }
    };

    let preview = session.receive_wallpaper();
    let preview_status = status.clone();
    rt.spawn(async move {
        let Ok(Ok(jpeg)) = tokio::time::timeout(Duration::from_secs(20), preview).await else {
            return;
        };
        let saved = tokio::task::spawn_blocking(move || {
            crate::wallpaper::store(&wallpaper_key, &jpeg)
        }).await;
        if let Ok(Ok(())) = saved {
            if let Ok(mut st) = preview_status.lock() {
                st.wallpaper_revision += 1;
            }
        }
    });
    let host_name = session.ack.host_name.clone();
    let route_label = session.route.label().to_string();
    let width = session.ack.width;
    let height = session.ack.height;

    logs.info(format!(
        "已连接到 '{host_name}' [{route_label}] ({width}x{height} @ {}fps)",
        session.ack.fps
    ));

    if let Ok(mut st) = status.lock() {
        st.connecting = false;
        st.connected = true;
        st.host_name = host_name.clone();
        st.route_label = route_label.clone();
        st.last_error = None;
    }

    let (quick_tx, mut quick_rx) = tokio::sync::mpsc::unbounded_channel();
    let profile = params.profile;
    let fps = session.ack.fps;
    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel();
    let window_open = Arc::new(AtomicBool::new(true));
    let win_open_worker = window_open.clone();
    let logs_worker = logs.clone();
    let audio_enabled = params.audio_enabled;

    let init_title =
        format!("RCS - {host_name} [{route_label}] ({width}x{height}) [F8: 快捷菜单 · F9: 指针锁定]");
    let host_name_worker = host_name.clone();
    let route_worker = route_label.clone();
    let window_res = window::run_window_loop(&init_title, width, height, input_tx, session.can_switch_display, quick_tx, move |win_handle| {
        std::thread::spawn(move || {
            let host_name = host_name_worker;
            let mut decoder = match decoder::MfH264Decoder::new(width, height) {
                Ok(d) => d,
                Err(err) => {
                    logs_worker.error(format!("初始化 H.264 解码器失败: {err:#}"));
                    win_handle.request_close();
                    return;
                }
            };
            let mut audio_player = if audio_enabled {
                Some(audio_out::AudioPlayer::start())
            } else {
                None
            };

            rt.block_on(async move {
                let mut frames_in_sec = 0u32;
                let mut last_hud = Instant::now();
                let mut tick = tokio::time::interval(Duration::from_millis(100));
                let clipboard = ClipboardSync::new();
                let mut clipboard_tick = tokio::time::interval(Duration::from_millis(250));
                clipboard_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

                loop {
                    if !win_open_worker.load(Ordering::Acquire) {
                        break;
                    }
                    tokio::select! {
                        _ = tick.tick() => {}
                        Some(action) = quick_rx.recv() => {
                            match action {
                                window::QuickAction::Limit(kbps) => {
                                    if let Err(err) = session.update_config(fps, kbps, profile).await {
                                        logs_worker.warn(format!("调整码率失败: {err}"));
                                    }
                                }
                                window::QuickAction::Refresh => { let _ = session.request_keyframe().await; }
                                window::QuickAction::ToggleAudio => {
                                    if audio_player.take().is_none() {
                                        audio_player = Some(audio_out::AudioPlayer::start());
                                    }
                                }
                            }
                        }
                        _ = clipboard_tick.tick() => {
                            if let Some(text) = clipboard.poll_local_change() {
                                let byte_len = text.len();
                                if let Err(err) = session.send_clipboard(text).await {
                                    logs_worker.warn(format!("发送本机剪贴板失败: {err:#}"));
                                } else {
                                    logs_worker.info(format!("已同步本机剪贴板到远端 ({byte_len} 字节)"));
                                }
                            }
                        }
                        Some(inp) = input_rx.recv() => {
                            let _ = session.send_input(inp).await;
                        }
                        ev = session.next_event() => {
                            match ev {
                                Some(ClientEvent::VideoFrame(frame)) => {
                                    if frame.codec == MediaCodec::H264AnnexB {
                                        if let Ok(Some(decoded)) = decoder.decode(&frame.data) {
                                            win_handle.present_frame(decoded);
                                            frames_in_sec += 1;
                                        }
                                    }
                                }
                                Some(ClientEvent::AudioFrame(frame)) => {
                                    if let Some(player) = &audio_player {
                                        if frame.codec == MediaCodec::PcmS16Le48kStereo {
                                            player.push_pcm_s16le(&frame.data);
                                        }
                                    }
                                }
                                Some(ClientEvent::ClipboardText(text)) => {
                                    match clipboard.apply_remote(&text) {
                                        Ok(true) => logs_worker.info(format!("已同步远端剪贴板到本机 ({} 字节)", text.len())),
                                        Ok(false) => {}
                                        Err(err) => logs_worker.warn(format!("写入本机剪贴板失败: {err:#}")),
                                    }
                                }
                                Some(ClientEvent::Disconnected(reason)) => {
                                    logs_worker.warn(format!("与 '{host_name}' 断开连接: {reason}"));
                                    win_handle.request_close();
                                    break;
                                }
                                None => {
                                    win_handle.request_close();
                                    break;
                                }
                            }
                        }
                    }

                    if last_hud.elapsed() >= Duration::from_secs(1) {
                        let s = session.stats();
                        let rtt_ms = s.rtt_us as f64 / 1000.0;
                        let title = format!(
                            "RCS - {host_name} [{route_worker}] | {frames_in_sec} FPS | RTT {rtt_ms:.1} ms | 丢帧 {} | [F8: 快捷菜单 · F9: 指针锁定]",
                            s.video_frames_dropped
                        );
                        win_handle.set_title(&title);
                        frames_in_sec = 0;
                        last_hud = Instant::now();
                    }
                }
                session.close();
                drop(audio_player);
            });
        });
    });

    window_open.store(false, Ordering::Release);
    if let Ok(mut st) = status.lock() {
        st.connecting = false;
        st.connected = false;
    }
    logs.info(format!("串流窗口已关闭 ({host_name})"));
    window_res
}
