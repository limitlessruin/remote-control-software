pub mod audio_out;
pub mod decoder;
pub mod window;

use crate::clipboard::ClipboardSync;
use crate::log_store::LogStore;
use anyhow::{Context, Result};
use rcs_net::{ClientEvent, ClientSession, ConnectFailure, FailureKind, LinkMonitor, ReconnectPolicy};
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
    /// The picture height asked for, or 0 for the original size.
    pub max_height: u32,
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
    /// See `FailureKind::code`.
    pub error_kind: Option<&'static str>,
}

impl ClientLiveStatus {
    fn fail(&mut self, failure: ConnectFailure) {
        self.error_kind = Some(failure.kind.code());
        self.last_error = Some(failure.message);
    }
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
            st.error_kind = None;
        }

        std::thread::spawn(move || {
            if let Err(err) = run_blocking_session(params, status.clone(), logs.clone()) {
                let failure = ConnectFailure::of(&err);
                logs.error(format!("远程连接失败: {failure}"));
                if let Ok(mut st) = status.lock() {
                    st.connecting = false;
                    st.connected = false;
                    st.fail(failure);
                }
            }
        });
    }
}

async fn open_session(params: &ClientConnectParams, client_name: &str) -> Result<ClientSession> {
    match &params.target {
        ClientTarget::Direct(addr) => {
            let addr: SocketAddr = addr.parse().with_context(|| {
                format!("无效的地址格式 '{addr}'（应为 IP:端口，如 192.168.1.10:29500）")
            })?;
            ClientSession::connect(addr, params.token.clone(), client_name.into(), params.profile).await
        }
        ClientTarget::RelayDevice { relay_addr, relay_token, device_id, force_relay } => {
            ClientSession::connect_via_relay(
                relay_addr,
                relay_token.clone(),
                device_id.clone(),
                params.token.clone(),
                client_name.into(),
                params.profile,
                *force_relay,
            )
            .await
        }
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

    let wallpaper_key = params.wallpaper_key.clone().unwrap_or_else(|| match &params.target {
        ClientTarget::Direct(addr) => format!("addr:{addr}"),
        ClientTarget::RelayDevice { device_id, .. } => format!("id:{device_id}"),
    });
    match &params.target {
        ClientTarget::Direct(addr) => logs.info(format!("正在直连远程主机 {addr} ...")),
        ClientTarget::RelayDevice { relay_addr, device_id, .. } => logs.info(format!(
            "正在通过公网服务器 {relay_addr} 连接设备 [{device_id}]（P2P 打洞优先，自动中继兜底）..."
        )),
    }
    let mut session = rt.block_on(open_session(&params, &client_name))?;

    if params.max_height != 0 && session.can_scale {
        let _ = rt.block_on(session.set_max_height(params.max_height));
    }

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
    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel();
    let window_open = Arc::new(AtomicBool::new(true));
    let win_open_worker = window_open.clone();
    let logs_worker = logs.clone();
    let audio_enabled = params.audio_enabled;

    let init_title =
        format!("RCS - {host_name} [{route_label}] ({width}x{height}) [F8: 快捷菜单 · F9: 指针锁定]");
    let host_name_worker = host_name.clone();
    let mut route_worker = route_label.clone();
    let status_worker = status.clone();
    let window_res = window::run_window_loop(&init_title, width, height, input_tx, session.can_switch_display, session.can_scale, session.can_power, quick_tx, move |win_handle| {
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
                let mut limit = None;
                let mut max_height = params.max_height;
                let mut link = LinkMonitor::default();
                let mut silent = false;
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
                        _ = tick.tick() => {
                            let now_silent = link.is_silent(session.packets_received(), Instant::now());
                            if now_silent != silent {
                                silent = now_silent;
                                win_handle.set_notice(if silent { window::Notice::Unstable } else { window::Notice::None });
                            }
                        }
                        Some(action) = quick_rx.recv() => {
                            match action {
                                window::QuickAction::Limit(kbps) => {
                                    limit = Some(kbps);
                                    if let Err(err) = session.update_config(session.ack.fps, kbps, profile).await {
                                        logs_worker.warn(format!("调整码率失败: {err}"));
                                    }
                                }
                                window::QuickAction::MaxHeight(height) => {
                                    max_height = height;
                                    if let Err(err) = session.set_max_height(height).await {
                                        logs_worker.warn(format!("调整分辨率失败: {err}"));
                                    }
                                }
                                window::QuickAction::Power(action) => {
                                    match session.power(action).await {
                                        // Ends the session here, or it would try to reconnect.
                                        Ok(()) => {
                                            tokio::time::sleep(Duration::from_millis(300)).await;
                                            win_handle.request_close();
                                        }
                                        Err(err) => logs_worker.warn(format!("电源操作失败: {err}")),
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
                                ended => {
                                    let lost = match ended {
                                        Some(ClientEvent::Disconnected(failure)) => failure,
                                        _ => ConnectFailure::new(FailureKind::Interrupted, "连接已结束"),
                                    };
                                    logs_worker.warn(format!("与 '{host_name}' 断开连接: {lost}"));
                                    session.close();
                                    // Keeps the last picture, and releases what is held.
                                    win_handle.set_notice(window::Notice::Reconnecting);
                                    let policy = ReconnectPolicy::default();
                                    let reconnect = policy.run(lost, || open_session(&params, &client_name));
                                    let result = tokio::select! {
                                        result = reconnect => result,
                                        // Closing the window also ends the attempts.
                                        _ = async {
                                            while win_open_worker.load(Ordering::Acquire) {
                                                tokio::time::sleep(Duration::from_millis(50)).await;
                                            }
                                        } => break,
                                    };
                                    let decoder_for = |s: &ClientSession| decoder::MfH264Decoder::new(s.ack.width, s.ack.height);
                                    let result = result.and_then(|s| match decoder_for(&s) {
                                        Ok(decoder) => Ok((s, decoder)),
                                        Err(err) => Err(ConnectFailure::of(&err)),
                                    });
                                    match result {
                                        Ok((again, new_decoder)) => {
                                            session = again;
                                            decoder = new_decoder;
                                        }
                                        Err(failure) => {
                                            logs_worker.error(format!("重连失败: {failure}"));
                                            if let Ok(mut st) = status_worker.lock() {
                                                st.fail(failure);
                                            }
                                            win_handle.request_close();
                                            break;
                                        }
                                    }
                                    // Input from before belongs to the lost session.
                                    while input_rx.try_recv().is_ok() {}
                                    clipboard.refresh_baseline();
                                    if let Some(kbps) = limit {
                                        let _ = session.update_config(session.ack.fps, kbps, profile).await;
                                    }
                                    if max_height != 0 && session.can_scale {
                                        let _ = session.set_max_height(max_height).await;
                                    }
                                    let _ = session.request_keyframe().await;
                                    route_worker = session.route.label().to_string();
                                    if let Ok(mut st) = status_worker.lock() {
                                        st.route_label = route_worker.clone();
                                    }
                                    (link, silent) = (LinkMonitor::default(), false);
                                    win_handle.set_notice(window::Notice::None);
                                    logs_worker.info(format!("已重新连接到 '{host_name}' [{route_worker}]"));
                                }
                            }
                        }
                    }

                    if last_hud.elapsed() >= Duration::from_secs(1) {
                        let s = session.stats();
                        let rtt_ms = s.rtt_us as f64 / 1000.0;
                        // A session that started through the relay can find a direct path later.
                        if s.route.label() != route_worker {
                            route_worker = s.route.label().to_string();
                            logs_worker.info(format!("连接方式已切换为 [{route_worker}]"));
                            if let Ok(mut st) = status_worker.lock() {
                                st.route_label = route_worker.clone();
                            }
                        }
                        let title = format!(
                            "RCS - {host_name} [{route_worker}] | {frames_in_sec} FPS | RTT {rtt_ms:.1} ms | 丢帧 {} | [F8: 快捷菜单 · F9: 指针锁定]",
                            s.video_frames_dropped
                        );
                        win_handle.set_title(&title);
                        frames_in_sec = 0;
                        last_hud = Instant::now();
                    }
                }
                session.shutdown().await;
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
