use crate::client::{ClientConnectParams, ClientLauncher, ClientTarget};
use crate::config::{detect_local_ips, AppConfig, SavedDevice, SavedProfile};
use crate::host::{HostController, HostStartParams};
use crate::log_store::LogStore;
use eframe::egui;
use rcs_protocol::PeerInfo;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

// Clean UU-Remote-inspired light theme palette
const BG_TOPBAR: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const BG_SIDEBAR: egui::Color32 = egui::Color32::from_rgb(246, 248, 251);
const BG_MAIN: egui::Color32 = egui::Color32::from_rgb(255, 255, 255);
const BG_CARD: egui::Color32 = egui::Color32::from_rgb(247, 249, 252);
const BG_SELECTED: egui::Color32 = egui::Color32::from_rgb(233, 238, 246);
const BORDER_SUBTLE: egui::Color32 = egui::Color32::from_rgb(232, 236, 242);
const TEXT_PRIMARY: egui::Color32 = egui::Color32::from_rgb(24, 30, 42);
const TEXT_SECONDARY: egui::Color32 = egui::Color32::from_rgb(107, 114, 128);
const TEXT_MUTED: egui::Color32 = egui::Color32::from_rgb(148, 156, 169);
const BRAND_BLUE: egui::Color32 = egui::Color32::from_rgb(37, 99, 235);
const ONLINE_GREEN: egui::Color32 = egui::Color32::from_rgb(34, 197, 94);
const ONLINE_BG: egui::Color32 = egui::Color32::from_rgb(232, 248, 238);
const OFFLINE_BG: egui::Color32 = egui::Color32::from_rgb(238, 241, 245);
const DANGER_RED: egui::Color32 = egui::Color32::from_rgb(220, 38, 38);

#[derive(Debug, Clone, PartialEq, Eq)]
enum NavView {
    Device(String), // key: "online:<device_id>" or "saved:<index>"
    AllDevices,
    Assist,
    Favorites,
    Settings,
    Logs,
}

#[derive(Clone)]
struct UnifiedDevice {
    key: String,
    name: String,
    platform: String,
    online: bool,
    device_id: Option<String>,
    direct_addr: Option<String>,
    token: String,
    profile: SavedProfile,
    saved_index: Option<usize>,
    is_self: bool,
}

#[derive(Default)]
struct RelayDiscoveryState {
    loading: bool,
    peers: Vec<PeerInfo>,
    error: Option<String>,
}

pub struct RcsApp {
    view: NavView,
    my_devices_expanded: bool,
    assist_expanded: bool,

    config: AppConfig,
    local_ips: Vec<(String, String)>,
    host: Arc<HostController>,
    client: Arc<ClientLauncher>,
    logs: LogStore,
    discovery: Arc<Mutex<RelayDiscoveryState>>,
    last_auto_refresh: Instant,

    // Textures loaded once on GPU
    logo_tex: Option<egui::TextureHandle>,
    hero_tex: Option<egui::TextureHandle>,

    // Assist / Add-device inputs
    assist_device_id: String,
    assist_token: String,
    assist_profile: SavedProfile,
    force_relay: bool,

    show_add_modal: bool,
    new_dev_name: String,
    new_dev_addr: String,
    new_dev_id: String,
    new_dev_platform: String,
    new_dev_token: String,
    new_dev_profile: SavedProfile,

    host_port_text: String,
    toast: Option<(String, Instant)>,
}

impl RcsApp {
    pub fn run(logs: LogStore) -> anyhow::Result<()> {
        let mut viewport = egui::ViewportBuilder::default()
            .with_inner_size([1020.0, 680.0])
            .with_min_inner_size([860.0, 580.0])
            .with_title("RCS 远程");
        if let Some(icon) = load_app_icon() {
            viewport = viewport.with_icon(Arc::new(icon));
        }
        let options = eframe::NativeOptions {
            viewport,
            ..Default::default()
        };

        eframe::run_native(
            "RCS 远程",
            options,
            Box::new(move |cc| {
                configure_cjk_fonts(&cc.egui_ctx);
                configure_light_theme(&cc.egui_ctx);
                Ok(Box::new(Self::new(&cc.egui_ctx, logs)))
            }),
        )
        .map_err(|e| anyhow::anyhow!("启动图形界面失败: {e}"))
    }

    fn new(ctx: &egui::Context, logs: LogStore) -> Self {
        let config = AppConfig::load();
        let local_ips = detect_local_ips();
        let host = Arc::new(HostController::new());
        let client = Arc::new(ClientLauncher::new());
        let discovery = Arc::new(Mutex::new(RelayDiscoveryState::default()));

        let logo_tex = load_texture_from_bytes(
            ctx,
            "rcs_logo",
            include_bytes!("../../../../assets/icon_64.png"),
        );
        let hero_tex = load_texture_from_bytes(
            ctx,
            "rcs_hero",
            include_bytes!("../../../../assets/hero_banner.jpg"),
        );

        let initial_view = if !config.devices.is_empty() {
            NavView::Device("saved:0".into())
        } else {
            NavView::AllDevices
        };

        let host_port_text = config.host_port.to_string();
        let assist_token = config.host_token.clone();
        let new_dev_token = config.host_token.clone();

        logs.info(format!(
            "RCS 启动完成 | 本机设备号: {} | 公网服: {}",
            config.device_id,
            if config.relay_addr.is_empty() {
                "未配置"
            } else {
                &config.relay_addr
            }
        ));

        let app = Self {
            view: initial_view,
            my_devices_expanded: true,
            assist_expanded: true,
            config,
            local_ips,
            host,
            client,
            logs,
            discovery,
            last_auto_refresh: Instant::now(),
            logo_tex,
            hero_tex,
            assist_device_id: String::new(),
            assist_token,
            assist_profile: SavedProfile::Balanced,
            force_relay: false,
            show_add_modal: false,
            new_dev_name: String::new(),
            new_dev_addr: String::new(),
            new_dev_id: String::new(),
            new_dev_platform: "macos".into(),
            new_dev_token,
            new_dev_profile: SavedProfile::Balanced,
            host_port_text,
            toast: None,
        };

        if app.config.auto_start_host {
            app.start_host();
        }
        if !app.config.relay_addr.trim().is_empty() {
            app.refresh_online_peers();
        }
        app
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }

    fn unified_devices(&self) -> Vec<UnifiedDevice> {
        let online_peers = self
            .discovery
            .lock()
            .map(|d| d.peers.clone())
            .unwrap_or_default();

        let mut list: Vec<UnifiedDevice> = Vec::new();
        let mut matched_saved = vec![false; self.config.devices.len()];

        // 1. Online devices from public relay first
        for peer in &online_peers {
            let is_self = peer.device_id == self.config.device_id;
            // Check if matches any saved device
            let mut saved_idx = None;
            for (idx, sd) in self.config.devices.iter().enumerate() {
                if sd.device_id.as_deref() == Some(peer.device_id.as_str())
                    || sd.name.eq_ignore_ascii_case(&peer.name)
                {
                    saved_idx = Some(idx);
                    matched_saved[idx] = true;
                    break;
                }
            }
            let (token, profile, direct_addr) = if let Some(idx) = saved_idx {
                let sd = &self.config.devices[idx];
                (
                    sd.token.clone(),
                    sd.profile,
                    if sd.address.is_empty() {
                        peer.lan_addrs.first().cloned()
                    } else {
                        Some(sd.address.clone())
                    },
                )
            } else {
                (
                    self.config.host_token.clone(),
                    SavedProfile::Balanced,
                    peer.lan_addrs.first().cloned(),
                )
            };

            list.push(UnifiedDevice {
                key: format!("online:{}", peer.device_id),
                name: if is_self {
                    format!("{} (本机)", peer.name)
                } else {
                    peer.name.clone()
                },
                platform: peer.platform.clone(),
                online: true,
                device_id: Some(peer.device_id.clone()),
                direct_addr,
                token,
                profile,
                saved_index: saved_idx,
                is_self,
            });
        }

        // 2. Remaining saved devices (offline on relay or direct-only)
        for (idx, sd) in self.config.devices.iter().enumerate() {
            if matched_saved[idx] {
                continue;
            }
            let local_loopback = sd.address.starts_with("127.0.0.1:");
            let loopback_online = local_loopback && self.host.is_running();
            list.push(UnifiedDevice {
                key: format!("saved:{idx}"),
                name: sd.name.clone(),
                platform: sd.platform.clone(),
                online: loopback_online,
                device_id: sd.device_id.clone(),
                direct_addr: if sd.address.trim().is_empty() {
                    None
                } else {
                    Some(sd.address.clone())
                },
                token: sd.token.clone(),
                profile: sd.profile,
                saved_index: Some(idx),
                is_self: local_loopback,
            });
        }

        list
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
            device_id: self.config.device_id.clone(),
        };
        if let Err(err) = self.host.start(params, self.logs.clone()) {
            self.logs.error(format!("启动被控端失败: {err:#}"));
        }
    }

    fn refresh_online_peers(&self) {
        let relay = self.config.relay_addr.trim().to_string();
        if relay.is_empty() {
            return;
        }
        let token = self.config.host_token.clone();
        let disc = self.discovery.clone();
        let logs = self.logs.clone();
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
        });
    }

    fn connect_device(&self, dev: &UnifiedDevice, profile_override: Option<SavedProfile>) {
        let profile = profile_override.unwrap_or(dev.profile);
        let relay = self.config.relay_addr.trim().to_string();

        let target = if let Some(dev_id) = &dev.device_id {
            if !relay.is_empty() {
                ClientTarget::RelayDevice {
                    relay_addr: relay,
                    device_id: dev_id.clone(),
                    force_relay: self.force_relay,
                }
            } else if let Some(addr) = &dev.direct_addr {
                ClientTarget::Direct(addr.clone())
            } else {
                self.logs.error("请先在设置中填写公网服务器地址");
                return;
            }
        } else if let Some(addr) = &dev.direct_addr {
            ClientTarget::Direct(addr.clone())
        } else {
            self.logs.error("该设备缺少设备号或直连地址");
            return;
        };

        self.client.launch(
            ClientConnectParams {
                target,
                token: dev.token.clone(),
                profile: profile.into(),
                audio_enabled: self.config.client_audio,
            },
            self.logs.clone(),
        );
    }

    fn render_topbar(&mut self, ctx: &egui::Context) {
        let host_running = self.host.is_running();
        let disc_loading = self.discovery.lock().map(|d| d.loading).unwrap_or(false);

        egui::TopBottomPanel::top("top_bar")
            .exact_height(50.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_TOPBAR)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(16.0, 8.0)),
            )
            .show(ctx, |ui| {
                ui.horizontal_centered(|ui| {
                    // Brand icon + title (UU-style top-left)
                    if let Some(tex) = &self.logo_tex {
                        ui.add(
                            egui::Image::new(tex)
                                .fit_to_exact_size(egui::vec2(24.0, 24.0))
                                .rounding(6.0),
                        );
                    }
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("RCS 远程")
                            .size(15.5)
                            .strong()
                            .color(TEXT_PRIMARY),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        // Logs button
                        let logs_selected = self.view == NavView::Logs;
                        let log_btn = egui::Button::new(
                            egui::RichText::new("日志")
                                .size(12.5)
                                .color(if logs_selected { BRAND_BLUE } else { TEXT_SECONDARY }),
                        )
                        .fill(if logs_selected {
                            BG_SELECTED
                        } else {
                            egui::Color32::TRANSPARENT
                        })
                        .rounding(6.0);
                        if ui.add(log_btn).clicked() {
                            self.view = NavView::Logs;
                        }

                        ui.add_space(6.0);

                        // Refresh online devices button
                        let refresh_txt = if disc_loading { "刷新中..." } else { "⟳ 刷新" };
                        let ref_btn = egui::Button::new(
                            egui::RichText::new(refresh_txt)
                                .size(12.5)
                                .color(TEXT_SECONDARY),
                        )
                        .fill(BG_CARD)
                        .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                        .rounding(6.0);
                        if ui.add_enabled(!disc_loading, ref_btn).clicked() {
                            self.refresh_online_peers();
                            self.show_toast("正在同步公网在线设备...");
                        }

                        ui.add_space(8.0);

                        // One-click Host toggle pill right in the top bar
                        let (pill_bg, pill_fg, pill_txt) = if host_running {
                            (ONLINE_BG, ONLINE_GREEN, "● 本机被控运行中（点击停止）")
                        } else {
                            (OFFLINE_BG, TEXT_SECONDARY, "○ 开启本机被控")
                        };
                        let pill = egui::Button::new(
                            egui::RichText::new(pill_txt).size(12.5).strong().color(pill_fg),
                        )
                        .fill(pill_bg)
                        .rounding(14.0);
                        if ui.add(pill).clicked() {
                            if host_running {
                                self.host.stop();
                                self.show_toast("已停止本机被控");
                            } else {
                                self.start_host();
                                self.show_toast("已开启本机被控，正在上线公网服务器");
                            }
                            self.refresh_online_peers();
                        }
                    });
                });
            });
    }

    fn render_sidebar(&mut self, ctx: &egui::Context, devices: &[UnifiedDevice]) {
        egui::SidePanel::left("sidebar")
            .resizable(false)
            .exact_width(226.0)
            .frame(
                egui::Frame::none()
                    .fill(BG_SIDEBAR)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .inner_margin(egui::Margin::symmetric(12.0, 14.0)),
            )
            .show(ctx, |ui| {
                // Bottom pinned "设置"
                egui::TopBottomPanel::bottom("sidebar_bottom")
                    .frame(egui::Frame::none().fill(BG_SIDEBAR))
                    .show_inside(ui, |ui| {
                        ui.separator();
                        ui.add_space(6.0);
                        let is_set = self.view == NavView::Settings;
                        if sidebar_item(ui, "⚙", "设置", None, is_set, None) {
                            self.view = NavView::Settings;
                        }
                        ui.add_space(2.0);
                    });

                egui::ScrollArea::vertical().show(ui, |ui| {
                    // Section 1: 我的设备
                    if sidebar_section_header(ui, "🖥", "我的设备", self.my_devices_expanded) {
                        self.my_devices_expanded = !self.my_devices_expanded;
                    }
                    if self.my_devices_expanded {
                        ui.add_space(4.0);
                        for dev in devices {
                            let selected = self.view == NavView::Device(dev.key.clone());
                            let badge = platform_badge(&dev.platform, dev.online);
                            if sidebar_item(
                                ui,
                                badge.0,
                                &dev.name,
                                Some(dev.online),
                                selected,
                                Some(badge.1),
                            ) {
                                self.view = NavView::Device(dev.key.clone());
                            }
                            ui.add_space(2.0);
                        }

                        let all_sel = self.view == NavView::AllDevices;
                        if sidebar_item(ui, "❖", "全部设备", None, all_sel, Some(BRAND_BLUE)) {
                            self.view = NavView::AllDevices;
                        }
                    }

                    ui.add_space(16.0);

                    // Section 2: 远程协助
                    if sidebar_section_header(ui, "⊞", "远程协助", self.assist_expanded) {
                        self.assist_expanded = !self.assist_expanded;
                    }
                    if self.assist_expanded {
                        ui.add_space(4.0);
                        let assist_sel = self.view == NavView::Assist;
                        if sidebar_item(ui, "🔗", "开始协助", None, assist_sel, Some(BRAND_BLUE)) {
                            self.view = NavView::Assist;
                        }
                        ui.add_space(2.0);
                        let fav_sel = self.view == NavView::Favorites;
                        if sidebar_item(ui, "★", "收藏设备", None, fav_sel, Some(BRAND_BLUE)) {
                            self.view = NavView::Favorites;
                        }
                    }
                });
            });
    }

    fn render_device_detail(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        dev: &UnifiedDevice,
    ) {
        let client_status = self.client.status();
        let host_status = self.host.status();

        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.add_space(8.0);

            // Top header: [在线/离线] + Big Device Name + meta
            ui.horizontal(|ui| {
                let (pill_bg, pill_fg, pill_text) = if dev.online {
                    (ONLINE_BG, ONLINE_GREEN, "在线")
                } else {
                    (OFFLINE_BG, TEXT_SECONDARY, "离线")
                };
                egui::Frame::none()
                    .fill(pill_bg)
                    .rounding(12.0)
                    .inner_margin(egui::Margin::symmetric(10.0, 4.0))
                    .show(ui, |ui| {
                        ui.label(
                            egui::RichText::new(pill_text)
                                .size(12.0)
                                .strong()
                                .color(pill_fg),
                        );
                    });

                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(&dev.name)
                        .size(23.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(idx) = dev.saved_index {
                        if ui
                            .add(
                                egui::Button::new(
                                    egui::RichText::new("移除").size(12.0).color(TEXT_SECONDARY),
                                )
                                .fill(BG_CARD)
                                .rounding(6.0),
                            )
                            .clicked()
                        {
                            self.config.devices.remove(idx);
                            self.config.save();
                            self.view = NavView::AllDevices;
                        }
                    }
                    let meta = if let Some(id) = &dev.device_id {
                        format!("{} · 设备号 {}", platform_name(&dev.platform), id)
                    } else if let Some(addr) = &dev.direct_addr {
                        format!("{} · {}", platform_name(&dev.platform), addr)
                    } else {
                        platform_name(&dev.platform).to_string()
                    };
                    ui.label(egui::RichText::new(meta).size(12.5).color(TEXT_MUTED));
                });
            });

            ui.add_space(16.0);

            // Hero Preview Card (UU Remote signature card)
            let card_width = ui.available_width().min(760.0);
            egui::Frame::none()
                .fill(BG_MAIN)
                .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                .rounding(12.0)
                .shadow(egui::epaint::Shadow {
                    offset: egui::vec2(0.0, 4.0),
                    blur: 16.0,
                    spread: 0.0,
                    color: egui::Color32::from_black_alpha(14),
                })
                .show(ui, |ui| {
                    ui.set_width(card_width);

                    // Top hero artwork area
                    let hero_h = (card_width * 0.45).clamp(240.0, 320.0);
                    let (rect, response) = ui.allocate_exact_size(
                        egui::vec2(card_width, hero_h),
                        egui::Sense::click(),
                    );

                    if let Some(tex) = &self.hero_tex {
                        ui.painter().image(
                            tex.id(),
                            rect,
                            egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                            if dev.online {
                                egui::Color32::WHITE
                            } else {
                                egui::Color32::from_rgba_premultiplied(210, 210, 218, 255)
                            },
                        );
                    } else {
                        ui.painter().rect_filled(
                            rect,
                            egui::Rounding {
                                nw: 12.0,
                                ne: 12.0,
                                sw: 0.0,
                                se: 0.0,
                            },
                            egui::Color32::from_rgb(24, 34, 62),
                        );
                    }

                    // Top-left route badge on banner
                    let route_badge = if dev.device_id.is_some() && !self.config.relay_addr.is_empty()
                    {
                        if self.force_relay {
                            "公网加密中继 (1.13.141.84)"
                        } else {
                            "公网 P2P 穿透 · 自动中继兜底"
                        }
                    } else {
                        "局域网 / IP 直连"
                    };
                    let badge_pos = rect.min + egui::vec2(16.0, 14.0);
                    let badge_rect = egui::Rect::from_min_size(badge_pos, egui::vec2(198.0, 26.0));
                    ui.painter().rect_filled(
                        badge_rect,
                        13.0,
                        egui::Color32::from_black_alpha(135),
                    );
                    ui.painter().text(
                        badge_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        route_badge,
                        egui::FontId::proportional(11.5),
                        egui::Color32::from_rgb(230, 240, 255),
                    );

                    // Center primary CTA button overlay
                    let cta_size = egui::vec2(176.0, 46.0);
                    let cta_rect = egui::Rect::from_center_size(rect.center(), cta_size);
                    let hovered = response.hovered();
                    let cta_fill = if client_status.connecting {
                        egui::Color32::from_rgb(96, 145, 245)
                    } else if hovered {
                        egui::Color32::from_rgb(29, 78, 216)
                    } else {
                        BRAND_BLUE
                    };
                    ui.painter().rect_filled(cta_rect, 23.0, cta_fill);
                    ui.painter().rect_stroke(
                        cta_rect,
                        23.0,
                        egui::Stroke::new(1.5, egui::Color32::from_white_alpha(80)),
                    );
                    let cta_label = if client_status.connecting {
                        "正在建立连接..."
                    } else if dev.online {
                        "▶  立即远程控制"
                    } else {
                        "▶  尝试发起连接"
                    };
                    ui.painter().text(
                        cta_rect.center(),
                        egui::Align2::CENTER_CENTER,
                        cta_label,
                        egui::FontId::proportional(15.0),
                        egui::Color32::WHITE,
                    );

                    if response.clicked() && !client_status.connecting {
                        self.connect_device(dev, None);
                    }

                    // Bottom 4-column quick action bar (matches UU Remote screenshot!)
                    egui::Frame::none()
                        .fill(BG_CARD)
                        .rounding(egui::Rounding {
                            nw: 0.0,
                            ne: 0.0,
                            sw: 12.0,
                            se: 12.0,
                        })
                        .inner_margin(egui::Margin::symmetric(10.0, 12.0))
                        .show(ui, |ui| {
                            ui.set_width(card_width - 20.0);
                            ui.columns(4, |cols| {
                                if action_bar_btn(
                                    &mut cols[0],
                                    "🎮  游戏高刷",
                                    !client_status.connecting,
                                ) {
                                    self.connect_device(dev, Some(SavedProfile::Gaming));
                                }
                                if action_bar_btn(
                                    &mut cols[1],
                                    "🖥  办公清晰",
                                    !client_status.connecting,
                                ) {
                                    self.connect_device(dev, Some(SavedProfile::Office));
                                }
                                let relay_lbl = if self.force_relay {
                                    "🌐  中继已强制"
                                } else {
                                    "🌐  智能P2P"
                                };
                                if action_bar_btn(&mut cols[2], relay_lbl, true) {
                                    self.force_relay = !self.force_relay;
                                    self.show_toast(if self.force_relay {
                                        "已切换为强制公网加密中继"
                                    } else {
                                        "已切换为智能 P2P 优先 + 自动中继"
                                    });
                                }
                                if action_bar_btn(&mut cols[3], "📋  复制标识", true) {
                                    let val = dev
                                        .device_id
                                        .clone()
                                        .or_else(|| dev.direct_addr.clone())
                                        .unwrap_or_else(|| dev.name.clone());
                                    ctx.copy_text(val.clone());
                                    self.show_toast(format!("已复制: {val}"));
                                }
                            });
                        });
                });

            if let Some(err) = &client_status.last_error {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(format!("连接失败: {err}"))
                        .size(12.5)
                        .color(DANGER_RED),
                );
            } else if client_status.connected {
                ui.add_space(8.0);
                ui.label(
                    egui::RichText::new(format!(
                        "● 正在串流: {} [{}]（窗口内按 F9 切换游戏指针锁定）",
                        client_status.host_name, client_status.route_label
                    ))
                    .size(12.5)
                    .color(ONLINE_GREEN),
                );
            }

            ui.add_space(22.0);

            // "快速启动" dashed section (matches UU Remote bottom card!)
            ui.label(
                egui::RichText::new("快速启动")
                    .size(14.5)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                // Quick card 1: Local Host quick control
                let q_w = (card_width - 14.0) * 0.5;
                egui::Frame::none()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .rounding(10.0)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_min_size(egui::vec2(q_w - 32.0, 96.0));
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new("本机被控服务")
                                        .strong()
                                        .size(14.0)
                                        .color(TEXT_PRIMARY),
                                );
                                ui.add_space(4.0);
                                ui.label(
                                    egui::RichText::new(format!(
                                        "设备号: {}",
                                        self.config.device_id
                                    ))
                                    .monospace()
                                    .size(13.0)
                                    .color(BRAND_BLUE),
                                );
                                ui.label(
                                    egui::RichText::new(if host_status.running {
                                        format!(
                                            "运行中 · 已连入 {} 台",
                                            host_status.connected_clients.len()
                                        )
                                    } else {
                                        "未开启 · 开启后手机/Mac可随时连本机".into()
                                    })
                                    .size(11.5)
                                    .color(TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let (bg, txt) = if host_status.running {
                                        (DANGER_RED, "停止")
                                    } else {
                                        (BRAND_BLUE, "开启")
                                    };
                                    let btn = egui::Button::new(
                                        egui::RichText::new(txt)
                                            .color(egui::Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(bg)
                                    .rounding(8.0)
                                    .min_size(egui::vec2(64.0, 32.0));
                                    if ui.add(btn).clicked() {
                                        if host_status.running {
                                            self.host.stop();
                                        } else {
                                            self.start_host();
                                        }
                                        self.refresh_online_peers();
                                    }
                                },
                            );
                        });
                    });

                ui.add_space(14.0);

                // Quick card 2: "+ 添加设备" (matches screenshot "+ 添加" dashed area)
                let (add_rect, add_resp) =
                    ui.allocate_exact_size(egui::vec2(q_w, 128.0), egui::Sense::click());
                draw_dashed_rounded_box(
                    ui.painter(),
                    add_rect,
                    10.0,
                    if add_resp.hovered() {
                        BRAND_BLUE
                    } else {
                        egui::Color32::from_rgb(208, 214, 224)
                    },
                    if add_resp.hovered() {
                        egui::Color32::from_rgb(241, 246, 255)
                    } else {
                        BG_CARD
                    },
                );
                let circle_center = add_rect.center() - egui::vec2(0.0, 12.0);
                ui.painter().circle_filled(
                    circle_center,
                    16.0,
                    egui::Color32::from_rgb(232, 236, 244),
                );
                ui.painter().text(
                    circle_center,
                    egui::Align2::CENTER_CENTER,
                    "+",
                    egui::FontId::proportional(20.0),
                    TEXT_SECONDARY,
                );
                ui.painter().text(
                    add_rect.center() + egui::vec2(0.0, 20.0),
                    egui::Align2::CENTER_CENTER,
                    "添加设备",
                    egui::FontId::proportional(13.0),
                    TEXT_SECONDARY,
                );
                if add_resp.clicked() {
                    self.show_add_modal = true;
                }
            });
        });
    }

    fn render_all_devices(&mut self, ui: &mut egui::Ui, devices: &[UnifiedDevice]) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("全部设备")
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let add_btn = egui::Button::new(
                    egui::RichText::new("+ 添加设备").color(egui::Color32::WHITE).strong(),
                )
                .fill(BRAND_BLUE)
                .rounding(8.0);
                if ui.add(add_btn).clicked() {
                    self.show_add_modal = true;
                }
            });
        });
        ui.label(
            egui::RichText::new(format!(
                "当前公网服务器: {} · 在线 {} 台 / 共 {} 台",
                if self.config.relay_addr.is_empty() {
                    "未配置"
                } else {
                    &self.config.relay_addr
                },
                devices.iter().filter(|d| d.online).count(),
                devices.len()
            ))
            .size(12.5)
            .color(TEXT_SECONDARY),
        );
        ui.add_space(14.0);

        egui::ScrollArea::vertical().show(ui, |ui| {
            let mut clicked_connect: Option<UnifiedDevice> = None;
            let mut clicked_open: Option<String> = None;

            for dev in devices {
                egui::Frame::none()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .rounding(10.0)
                    .inner_margin(14.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let badge = platform_badge(&dev.platform, dev.online);
                            egui::Frame::none()
                                .fill(badge.1)
                                .rounding(8.0)
                                .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                .show(ui, |ui| {
                                    ui.label(
                                        egui::RichText::new(badge.0)
                                            .size(16.0)
                                            .color(egui::Color32::WHITE),
                                    );
                                });
                            ui.add_space(8.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(
                                        egui::RichText::new(&dev.name)
                                            .size(15.0)
                                            .strong()
                                            .color(TEXT_PRIMARY),
                                    );
                                    let (bg, fg, txt) = if dev.online {
                                        (ONLINE_BG, ONLINE_GREEN, "在线")
                                    } else {
                                        (OFFLINE_BG, TEXT_SECONDARY, "离线")
                                    };
                                    egui::Frame::none()
                                        .fill(bg)
                                        .rounding(8.0)
                                        .inner_margin(egui::Margin::symmetric(6.0, 1.0))
                                        .show(ui, |ui| {
                                            ui.label(
                                                egui::RichText::new(txt).size(11.0).color(fg),
                                            );
                                        });
                                });
                                let sub = dev
                                    .device_id
                                    .as_ref()
                                    .map(|id| format!("设备号: {id}"))
                                    .or_else(|| dev.direct_addr.clone())
                                    .unwrap_or_default();
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{} · {}",
                                        platform_name(&dev.platform),
                                        sub
                                    ))
                                    .size(12.0)
                                    .color(TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    let btn = egui::Button::new(
                                        egui::RichText::new("远控")
                                            .color(egui::Color32::WHITE)
                                            .strong(),
                                    )
                                    .fill(BRAND_BLUE)
                                    .rounding(7.0)
                                    .min_size(egui::vec2(72.0, 32.0));
                                    if ui.add(btn).clicked() {
                                        clicked_connect = Some(dev.clone());
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new("详情")
                                                .fill(BG_MAIN)
                                                .rounding(7.0)
                                                .min_size(egui::vec2(60.0, 32.0)),
                                        )
                                        .clicked()
                                    {
                                        clicked_open = Some(dev.key.clone());
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(8.0);
            }

            if let Some(dev) = clicked_connect {
                self.connect_device(&dev, None);
            }
            if let Some(key) = clicked_open {
                self.view = NavView::Device(key);
            }
        });
    }

    fn render_assist_view(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let host_status = self.host.status();
        let client_status = self.client.status();

        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("远程协助")
                .size(21.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.label(
            egui::RichText::new("通过 9 位设备号跨公网直连或中继协助他人，无需 Tailscale")
                .size(12.5)
                .color(TEXT_SECONDARY),
        );
        ui.add_space(16.0);

        // Card A: My Device ID (allow being assisted)
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
            .rounding(12.0)
            .inner_margin(18.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(720.0));
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new("本机识别码（让别人连我）")
                                .size(13.5)
                                .color(TEXT_SECONDARY),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new(&self.config.device_id)
                                    .monospace()
                                    .size(26.0)
                                    .strong()
                                    .color(BRAND_BLUE),
                            );
                            ui.add_space(8.0);
                            if ui.button("复制").clicked() {
                                ctx.copy_text(self.config.device_id.clone());
                                self.show_toast("已复制本机设备号");
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "连接密码: {}  ·  本地地址: {}",
                                self.config.host_token,
                                self.local_ips
                                    .iter()
                                    .map(|(k, ip)| format!("{k} {ip}:{}", self.config.host_port))
                                    .collect::<Vec<_>>()
                                    .join(" / ")
                            ))
                            .size(12.0)
                            .color(TEXT_MUTED),
                        );
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (bg, txt) = if host_status.running {
                            (DANGER_RED, "停止被控")
                        } else {
                            (ONLINE_GREEN, "开启被控")
                        };
                        let btn = egui::Button::new(
                            egui::RichText::new(txt)
                                .size(14.0)
                                .strong()
                                .color(egui::Color32::WHITE),
                        )
                        .fill(bg)
                        .rounding(8.0)
                        .min_size(egui::vec2(110.0, 40.0));
                        if ui.add(btn).clicked() {
                            if host_status.running {
                                self.host.stop();
                            } else {
                                self.start_host();
                            }
                            self.refresh_online_peers();
                        }
                    });
                });
            });

        ui.add_space(16.0);

        // Card B: Connect to remote ID
        egui::Frame::none()
            .fill(BG_CARD)
            .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
            .rounding(12.0)
            .inner_margin(18.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width().min(720.0));
                ui.label(
                    egui::RichText::new("控制远程设备")
                        .size(15.0)
                        .strong()
                        .color(TEXT_PRIMARY),
                );
                ui.add_space(10.0);

                egui::Grid::new("assist_grid")
                    .num_columns(2)
                    .spacing([12.0, 10.0])
                    .show(ui, |ui| {
                        ui.label("对方设备号:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.assist_device_id)
                                .desired_width(260.0)
                                .hint_text("输入 9 位设备号，如 482-915-307"),
                        );
                        ui.end_row();

                        ui.label("连接密码:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.assist_token)
                                .desired_width(260.0)
                                .password(true),
                        );
                        ui.end_row();

                        ui.label("串流模式:");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.assist_profile,
                                SavedProfile::Office,
                                "办公清晰",
                            );
                            ui.selectable_value(
                                &mut self.assist_profile,
                                SavedProfile::Balanced,
                                "均衡",
                            );
                            ui.selectable_value(
                                &mut self.assist_profile,
                                SavedProfile::Gaming,
                                "游戏高刷",
                            );
                            ui.checkbox(&mut self.force_relay, "强制走中继");
                        });
                        ui.end_row();
                    });

                ui.add_space(12.0);
                let btn = egui::Button::new(
                    egui::RichText::new(if client_status.connecting {
                        "正在连接..."
                    } else {
                        "立即发起远程协助"
                    })
                    .size(14.0)
                    .strong()
                    .color(egui::Color32::WHITE),
                )
                .fill(BRAND_BLUE)
                .rounding(8.0)
                .min_size(egui::vec2(160.0, 38.0));

                if ui
                    .add_enabled(
                        !client_status.connecting && !self.assist_device_id.trim().is_empty(),
                        btn,
                    )
                    .clicked()
                {
                    let relay = self.config.relay_addr.trim().to_string();
                    if relay.is_empty() {
                        self.show_toast("请先在「设置」中填写公网服务器地址");
                    } else {
                        self.client.launch(
                            ClientConnectParams {
                                target: ClientTarget::RelayDevice {
                                    relay_addr: relay,
                                    device_id: self.assist_device_id.trim().to_string(),
                                    force_relay: self.force_relay,
                                },
                                token: self.assist_token.clone(),
                                profile: self.assist_profile.into(),
                                audio_enabled: self.config.client_audio,
                            },
                            self.logs.clone(),
                        );
                    }
                }
            });
    }

    fn render_favorites_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("收藏设备")
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new("+ 新增收藏").color(egui::Color32::WHITE),
                        )
                        .fill(BRAND_BLUE)
                        .rounding(8.0),
                    )
                    .clicked()
                {
                    self.show_add_modal = true;
                }
            });
        });
        ui.add_space(12.0);

        let mut remove_idx = None;
        let mut connect_idx = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for (idx, dev) in self.config.devices.iter().enumerate() {
                egui::Frame::none()
                    .fill(BG_CARD)
                    .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                    .rounding(10.0)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(
                                    egui::RichText::new(&dev.name)
                                        .size(14.5)
                                        .strong()
                                        .color(TEXT_PRIMARY),
                                );
                                let info = match (&dev.device_id, dev.address.is_empty()) {
                                    (Some(id), false) => format!("设备号 {id} · 直连 {}", dev.address),
                                    (Some(id), true) => format!("设备号 {id}"),
                                    (None, _) => format!("直连 {}", dev.address),
                                };
                                ui.label(
                                    egui::RichText::new(info)
                                        .size(12.0)
                                        .color(TEXT_SECONDARY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("删除").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                egui::RichText::new("连接")
                                                    .color(egui::Color32::WHITE),
                                            )
                                            .fill(BRAND_BLUE)
                                            .rounding(6.0),
                                        )
                                        .clicked()
                                    {
                                        connect_idx = Some(idx);
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(6.0);
            }
        });

        if let Some(idx) = remove_idx {
            self.config.devices.remove(idx);
            self.config.save();
        }
        if let Some(idx) = connect_idx {
            if let Some(sd) = self.config.devices.get(idx).cloned() {
                let udev = UnifiedDevice {
                    key: format!("saved:{idx}"),
                    name: sd.name,
                    platform: sd.platform,
                    online: false,
                    device_id: sd.device_id,
                    direct_addr: if sd.address.is_empty() {
                        None
                    } else {
                        Some(sd.address)
                    },
                    token: sd.token,
                    profile: sd.profile,
                    saved_index: Some(idx),
                    is_self: false,
                };
                self.connect_device(&udev, None);
            }
        }
    }

    fn render_settings_view(&mut self, ui: &mut egui::Ui) {
        let host_running = self.host.is_running();
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new("设置")
                .size(21.0)
                .strong()
                .color(TEXT_PRIMARY),
        );
        ui.add_space(12.0);

        let mut changed = false;

        egui::ScrollArea::vertical().show(ui, |ui| {
            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                .rounding(12.0)
                .inner_margin(18.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().min(720.0));
                    ui.label(
                        egui::RichText::new("网络与公网穿透")
                            .strong()
                            .size(15.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);

                    egui::Grid::new("settings_net")
                        .num_columns(2)
                        .spacing([16.0, 10.0])
                        .show(ui, |ui| {
                            ui.label("公网信令/中继服务器:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.relay_addr)
                                        .desired_width(260.0)
                                        .hint_text("1.13.141.84:29600"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("共享连接密码 (Token):");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.host_token)
                                        .desired_width(260.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("本地 QUIC 端口 (UDP):");
                            ui.add_enabled_ui(!host_running, |ui| {
                                if ui
                                    .add(
                                        egui::TextEdit::singleline(&mut self.host_port_text)
                                            .desired_width(120.0),
                                    )
                                    .changed()
                                {
                                    if let Ok(p) = self.host_port_text.trim().parse::<u16>() {
                                        self.config.host_port = p;
                                        changed = true;
                                    }
                                }
                            });
                            ui.end_row();
                        });
                });

            ui.add_space(12.0);

            egui::Frame::none()
                .fill(BG_CARD)
                .stroke(egui::Stroke::new(1.0, BORDER_SUBTLE))
                .rounding(12.0)
                .inner_margin(18.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width().min(720.0));
                    ui.label(
                        egui::RichText::new("画质、音频与启动")
                            .strong()
                            .size(15.0)
                            .color(TEXT_PRIMARY),
                    );
                    ui.add_space(10.0);

                    egui::Grid::new("settings_media")
                        .num_columns(2)
                        .spacing([16.0, 10.0])
                        .show(ui, |ui| {
                            ui.label("被控目标帧率:");
                            ui.horizontal(|ui| {
                                for fps in [30u32, 60, 90, 120] {
                                    if ui
                                        .selectable_value(
                                            &mut self.config.host_fps,
                                            fps,
                                            format!("{fps} FPS"),
                                        )
                                        .changed()
                                    {
                                        changed = true;
                                    }
                                }
                            });
                            ui.end_row();

                            ui.label("被控视频码率:");
                            if ui
                                .add(
                                    egui::Slider::new(
                                        &mut self.config.host_bitrate_kbps,
                                        2_000..=40_000,
                                    )
                                    .suffix(" kbps"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("音频传输:");
                            ui.horizontal(|ui| {
                                if ui
                                    .checkbox(&mut self.config.host_audio, "被控端采集系统声音")
                                    .changed()
                                {
                                    changed = true;
                                }
                                if ui
                                    .checkbox(&mut self.config.client_audio, "主控端播放远程声音")
                                    .changed()
                                {
                                    changed = true;
                                }
                            });
                            ui.end_row();

                            ui.label("启动行为:");
                            if ui
                                .checkbox(
                                    &mut self.config.auto_start_host,
                                    "打开 RCS 时自动开启本机被控",
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();
                        });
                });
        });

        if changed {
            self.config.save();
        }
    }

    fn render_logs_view(&mut self, ui: &mut egui::Ui) {
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.label(
                egui::RichText::new("运行日志")
                    .size(21.0)
                    .strong()
                    .color(TEXT_PRIMARY),
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("清空").clicked() {
                    self.logs.clear();
                }
            });
        });
        ui.add_space(10.0);

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(20, 24, 32))
            .rounding(10.0)
            .inner_margin(12.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(ui.available_height());
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in self.logs.snapshot() {
                            ui.label(
                                egui::RichText::new(line)
                                    .monospace()
                                    .size(12.0)
                                    .color(egui::Color32::from_rgb(220, 228, 240)),
                            );
                        }
                    });
            });
    }

    fn render_add_device_modal(&mut self, ctx: &egui::Context) {
        if !self.show_add_modal {
            return;
        }
        let mut open = self.show_add_modal;
        egui::Window::new("添加设备")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .anchor(egui::Align2::CENTER_CENTER, egui::vec2(0.0, 0.0))
            .show(ctx, |ui| {
                egui::Grid::new("add_dev_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("设备名称:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_dev_name)
                                .desired_width(220.0)
                                .hint_text("例如 客厅电脑 / MacBook"),
                        );
                        ui.end_row();

                        ui.label("系统类型:");
                        ui.horizontal(|ui| {
                            ui.selectable_value(
                                &mut self.new_dev_platform,
                                "windows".into(),
                                "Windows",
                            );
                            ui.selectable_value(
                                &mut self.new_dev_platform,
                                "macos".into(),
                                "macOS",
                            );
                        });
                        ui.end_row();

                        ui.label("9位设备号(公网):");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_dev_id)
                                .desired_width(220.0)
                                .hint_text("可选，填了可脱离局域网连"),
                        );
                        ui.end_row();

                        ui.label("直连 IP:端口:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_dev_addr)
                                .desired_width(220.0)
                                .hint_text("可选，如 192.168.1.10:29500"),
                        );
                        ui.end_row();

                        ui.label("连接密码:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.new_dev_token)
                                .desired_width(220.0),
                        );
                        ui.end_row();
                    });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let can_save = !self.new_dev_id.trim().is_empty()
                        || !self.new_dev_addr.trim().is_empty();
                    let save_btn = egui::Button::new(
                        egui::RichText::new("保存设备").color(egui::Color32::WHITE).strong(),
                    )
                    .fill(BRAND_BLUE)
                    .rounding(6.0);
                    if ui.add_enabled(can_save, save_btn).clicked() {
                        let name = if self.new_dev_name.trim().is_empty() {
                            if !self.new_dev_id.trim().is_empty() {
                                self.new_dev_id.trim().to_string()
                            } else {
                                self.new_dev_addr.trim().to_string()
                            }
                        } else {
                            self.new_dev_name.trim().to_string()
                        };
                        let idx = self.config.devices.len();
                        self.config.devices.push(SavedDevice {
                            name,
                            address: self.new_dev_addr.trim().to_string(),
                            device_id: if self.new_dev_id.trim().is_empty() {
                                None
                            } else {
                                Some(self.new_dev_id.trim().to_string())
                            },
                            platform: self.new_dev_platform.clone(),
                            token: self.new_dev_token.clone(),
                            profile: self.new_dev_profile,
                        });
                        self.config.save();
                        self.new_dev_name.clear();
                        self.new_dev_addr.clear();
                        self.new_dev_id.clear();
                        self.view = NavView::Device(format!("saved:{idx}"));
                        self.show_add_modal = false;
                    }
                    if ui.button("取消").clicked() {
                        self.show_add_modal = false;
                    }
                });
            });
        if !open {
            self.show_add_modal = false;
        }
    }
}

impl eframe::App for RcsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(300));

        // Periodically refresh online peer presence every 15s
        if !self.config.relay_addr.trim().is_empty()
            && self.last_auto_refresh.elapsed() >= Duration::from_secs(15)
        {
            self.last_auto_refresh = Instant::now();
            self.refresh_online_peers();
        }

        let devices = self.unified_devices();

        // Keep selected device valid (or auto-select first online device if initial view became stale)
        if let NavView::Device(ref key) = self.view {
            if !devices.iter().any(|d| &d.key == key) {
                if let Some(first) = devices.first() {
                    self.view = NavView::Device(first.key.clone());
                } else {
                    self.view = NavView::AllDevices;
                }
            }
        }

        self.render_topbar(ctx);
        self.render_sidebar(ctx, &devices);

        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(BG_MAIN)
                    .inner_margin(egui::Margin::symmetric(28.0, 14.0)),
            )
            .show(ctx, |ui| {
                let current_view = self.view.clone();
                match current_view {
                    NavView::Device(key) => {
                        if let Some(dev) = devices.iter().find(|d| d.key == key) {
                            self.render_device_detail(ui, ctx, dev);
                        } else {
                            self.render_all_devices(ui, &devices);
                        }
                    }
                    NavView::AllDevices => self.render_all_devices(ui, &devices),
                    NavView::Assist => self.render_assist_view(ui, ctx),
                    NavView::Favorites => self.render_favorites_view(ui),
                    NavView::Settings => self.render_settings_view(ui),
                    NavView::Logs => self.render_logs_view(ui),
                }
            });

        self.render_add_device_modal(ctx);

        // Subtle toast banner at bottom-right
        if let Some((msg, at)) = &self.toast {
            if at.elapsed() < Duration::from_secs(3) {
                egui::Area::new(egui::Id::new("toast_area"))
                    .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-20.0, -18.0))
                    .show(ctx, |ui| {
                        egui::Frame::none()
                            .fill(egui::Color32::from_rgb(24, 30, 42))
                            .rounding(8.0)
                            .inner_margin(egui::Margin::symmetric(14.0, 8.0))
                            .show(ui, |ui| {
                                ui.label(
                                    egui::RichText::new(msg)
                                        .size(12.5)
                                        .color(egui::Color32::WHITE),
                                );
                            });
                    });
            } else {
                self.toast = None;
            }
        }
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.host.stop();
        self.config.save();
    }
}

fn sidebar_section_header(ui: &mut egui::Ui, icon: &str, title: &str, expanded: bool) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 30.0),
        egui::Sense::click(),
    );
    ui.painter().text(
        egui::pos2(rect.left() + 6.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        format!("{icon}  {title}"),
        egui::FontId::proportional(13.5),
        TEXT_PRIMARY,
    );
    ui.painter().text(
        egui::pos2(rect.right() - 8.0, rect.center().y),
        egui::Align2::RIGHT_CENTER,
        if expanded { "⌃" } else { "⌄" },
        egui::FontId::proportional(13.0),
        TEXT_MUTED,
    );
    resp.clicked()
}

fn sidebar_item(
    ui: &mut egui::Ui,
    icon: &str,
    label: &str,
    online_dot: Option<bool>,
    selected: bool,
    icon_badge_bg: Option<egui::Color32>,
) -> bool {
    let (rect, resp) = ui.allocate_exact_size(
        egui::vec2(ui.available_width(), 38.0),
        egui::Sense::click(),
    );

    let bg = if selected {
        BG_SELECTED
    } else if resp.hovered() {
        egui::Color32::from_rgb(238, 242, 248)
    } else {
        egui::Color32::TRANSPARENT
    };
    if bg != egui::Color32::TRANSPARENT {
        ui.painter().rect_filled(rect, 8.0, bg);
    }

    // Left blue selection indicator pill (matches UU Remote screenshot!)
    if selected {
        let bar = egui::Rect::from_min_size(
            egui::pos2(rect.left(), rect.center().y - 9.0),
            egui::vec2(3.5, 18.0),
        );
        ui.painter().rect_filled(bar, 2.0, BRAND_BLUE);
    }

    let mut x = rect.left() + 10.0;

    if let Some(is_online) = online_dot {
        if is_online {
            ui.painter().circle_filled(
                egui::pos2(x + 3.0, rect.center().y),
                3.2,
                ONLINE_GREEN,
            );
        }
        x += 12.0;
    } else {
        x += 8.0;
    }

    if let Some(badge_col) = icon_badge_bg {
        let brect = egui::Rect::from_min_size(
            egui::pos2(x, rect.center().y - 10.0),
            egui::vec2(20.0, 20.0),
        );
        ui.painter().rect_filled(brect, 5.0, badge_col);
        ui.painter().text(
            brect.center(),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(11.5),
            egui::Color32::WHITE,
        );
        x += 28.0;
    } else {
        ui.painter().text(
            egui::pos2(x + 8.0, rect.center().y),
            egui::Align2::CENTER_CENTER,
            icon,
            egui::FontId::proportional(14.0),
            TEXT_SECONDARY,
        );
        x += 24.0;
    }

    // Truncate long names cleanly
    let display = if label.chars().count() > 14 {
        let short: String = label.chars().take(13).collect();
        format!("{short}...")
    } else {
        label.to_string()
    };

    ui.painter().text(
        egui::pos2(x, rect.center().y),
        egui::Align2::LEFT_CENTER,
        display,
        egui::FontId::proportional(13.5),
        if selected {
            TEXT_PRIMARY
        } else {
            egui::Color32::from_rgb(55, 65, 81)
        },
    );

    resp.clicked()
}

fn action_bar_btn(ui: &mut egui::Ui, label: &str, enabled: bool) -> bool {
    let btn = egui::Button::new(
        egui::RichText::new(label)
            .size(13.0)
            .color(if enabled { TEXT_PRIMARY } else { TEXT_MUTED }),
    )
    .fill(egui::Color32::TRANSPARENT)
    .rounding(6.0)
    .min_size(egui::vec2(ui.available_width(), 30.0));
    ui.add_enabled(enabled, btn).clicked()
}

fn draw_dashed_rounded_box(
    painter: &egui::Painter,
    rect: egui::Rect,
    rounding: f32,
    stroke_color: egui::Color32,
    fill_color: egui::Color32,
) {
    painter.rect_filled(rect, rounding, fill_color);
    let dash = 6.0;
    let gap = 4.0;
    let stroke = egui::Stroke::new(1.2, stroke_color);

    // Top & bottom dashed edges
    let mut x = rect.left() + rounding;
    while x < rect.right() - rounding {
        let x2 = (x + dash).min(rect.right() - rounding);
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x2, rect.top())], stroke);
        painter.line_segment(
            [egui::pos2(x, rect.bottom()), egui::pos2(x2, rect.bottom())],
            stroke,
        );
        x += dash + gap;
    }
    // Left & right dashed edges
    let mut y = rect.top() + rounding;
    while y < rect.bottom() - rounding {
        let y2 = (y + dash).min(rect.bottom() - rounding);
        painter.line_segment([egui::pos2(rect.left(), y), egui::pos2(rect.left(), y2)], stroke);
        painter.line_segment(
            [egui::pos2(rect.right(), y), egui::pos2(rect.right(), y2)],
            stroke,
        );
        y += dash + gap;
    }
}

fn platform_badge(platform: &str, online: bool) -> (&'static str, egui::Color32) {
    let p = platform.to_lowercase();
    let col = if online {
        BRAND_BLUE
    } else {
        egui::Color32::from_rgb(168, 174, 184)
    };
    if p.contains("mac") || p.contains("darwin") || p.contains("ios") {
        ("", col)
    } else {
        ("⊞", col)
    }
}

fn platform_name(platform: &str) -> &'static str {
    let p = platform.to_lowercase();
    if p.contains("mac") || p.contains("darwin") {
        "macOS"
    } else if p.contains("ios") || p.contains("ipad") {
        "iOS / iPadOS"
    } else if p.contains("win") {
        "Windows"
    } else {
        "桌面设备"
    }
}

fn load_texture_from_bytes(
    ctx: &egui::Context,
    name: &str,
    bytes: &[u8],
) -> Option<egui::TextureHandle> {
    let img = image::load_from_memory(bytes).ok()?.into_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let color_image = egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    Some(ctx.load_texture(name, color_image, egui::TextureOptions::LINEAR))
}

fn load_app_icon() -> Option<egui::IconData> {
    let png_bytes = include_bytes!("../../../../assets/icon_64.png");
    let img = image::load_from_memory(png_bytes).ok()?.into_rgba8();
    let (width, height) = img.dimensions();
    Some(egui::IconData {
        rgba: img.into_raw(),
        width,
        height,
    })
}

fn configure_light_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::light();
    visuals.window_fill = BG_MAIN;
    visuals.panel_fill = BG_MAIN;
    visuals.widgets.noninteractive.bg_fill = BG_CARD;
    visuals.widgets.inactive.bg_fill = egui::Color32::from_rgb(241, 245, 249);
    visuals.widgets.hovered.bg_fill = egui::Color32::from_rgb(229, 236, 247);
    visuals.selection.bg_fill = BRAND_BLUE;
    ctx.set_visuals(visuals);
}

fn configure_cjk_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simhei.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts
                .font_data
                .insert("cjk".to_owned(), egui::FontData::from_owned(bytes));
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "cjk".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("cjk".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}
