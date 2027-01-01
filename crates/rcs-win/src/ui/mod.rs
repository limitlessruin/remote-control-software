mod autostart;
mod tray;

pub use tray::already_running;

use crate::client::{ClientConnectParams, ClientLauncher, ClientTarget};
use crate::config::{detect_local_ips, AppConfig, SavedDevice, SavedProfile};
use crate::host::{HostController, HostStartParams};
use crate::log_store::LogStore;
use rcs_protocol::PeerInfo;
use serde::{Deserialize, Serialize};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tao::dpi::LogicalSize;
use tao::event::{Event, WindowEvent};
use tao::event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy};
use tao::platform::windows::WindowBuilderExtWindows;
use tao::window::{Icon, Theme, Window, WindowBuilder};
use wry::WebViewBuilder;

/// 主界面固定尺寸（逻辑像素），与 macOS 端 `MainWindowMetrics.homeSize` 保持一致。
const HOME_WIDTH: f64 = 1000.0;
const HOME_HEIGHT: f64 = 640.0;
/// Tao 创建无边框窗口时仍会加上系统标题栏尺寸，缩放时需一并预留任务栏空间。
const SCREEN_CHROME_HEIGHT: f64 = 90.0;
/// 与 .app-shell.windows 的底色一致，避免 WebView 初始化时闪烁。
const SHELL_COLOR: (u8, u8, u8, u8) = (237, 242, 248, 255);

const UI_HTML: &str = include_str!("../../../../ui/dist/index.html");

#[derive(Debug)]
enum UserEvent {
    IpcMessage(String),
    CloseRequested,
    ShowWindow,
    Quit,
    PushState,
    Toast(String),
    AutoRefreshPeers,
}

#[derive(Default)]
struct RelayDiscoveryState {
    loading: bool,
    peers: Vec<PeerInfo>,
    error: Option<String>,
}

// MARK: - Wire DTOs matching ui/src/types.ts

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeStatePayload {
    wallpaper_revision: u64,
    platform: &'static str,
    config: BridgeConfig,
    online_peers: Vec<BridgePeer>,
    saved_devices: Vec<BridgeSavedDevice>,
    is_refreshing: bool,
    discovery_error: Option<String>,
    host: BridgeHostStatus,
    client: BridgeClientStatus,
    permissions: BridgePermissions,
    logs: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeConfig {
    allow_tools: bool,
    relay_addr: String,
    relay_token: String,
    token: String,
    client_name: String,
    force_relay: bool,
    client_audio: bool,
    swap_cmd_ctrl: bool,
    host_port: u16,
    host_name: String,
    host_fps: u32,
    host_bitrate_kbps: u32,
    host_audio: bool,
    launch_at_login: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgePeer {
    device_id: String,
    name: String,
    platform: String,
    lan_addrs: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeSavedDevice {
    id: String,
    name: String,
    address: String,
    device_id: Option<String>,
    platform: String,
    token: String,
    profile: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeHostStatus {
    tool_connections: u32,
    supported: bool,
    running: bool,
    device_id: String,
    bound_port: u16,
    resolution: String,
    encoded_fps: f64,
    connected_clients: usize,
    status_message: String,
    last_error: Option<String>,
    local_addresses: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgeClientStatus {
    connecting: bool,
    connected: bool,
    host_name: String,
    route_label: String,
    last_error: Option<String>,
    error_kind: Option<&'static str>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct BridgePermissions {
    required: bool,
    screen_recording: bool,
    accessibility: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct IncomingMessage {
    #[serde(rename = "type")]
    kind: String,
    #[serde(default)]
    silent: Option<bool>,
    #[serde(default)]
    payload: Option<IncomingPayload>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct IncomingPayload {
    allow_tools: Option<bool>,
    // connect
    wallpaper_key: Option<String>,
    device_id: Option<String>,
    direct_addr: Option<String>,
    token: Option<String>,
    profile: Option<String>,
    max_height: Option<u32>,
    force_relay: Option<bool>,
    name: Option<String>,

    // saveConfig
    relay_addr: Option<String>,
    relay_token: Option<String>,
    client_audio: Option<bool>,
    host_port: Option<u16>,
    host_fps: Option<u32>,
    host_bitrate_kbps: Option<u32>,
    host_audio: Option<bool>,
    launch_at_login: Option<bool>,

    // addSavedDevice / removeSavedDevice
    id: Option<String>,
    platform: Option<String>,
    address: Option<String>,

    // copyText
    text: Option<String>,
}

fn home_scale(screen: LogicalSize<f64>) -> f64 {
    (screen.width / HOME_WIDTH)
        .min((screen.height - SCREEN_CHROME_HEIGHT) / HOME_HEIGHT)
        .clamp(0.5, 1.0)
}

pub struct RcsApp {
    tools: rcs_tools::Tools,
    config: AppConfig,
    force_relay: bool,
    launch_at_login: bool,
    local_ips: Vec<(String, String)>,
    host: Arc<HostController>,
    client: Arc<ClientLauncher>,
    logs: LogStore,
    discovery: Arc<Mutex<RelayDiscoveryState>>,
    proxy: EventLoopProxy<UserEvent>,
    last_pushed_json: String,
}

impl RcsApp {
    pub fn run(logs: LogStore, background: bool) -> anyhow::Result<()> {
        let event_loop = EventLoopBuilder::<UserEvent>::with_user_event().build();
        let proxy = event_loop.create_proxy();

        // 主界面不可缩放、不可最大化；全屏只属于独立的串流窗口。
        // 小屏或高 DPI 下放不下时，窗口与页面等比缩小。
        let scale = event_loop
            .primary_monitor()
            .map(|m| home_scale(m.size().to_logical(m.scale_factor())))
            .unwrap_or(1.0);
        let mut builder = WindowBuilder::new()
            .with_title("RCS 远程")
            .with_theme(Some(Theme::Light))
            .with_background_color(SHELL_COLOR)
            .with_decorations(false)
            .with_undecorated_shadow(true)
            .with_inner_size(LogicalSize::new(HOME_WIDTH * scale, HOME_HEIGHT * scale))
            .with_resizable(false)
            .with_maximizable(false)
            .with_visible(!background);
        if let Some(icon) = load_app_icon() {
            builder = builder.with_window_icon(Some(icon));
        }
        let window = builder
            .build(&event_loop)
            .map_err(|e| anyhow::anyhow!("创建窗口失败: {e}"))?;

        let ipc_proxy = proxy.clone();
        let webview = WebViewBuilder::new()
            .with_background_color(SHELL_COLOR)
            .with_html(UI_HTML)
            .with_navigation_handler(|url| {
                url == "about:blank" || {
                    // WebView2 presents NavigateToString as a data URL. Match only our bundled page.
                    use base64::{engine::general_purpose::STANDARD, Engine};
                    url.strip_prefix("data:text/html;charset=utf-8;base64,")
                        .is_some_and(|data| data == STANDARD.encode(UI_HTML))
                }
            })
            .with_ipc_handler(move |req| {
                let _ = ipc_proxy.send_event(UserEvent::IpcMessage(req.body().clone()));
            })
            .build(&window)
            .map_err(|e| anyhow::anyhow!("初始化 WebView2 失败（请确认已安装 Microsoft Edge WebView2 Runtime）: {e}"))?;
        if scale < 1.0 {
            let _ = webview.zoom(scale);
        }

        let mut app = Self::new(logs, proxy.clone());
        let tray = tray::Tray::new(proxy.clone())
            .inspect_err(|e| tracing::warn!("no tray icon: {e}"))
            .ok();

        // Background ticker: keeps live host/client/log state synced every 500ms and refreshes peers every 15s
        let tick_proxy = proxy.clone();
        std::thread::spawn(move || {
            let mut last_refresh = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(500));
                if tick_proxy.send_event(UserEvent::PushState).is_err() {
                    break;
                }
                if last_refresh.elapsed() >= Duration::from_secs(15) {
                    last_refresh = Instant::now();
                    if tick_proxy.send_event(UserEvent::AutoRefreshPeers).is_err() {
                        break;
                    }
                }
            }
        });

        event_loop.run(move |event, _, control_flow| {
            *control_flow = ControlFlow::Wait;

            match event {
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                }
                | Event::UserEvent(UserEvent::CloseRequested) => {
                    match tray.as_ref().filter(|t| t.is_shown()) {
                        Some(tray) => {
                            app.config.save();
                            window.set_visible(false);
                            tray.explain_hidden();
                        }
                        // Nothing could bring the window back.
                        None => {
                            let _ = app.proxy.send_event(UserEvent::Quit);
                        }
                    }
                }
                Event::UserEvent(UserEvent::ShowWindow) => {
                    window.set_visible(true);
                    window.set_minimized(false);
                    window.set_focus();
                }
                Event::UserEvent(UserEvent::Quit) => {
                    if let Some(tray) = &tray {
                        tray.remove();
                    }
                    app.host.stop(false);
                    app.host.wait_stopped(Duration::from_secs(4));
                    app.config.save();
                    *control_flow = ControlFlow::Exit;
                }
                Event::UserEvent(UserEvent::IpcMessage(raw)) => {
                    app.handle_ipc(&raw, &window, &webview);
                }
                Event::UserEvent(UserEvent::PushState) => {
                    app.push_state_if_changed(&webview, false);
                }
                Event::UserEvent(UserEvent::Toast(msg)) => {
                    push_toast(&webview, &msg);
                }
                Event::UserEvent(UserEvent::AutoRefreshPeers) => {
                    if !app.config.relay_addr.trim().is_empty() {
                        app.refresh_online_peers();
                    }
                }
                _ => {}
            }
        });
    }

    fn new(logs: LogStore, proxy: EventLoopProxy<UserEvent>) -> Self {
        let config = AppConfig::load();
        let local_ips = detect_local_ips();
        let host = Arc::new(HostController::new());
        let client = Arc::new(ClientLauncher::new());
        let discovery = Arc::new(Mutex::new(RelayDiscoveryState::default()));

        logs.info(format!(
            "RCS 启动完成 | 本机设备号: {} | 公网服: {}",
            config.device_id,
            if config.relay_addr.is_empty() {
                "未配置"
            } else {
                &config.relay_addr
            }
        ));

        rcs_net::tools::allow(config.allow_tools);
        let app = Self {
            tools: Default::default(),
            config,
            force_relay: false,
            launch_at_login: autostart::is_enabled(),
            local_ips,
            host,
            client,
            logs,
            discovery,
            proxy,
            last_pushed_json: String::new(),
        };

        if app.config.auto_start_host {
            app.start_host();
        }
        if !app.config.relay_addr.trim().is_empty() {
            app.refresh_online_peers();
        }
        app
    }

    fn handle_ipc(&mut self, raw: &str, window: &Window, webview: &wry::WebView) {
        let Ok(msg) = serde_json::from_str::<IncomingMessage>(raw) else {
            return;
        };
        let p = msg.payload.unwrap_or_default();

        match msg.kind.as_str() {
            "dragWindow" => {
                let _ = window.drag_window();
            }
            "minimizeWindow" => window.set_minimized(true),
            "closeWindow" => {
                let _ = self.proxy.send_event(UserEvent::CloseRequested);
            }
            "getWallpaper" => {
                if let Some(key) = p.id {
                    let jpeg = crate::wallpaper::load(&key);
                    let args = serde_json::json!([key, jpeg]);
                    let _ = webview.evaluate_script(&format!("window.__rcsOnWallpaper?.(...{args})"));
                }
            }
            "tools" => {
                if let Some(text) = p.text {
                    let reply = self.tools.dispatch(&text);
                    if !reply.is_empty() {
                        let _ = webview.evaluate_script(&format!("window.__rcsTools?.({reply})"));
                    }
                }
            }
            "getState" => {
                self.push_state_if_changed(webview, true);
            }
            "refreshPeers" => {
                self.refresh_online_peers();
                if !msg.silent.unwrap_or(false) {
                    push_toast(webview, "正在同步公网在线设备...");
                }
                self.push_state_if_changed(webview, true);
            }
            "toggleHost" => {
                let running = self.host.is_running();
                // The switch comes back the way it was left.
                self.config.auto_start_host = !running;
                self.config.save();
                if running {
                    self.host.stop(true);
                    self.logs.info("已停止本机被控");
                    push_toast(webview, "已停止本机被控");
                } else {
                    self.start_host();
                    push_toast(webview, "已开启本机被控，正在上线公网服务器");
                }
                self.refresh_online_peers();
                self.push_state_if_changed(webview, true);
            }
            "connect" => {
                let dev_id_opt = p
                    .device_id
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let direct_addr_opt = p
                    .direct_addr
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());

                if is_self_target(
                    &self.config.device_id,
                    self.config.host_port,
                    &self.local_ips,
                    dev_id_opt.as_deref(),
                    direct_addr_opt.as_deref(),
                ) {
                    self.logs.warn("已阻止远程连接本机（防止无限镜像）");
                    push_toast(webview, "不能远程控制本机（会造成无限镜像）");
                    self.push_state_if_changed(webview, true);
                    return;
                }

                let profile = parse_profile(p.profile.as_deref());
                let token = p
                    .token
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| self.config.host_token.clone());
                let force_relay = p.force_relay.unwrap_or(self.force_relay);
                let relay = self.config.relay_addr.trim().to_string();

                let target = if let Some(dev_id) = dev_id_opt {
                    if !relay.is_empty() {
                        ClientTarget::RelayDevice {
                            relay_addr: relay,
                            relay_token: self.config.relay_token(),
                            device_id: dev_id,
                            force_relay,
                        }
                    } else if let Some(addr) = direct_addr_opt {
                        ClientTarget::Direct(addr)
                    } else {
                        self.logs.error("请先在设置中填写公网服务器地址");
                        push_toast(webview, "请先在「设置」中填写公网服务器地址");
                        return;
                    }
                } else if let Some(addr) = direct_addr_opt {
                    ClientTarget::Direct(addr)
                } else {
                    self.logs.error("该设备缺少设备号或直连地址");
                    push_toast(webview, "该设备缺少设备号或直连地址");
                    return;
                };

                self.client.launch(
                    ClientConnectParams {
                        wallpaper_key: p.wallpaper_key,
                        target,
                        token,
                        profile: profile.into(),
                        max_height: p.max_height.unwrap_or(0),
                        audio_enabled: self.config.client_audio,
                    },
                    self.logs.clone(),
                );
                self.push_state_if_changed(webview, true);
            }
            "saveConfig" => {
                let mut dirty = false;
                if let Some(enabled) = p.allow_tools {
                    self.config.allow_tools = enabled;
                    rcs_net::tools::allow(enabled);
                    dirty = true;
                }
                if let Some(v) = p.relay_addr {
                    self.config.relay_addr = v;
                    dirty = true;
                }
                if let Some(v) = p.relay_token {
                    self.config.relay_token = Some(v);
                    dirty = true;
                }
                if let Some(v) = p.token {
                    self.config.host_token = v;
                    dirty = true;
                }
                if let Some(v) = p.force_relay {
                    self.force_relay = v;
                }
                if let Some(v) = p.client_audio {
                    self.config.client_audio = v;
                    dirty = true;
                }
                if let Some(v) = p.host_port {
                    self.config.host_port = v;
                    dirty = true;
                }
                if let Some(v) = p.host_fps {
                    self.config.host_fps = v;
                    dirty = true;
                }
                if let Some(v) = p.host_bitrate_kbps {
                    self.config.host_bitrate_kbps = v;
                    dirty = true;
                }
                if let Some(v) = p.host_audio {
                    self.config.host_audio = v;
                    dirty = true;
                }
                if let Some(v) = p.launch_at_login {
                    if let Err(message) = autostart::set(v) {
                        let _ = self.proxy.send_event(UserEvent::Toast(message.into()));
                    }
                    self.launch_at_login = autostart::is_enabled();
                }
                if dirty {
                    self.config.save();
                }
                self.push_state_if_changed(webview, true);
            }
            "addSavedDevice" => {
                let dev_id = p
                    .device_id
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty());
                let addr = p.address.unwrap_or_default().trim().to_string();
                let name_raw = p.name.unwrap_or_default().trim().to_string();
                let name = if !name_raw.is_empty() {
                    name_raw
                } else if let Some(id) = &dev_id {
                    id.clone()
                } else {
                    addr.clone()
                };
                if dev_id.is_none() && addr.is_empty() {
                    return;
                }
                let token = p
                    .token
                    .filter(|s| !s.is_empty())
                    // Empty follows the shared password when that changes.
                    .filter(|s| *s != self.config.host_token)
                    .unwrap_or_default();
                self.config.devices.push(SavedDevice {
                    name: name.clone(),
                    address: addr,
                    device_id: dev_id,
                    platform: p.platform.unwrap_or_else(|| "windows".into()),
                    token,
                    profile: parse_profile(p.profile.as_deref()),
                });
                self.config.save();
                self.logs.info(format!("已保存设备: {name}"));
                push_toast(webview, &format!("已添加设备: {name}"));
                self.push_state_if_changed(webview, true);
            }
            "removeSavedDevice" => {
                if let Some(id) = p.id {
                    if let Some(idx) = id
                        .strip_prefix("saved-")
                        .and_then(|s| s.parse::<usize>().ok())
                    {
                        if idx < self.config.devices.len() {
                            let removed = self.config.devices.remove(idx);
                            self.config.save();
                            self.logs.info(format!("已移除收藏设备: {}", removed.name));
                            self.push_state_if_changed(webview, true);
                        }
                    }
                }
            }
            "copyText" => {
                if let Some(text) = p.text {
                    if let Ok(mut cb) = arboard::Clipboard::new() {
                        let _ = cb.set_text(text);
                    }
                }
            }
            "clearLogs" => {
                self.logs.clear();
                self.push_state_if_changed(webview, true);
            }
            _ => {}
        }
    }

    fn start_host(&self) {
        let bind_addr: SocketAddr = format!("0.0.0.0:{}", self.config.host_port)
            .parse()
            .unwrap_or_else(|_| "0.0.0.0:29500".parse().unwrap());
        let relay = self.config.relay_addr.trim();
        let params = HostStartParams {
            bind_addr,
            token: self.config.host_token.clone(),
            fps: self.config.host_fps,
            bitrate_kbps: self.config.host_bitrate_kbps,
            monitor: self.config.host_monitor,
            audio_enabled: self.config.host_audio,
            relay_addr: if relay.is_empty() {
                None
            } else {
                Some(relay.to_string())
            },
            relay_token: self.config.relay_token(),
            device_id: self.config.device_id.clone(),
        };
        if let Err(err) = self.host.start(params, self.logs.clone()) {
            self.logs.error(format!("启动被控端失败: {err:#}"));
            let _ = self
                .proxy
                .send_event(UserEvent::Toast(format!("启动被控端失败: {err}")));
        }
    }

    fn refresh_online_peers(&self) {
        let relay = self.config.relay_addr.trim().to_string();
        if relay.is_empty() {
            return;
        }
        let token = self.config.relay_token();
        let disc = self.discovery.clone();
        let logs = self.logs.clone();
        let proxy = self.proxy.clone();
        if let Ok(mut d) = disc.lock() {
            d.loading = true;
            d.error = None;
        }
        std::thread::spawn(move || {
            let res = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(anyhow::Error::from)
                .and_then(|rt| rt.block_on(rcs_net::list_online_peers(&relay, &token)));
            match res {
                Ok(peers) => {
                    if let Ok(mut d) = disc.lock() {
                        d.loading = false;
                        d.peers = peers;
                        d.error = None;
                    }
                }
                Err(err) => {
                    let msg = format!("{err:#}");
                    logs.warn(format!("刷新公网在线设备失败: {msg}"));
                    if let Ok(mut d) = disc.lock() {
                        d.loading = false;
                        d.error = Some(msg);
                    }
                }
            }
            let _ = proxy.send_event(UserEvent::PushState);
        });
    }

    fn build_state_json(&self) -> Option<String> {
        let (is_refreshing, peers, discovery_error) = self
            .discovery
            .lock()
            .map(|d| (d.loading, d.peers.clone(), d.error.clone()))
            .unwrap_or((false, Vec::new(), None));

        let host_st = self.host.status();
        let client_st = self.client.status();
        let comp_name =
            std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".to_string());

        let payload = BridgeStatePayload {
            wallpaper_revision: client_st.wallpaper_revision,
            platform: "windows",
            config: BridgeConfig {
                allow_tools: self.config.allow_tools,
                relay_addr: self.config.relay_addr.clone(),
                relay_token: self.config.relay_token(),
                token: self.config.host_token.clone(),
                client_name: comp_name.clone(),
                force_relay: self.force_relay,
                client_audio: self.config.client_audio,
                swap_cmd_ctrl: false,
                host_port: self.config.host_port,
                host_name: comp_name,
                host_fps: self.config.host_fps,
                host_bitrate_kbps: self.config.host_bitrate_kbps,
                host_audio: self.config.host_audio,
                launch_at_login: self.launch_at_login,
            },
            online_peers: peers
                .into_iter()
                .map(|p| BridgePeer {
                    device_id: p.device_id,
                    name: p.name,
                    platform: p.platform,
                    lan_addrs: p.lan_addrs,
                })
                .collect(),
            saved_devices: self
                .config
                .devices
                .iter()
                .enumerate()
                .map(|(idx, sd)| BridgeSavedDevice {
                    id: format!("saved-{idx}"),
                    name: sd.name.clone(),
                    address: sd.address.clone(),
                    device_id: sd.device_id.clone(),
                    platform: sd.platform.clone(),
                    token: sd.token.clone(),
                    profile: profile_to_str(sd.profile),
                })
                .collect(),
            is_refreshing,
            discovery_error,
            host: BridgeHostStatus {
                tool_connections: rcs_net::tools::connections(),
                supported: true,
                running: host_st.running,
                device_id: self.config.device_id.clone(),
                bound_port: self.config.host_port,
                resolution: if host_st.resolution.is_empty() {
                    "-".into()
                } else {
                    host_st.resolution
                },
                encoded_fps: self.config.host_fps as f64,
                connected_clients: host_st.connected_clients.len(),
                status_message: if host_st.running {
                    "运行中".into()
                } else {
                    "未运行".into()
                },
                last_error: host_st.last_error,
                local_addresses: self
                    .local_ips
                    .iter()
                    .map(|(k, ip)| format!("{k} {ip}:{}", self.config.host_port))
                    .collect(),
            },
            client: BridgeClientStatus {
                connecting: client_st.connecting,
                connected: client_st.connected,
                host_name: client_st.host_name,
                route_label: client_st.route_label,
                last_error: client_st.last_error,
                error_kind: client_st.error_kind,
            },
            permissions: BridgePermissions {
                required: false,
                screen_recording: true,
                accessibility: true,
            },
            logs: self.logs.snapshot(),
        };

        serde_json::to_string(&payload).ok()
    }

    fn push_state_if_changed(&mut self, webview: &wry::WebView, force: bool) {
        let Some(json) = self.build_state_json() else {
            return;
        };
        if !force && json == self.last_pushed_json {
            return;
        }
        self.last_pushed_json = json.clone();
        let script = format!("window.__rcsOnState && window.__rcsOnState({json});");
        let _ = webview.evaluate_script(&script);
    }
}

fn push_toast(webview: &wry::WebView, msg: &str) {
    if let Ok(quoted) = serde_json::to_string(msg) {
        let script = format!("window.__rcsOnToast && window.__rcsOnToast({quoted});");
        let _ = webview.evaluate_script(&script);
    }
}

fn parse_profile(raw: Option<&str>) -> SavedProfile {
    match raw.map(|s| s.to_lowercase()).as_deref() {
        Some("office") => SavedProfile::Office,
        Some("gaming") => SavedProfile::Gaming,
        _ => SavedProfile::Balanced,
    }
}

fn profile_to_str(p: SavedProfile) -> &'static str {
    match p {
        SavedProfile::Office => "office",
        SavedProfile::Balanced => "balanced",
        SavedProfile::Gaming => "gaming",
    }
}

fn load_app_icon() -> Option<Icon> {
    let png_bytes = include_bytes!("../../../../assets/icon_64.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Icon::from_rgba(img.into_raw(), width, height).ok()
}

fn is_self_target(
    own_device_id: &str,
    own_host_port: u16,
    local_ips: &[(String, String)],
    device_id: Option<&str>,
    direct_addr: Option<&str>,
) -> bool {
    let my_id = own_device_id.trim();
    if let Some(target_id) = device_id.map(str::trim).filter(|s| !s.is_empty()) {
        if !my_id.is_empty() && target_id.eq_ignore_ascii_case(my_id) {
            return true;
        }
    }

    if let Some(raw_addr) = direct_addr.map(str::trim).filter(|s| !s.is_empty()) {
        if let Ok(sock) = raw_addr.parse::<SocketAddr>() {
            let ip = sock.ip();
            if ip.is_loopback() || ip.is_unspecified() {
                return true;
            }
            let ip_str = ip.to_string();
            if sock.port() == own_host_port && local_ips.iter().any(|(_, lip)| lip == &ip_str) {
                return true;
            }
        } else {
            let lower = raw_addr.to_ascii_lowercase();
            let host_part = lower
                .strip_prefix('[')
                .and_then(|s| s.split(']').next())
                .unwrap_or_else(|| lower.split(':').next().unwrap_or(&lower));
            if matches!(host_part, "localhost" | "127.0.0.1" | "::1" | "0.0.0.0") {
                return true;
            }
            if local_ips
                .iter()
                .any(|(_, lip)| lip.eq_ignore_ascii_case(host_part))
            {
                let port_matches = lower
                    .rsplit_once(':')
                    .and_then(|(_, p)| p.parse::<u16>().ok())
                    .map(|p| p == own_host_port)
                    .unwrap_or(true);
                if port_matches {
                    return true;
                }
            }
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::is_self_target;

    #[test]
    fn blocks_self_device_loopback_and_local_host_ip() {
        let local_ips = vec![("局域网".to_string(), "192.168.1.50".to_string())];
        assert!(is_self_target("161-322-325", 29500, &local_ips, Some("161-322-325"), None));
        assert!(is_self_target("161-322-325", 29500, &local_ips, None, Some("127.0.0.1:29500")));
        assert!(is_self_target("161-322-325", 29500, &local_ips, None, Some("localhost:29500")));
        assert!(is_self_target("161-322-325", 29500, &local_ips, None, Some("192.168.1.50:29500")));
        assert!(!is_self_target("161-322-325", 29500, &local_ips, Some("999-888-777"), None));
        assert!(!is_self_target("161-322-325", 29500, &local_ips, None, Some("192.168.1.60:29500")));
    }
}
