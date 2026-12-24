use crate::client::{ClientConnectParams, ClientLauncher, ClientTarget};
use crate::config::{detect_local_ips, AppConfig, SavedDevice, SavedProfile};
use crate::host::{HostController, HostStartParams};
use crate::log_store::LogStore;
use eframe::egui;
use rcs_protocol::PeerInfo;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Remote,
    Host,
    Logs,
}

#[derive(Default)]
struct RelayDiscoveryState {
    loading: bool,
    peers: Vec<PeerInfo>,
    error: Option<String>,
}

pub struct RcsApp {
    tab: ActiveTab,
    config: AppConfig,
    local_ips: Vec<(String, String)>,
    host: Arc<HostController>,
    client: Arc<ClientLauncher>,
    logs: LogStore,
    discovery: Arc<Mutex<RelayDiscoveryState>>,

    // Remote connect inputs
    connect_device_id: String,
    connect_name: String,
    connect_addr: String,
    connect_token: String,
    connect_profile: SavedProfile,
    force_relay: bool,
    host_port_text: String,
    copied_hint: Option<String>,
}

impl RcsApp {
    pub fn run(logs: LogStore) -> anyhow::Result<()> {
        let mut viewport = egui::ViewportBuilder::default()
            .with_inner_size([920.0, 620.0])
            .with_min_inner_size([760.0, 520.0])
            .with_title("RCS 远程控制");
        if let Some(icon) = load_app_icon() {
            viewport = viewport.with_icon(Arc::new(icon));
        }
        let options = eframe::NativeOptions {
            viewport,
            ..Default::default()
        };

        eframe::run_native(
            "RCS 远程控制",
            options,
            Box::new(move |cc| {
                configure_cjk_fonts(&cc.egui_ctx);
                configure_theme(&cc.egui_ctx);
                Ok(Box::new(Self::new(logs)))
            }),
        )
        .map_err(|e| anyhow::anyhow!("启动图形界面失败: {e}"))
    }

    fn new(logs: LogStore) -> Self {
        let config = AppConfig::load();
        let local_ips = detect_local_ips();
        let host = Arc::new(HostController::new());
        let client = Arc::new(ClientLauncher::new());
        let discovery = Arc::new(Mutex::new(RelayDiscoveryState::default()));

        let first_dev = config.devices.first().cloned();
        let connect_name = first_dev
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "新设备".into());
        let connect_addr = first_dev
            .as_ref()
            .map(|d| d.address.clone())
            .unwrap_or_else(|| "100.99.47.98:29500".into());
        let connect_token = first_dev
            .as_ref()
            .map(|d| d.token.clone())
            .unwrap_or_else(|| config.host_token.clone());
        let connect_profile = first_dev
            .as_ref()
            .map(|d| d.profile)
            .unwrap_or(SavedProfile::Balanced);
        let host_port_text = config.host_port.to_string();

        logs.info(format!(
            "RCS 启动完成 | 本机设备号: {} | 本地地址: {}",
            config.device_id,
            local_ips
                .iter()
                .map(|(k, ip)| format!("{k}={ip}"))
                .collect::<Vec<_>>()
                .join(", ")
        ));

        let app = Self {
            tab: ActiveTab::Remote,
            config,
            local_ips,
            host,
            client,
            logs,
            discovery,
            connect_device_id: String::new(),
            connect_name,
            connect_addr,
            connect_token,
            connect_profile,
            force_relay: false,
            host_port_text,
            copied_hint: None,
        };

        if app.config.auto_start_host {
            app.start_host();
        }
        if !app.config.relay_addr.trim().is_empty() {
            app.refresh_online_peers();
        }
        app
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
            if let Ok(mut d) = self.discovery.lock() {
                d.error = Some("请先填写公网服务器地址（如 公网IP:29600）".into());
            }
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
                    logs.info(format!("从公网服务器 {relay} 刷新到 {} 台在线设备", peers.len()));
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

    fn connect_direct(&self, addr: String, token: String, profile: SavedProfile) {
        self.client.launch(
            ClientConnectParams {
                target: ClientTarget::Direct(addr),
                token,
                profile: profile.into(),
                audio_enabled: self.config.client_audio,
            },
            self.logs.clone(),
        );
    }

    fn connect_by_device_id(&self, device_id: String, profile: SavedProfile) {
        let relay = self.config.relay_addr.trim().to_string();
        if relay.is_empty() {
            self.logs.error("请先填写公网服务器地址，再通过设备号连接");
            return;
        }
        self.client.launch(
            ClientConnectParams {
                target: ClientTarget::RelayDevice {
                    relay_addr: relay,
                    device_id,
                    force_relay: self.force_relay,
                },
                token: self.connect_token.clone(),
                profile: profile.into(),
                audio_enabled: self.config.client_audio,
            },
            self.logs.clone(),
        );
    }

    fn render_sidebar(&mut self, ctx: &egui::Context) {
        let host_status = self.host.status();
        egui::SidePanel::left("nav_panel")
            .resizable(false)
            .exact_width(195.0)
            .show(ctx, |ui| {
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    ui.add_space(10.0);
                    ui.vertical(|ui| {
                        ui.heading(
                            egui::RichText::new("RCS 远控")
                                .size(22.0)
                                .strong()
                                .color(egui::Color32::from_rgb(96, 175, 255)),
                        );
                        ui.label(
                            egui::RichText::new("公网穿透 · P2P/中继双引擎")
                                .size(11.0)
                                .color(egui::Color32::GRAY),
                        );
                    });
                });
                ui.add_space(20.0);
                ui.separator();
                ui.add_space(10.0);

                nav_button(ui, "🖥  远程控制", self.tab == ActiveTab::Remote, || {
                    self.tab = ActiveTab::Remote;
                });
                ui.add_space(6.0);
                nav_button(ui, "📡  本机被控", self.tab == ActiveTab::Host, || {
                    self.tab = ActiveTab::Host;
                });
                ui.add_space(6.0);
                nav_button(ui, "📋  运行日志", self.tab == ActiveTab::Logs, || {
                    self.tab = ActiveTab::Logs;
                });

                ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
                    ui.add_space(12.0);
                    egui::Frame::none()
                        .fill(egui::Color32::from_rgb(30, 34, 42))
                        .rounding(8.0)
                        .inner_margin(10.0)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            let (dot, text, col) = if host_status.running {
                                (
                                    "●",
                                    format!("被控在线 :{}", self.config.host_port),
                                    egui::Color32::from_rgb(72, 210, 120),
                                )
                            } else {
                                (
                                    "○",
                                    "被控未开启".to_string(),
                                    egui::Color32::from_rgb(155, 160, 170),
                                )
                            };
                            ui.horizontal(|ui| {
                                ui.label(egui::RichText::new(dot).color(col).strong());
                                ui.label(egui::RichText::new(text).size(12.0).color(col));
                            });
                            ui.label(
                                egui::RichText::new(format!("设备号: {}", self.config.device_id))
                                    .size(11.0)
                                    .monospace()
                                    .color(egui::Color32::LIGHT_GRAY),
                            );
                        });
                    ui.add_space(6.0);
                });
            });
    }

    fn render_remote_tab(&mut self, ui: &mut egui::Ui) {
        let client_status = self.client.status();

        ui.heading("远程控制其他设备");
        ui.label(
            egui::RichText::new("无需 Tailscale：填写公网服务器即可发现并一键穿透连接任意设备，打洞失败自动走公网加密中继")
                .size(12.0)
                .color(egui::Color32::GRAY),
        );
        ui.add_space(10.0);

        egui::ScrollArea::vertical().show(ui, |ui| {
            // Card 1: Public Relay & Online Devices (UU-style)
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(28, 32, 40))
                .rounding(10.0)
                .inner_margin(14.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            egui::RichText::new("🌐 公网发现与自动穿透（脱离 Tailscale）")
                                .strong()
                                .size(15.0),
                        );
                    });
                    ui.add_space(8.0);

                    ui.horizontal(|ui| {
                        ui.label("公网服务器:");
                        if ui
                            .add(
                                egui::TextEdit::singleline(&mut self.config.relay_addr)
                                    .desired_width(220.0)
                                    .hint_text("公网IP:29600 (如 peer-relay-cn)"),
                            )
                            .changed()
                        {
                            self.config.save();
                        }
                        if ui.button("刷新在线设备").clicked() {
                            self.config.save();
                            self.refresh_online_peers();
                        }
                        ui.checkbox(&mut self.force_relay, "强制走中继");
                    });

                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        ui.label("目标设备号:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.connect_device_id)
                                .desired_width(160.0)
                                .hint_text("例如 482-915-307"),
                        );
                        let id_btn = egui::Button::new(
                            egui::RichText::new("按设备号连接").color(egui::Color32::WHITE),
                        )
                        .fill(egui::Color32::from_rgb(38, 122, 245));
                        if ui
                            .add_enabled(
                                !client_status.connecting
                                    && !self.connect_device_id.trim().is_empty(),
                                id_btn,
                            )
                            .clicked()
                        {
                            self.connect_by_device_id(
                                self.connect_device_id.trim().to_string(),
                                self.connect_profile,
                            );
                        }
                    });

                    ui.add_space(8.0);
                    let (loading, peers, disc_err) = {
                        let d = self.discovery.lock().unwrap();
                        (d.loading, d.peers.clone(), d.error.clone())
                    };
                    if loading {
                        ui.label(
                            egui::RichText::new("正在向公网服务器查询在线设备...")
                                .size(12.0)
                                .color(egui::Color32::GRAY),
                        );
                    } else if let Some(err) = disc_err {
                        ui.label(
                            egui::RichText::new(format!("查询提示: {err}"))
                                .size(12.0)
                                .color(egui::Color32::from_rgb(255, 170, 90)),
                        );
                    } else if peers.is_empty() {
                        ui.label(
                            egui::RichText::new("暂无其他在线设备（被控端开启后会自动出现在这里）")
                                .size(12.0)
                                .color(egui::Color32::GRAY),
                        );
                    } else {
                        let mut connect_peer_id: Option<String> = None;
                        for peer in &peers {
                            let is_self = peer.device_id == self.config.device_id;
                            egui::Frame::none()
                                .fill(egui::Color32::from_rgb(36, 42, 54))
                                .rounding(8.0)
                                .inner_margin(10.0)
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.horizontal(|ui| {
                                                ui.label(
                                                    egui::RichText::new("●")
                                                        .color(egui::Color32::from_rgb(72, 210, 120)),
                                                );
                                                ui.label(
                                                    egui::RichText::new(&peer.name)
                                                        .strong()
                                                        .size(14.0),
                                                );
                                                if is_self {
                                                    ui.label(
                                                        egui::RichText::new("(本机)")
                                                            .size(11.0)
                                                            .color(egui::Color32::GRAY),
                                                    );
                                                }
                                            });
                                            ui.label(
                                                egui::RichText::new(format!(
                                                    "设备号: {}  ·  平台: {}",
                                                    peer.device_id, peer.platform
                                                ))
                                                .size(12.0)
                                                .color(egui::Color32::LIGHT_GRAY),
                                            );
                                        });
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                let btn = egui::Button::new(
                                                    egui::RichText::new("公网连接")
                                                        .color(egui::Color32::WHITE),
                                                )
                                                .fill(egui::Color32::from_rgb(38, 165, 92));
                                                if ui
                                                    .add_enabled(!client_status.connecting, btn)
                                                    .clicked()
                                                {
                                                    connect_peer_id = Some(peer.device_id.clone());
                                                }
                                            },
                                        );
                                    });
                                });
                            ui.add_space(4.0);
                        }
                        if let Some(pid) = connect_peer_id {
                            self.connect_by_device_id(pid, self.connect_profile);
                        }
                    }
                });

            ui.add_space(12.0);

            // Card 2: Direct LAN / IP connect & stream options
            egui::Frame::none()
                .fill(egui::Color32::from_rgb(28, 32, 40))
                .rounding(10.0)
                .inner_margin(14.0)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        egui::RichText::new("⚡ 局域网 / IP 直连 & 串流选项")
                            .strong()
                            .size(15.0),
                    );
                    ui.add_space(8.0);

                    egui::Grid::new("connect_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("连接密码:");
                            ui.add(
                                egui::TextEdit::singleline(&mut self.connect_token)
                                    .desired_width(240.0)
                                    .password(true),
                            );
                            ui.end_row();

                            ui.label("串流模式:");
                            ui.horizontal(|ui| {
                                ui.selectable_value(
                                    &mut self.connect_profile,
                                    SavedProfile::Office,
                                    "办公清晰",
                                );
                                ui.selectable_value(
                                    &mut self.connect_profile,
                                    SavedProfile::Balanced,
                                    "均衡",
                                );
                                ui.selectable_value(
                                    &mut self.connect_profile,
                                    SavedProfile::Gaming,
                                    "游戏高刷",
                                );
                                ui.add_space(10.0);
                                if ui
                                    .checkbox(&mut self.config.client_audio, "接收远程声音")
                                    .changed()
                                {
                                    self.config.save();
                                }
                            });
                            ui.end_row();

                            ui.label("直连地址:");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.connect_addr)
                                        .desired_width(200.0)
                                        .hint_text("192.168.x.x:29500"),
                                );
                                ui.add(
                                    egui::TextEdit::singleline(&mut self.connect_name)
                                        .desired_width(140.0)
                                        .hint_text("备注名"),
                                );
                            });
                            ui.end_row();
                        });

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let btn = egui::Button::new(
                            egui::RichText::new(if client_status.connecting {
                                "正在连接..."
                            } else {
                                "IP 直连"
                            })
                            .color(egui::Color32::WHITE)
                            .strong(),
                        )
                        .fill(egui::Color32::from_rgb(38, 122, 245))
                        .min_size(egui::vec2(105.0, 32.0));
                        if ui.add_enabled(!client_status.connecting, btn).clicked() {
                            self.connect_direct(
                                self.connect_addr.trim().to_string(),
                                self.connect_token.clone(),
                                self.connect_profile,
                            );
                        }

                        if ui
                            .add(egui::Button::new("保存到常用").min_size(egui::vec2(95.0, 32.0)))
                            .clicked()
                        {
                            let addr = self.connect_addr.trim().to_string();
                            if !addr.is_empty() {
                                let name = if self.connect_name.trim().is_empty() {
                                    addr.clone()
                                } else {
                                    self.connect_name.trim().to_string()
                                };
                                if let Some(existing) =
                                    self.config.devices.iter_mut().find(|d| d.address == addr)
                                {
                                    existing.name = name;
                                    existing.token = self.connect_token.clone();
                                    existing.profile = self.connect_profile;
                                } else {
                                    self.config.devices.push(SavedDevice {
                                        name,
                                        address: addr,
                                        token: self.connect_token.clone(),
                                        profile: self.connect_profile,
                                    });
                                }
                                self.config.save();
                            }
                        }
                    });

                    if let Some(err) = &client_status.last_error {
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!("连接错误: {err}"))
                                .color(egui::Color32::from_rgb(255, 110, 110))
                                .size(12.0),
                        );
                    } else if client_status.connected {
                        ui.add_space(8.0);
                        ui.label(
                            egui::RichText::new(format!(
                                "当前已连入: {} [{}]",
                                client_status.host_name, client_status.route_label
                            ))
                            .color(egui::Color32::from_rgb(72, 210, 120))
                            .size(12.0),
                        );
                    }
                });

            ui.add_space(12.0);
            ui.label(egui::RichText::new("已保存的直连地址").strong().size(14.0));
            ui.add_space(6.0);

            let mut connect_req: Option<(String, String, SavedProfile)> = None;
            let mut fill_req: Option<SavedDevice> = None;
            let mut remove_idx: Option<usize> = None;

            for (idx, dev) in self.config.devices.iter().enumerate() {
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(28, 32, 40))
                    .rounding(8.0)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(&dev.name).strong().size(13.0));
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}  ·  {}",
                                        dev.address,
                                        profile_label(dev.profile)
                                    ))
                                    .size(11.0)
                                    .color(egui::Color32::GRAY),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.button("删除").clicked() {
                                        remove_idx = Some(idx);
                                    }
                                    if ui.button("填入").clicked() {
                                        fill_req = Some(dev.clone());
                                    }
                                    let cbtn = egui::Button::new(
                                        egui::RichText::new("连接").color(egui::Color32::WHITE),
                                    )
                                    .fill(egui::Color32::from_rgb(38, 122, 245));
                                    if ui.add(cbtn).clicked() {
                                        connect_req = Some((
                                            dev.address.clone(),
                                            dev.token.clone(),
                                            dev.profile,
                                        ));
                                    }
                                },
                            );
                        });
                    });
                ui.add_space(4.0);
            }

            if let Some(idx) = remove_idx {
                self.config.devices.remove(idx);
                self.config.save();
            }
            if let Some(dev) = fill_req {
                self.connect_name = dev.name;
                self.connect_addr = dev.address;
                self.connect_token = dev.token;
                self.connect_profile = dev.profile;
            }
            if let Some((addr, token, profile)) = connect_req {
                self.connect_direct(addr, token, profile);
            }
        });
    }

    fn render_host_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let host_status = self.host.status();
        let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Host".into());

        ui.heading("允许其他设备远程控制本机");
        ui.label(
            egui::RichText::new("填写公网服务器后，开启被控即可在任意网络通过设备号直连/中继访问本机")
                .size(12.0)
                .color(egui::Color32::GRAY),
        );
        ui.add_space(12.0);

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(28, 32, 40))
            .rounding(10.0)
            .inner_margin(16.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        ui.label(
                            egui::RichText::new(format!("本机名称: {host_name}"))
                                .strong()
                                .size(15.0),
                        );
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(
                                egui::RichText::new("本机设备号:")
                                    .color(egui::Color32::GRAY),
                            );
                            ui.label(
                                egui::RichText::new(&self.config.device_id)
                                    .monospace()
                                    .size(18.0)
                                    .strong()
                                    .color(egui::Color32::from_rgb(115, 245, 255)),
                            );
                            if ui.small_button("复制设备号").clicked() {
                                ctx.copy_text(self.config.device_id.clone());
                                self.copied_hint =
                                    Some(format!("已复制设备号 {}", self.config.device_id));
                            }
                        });
                        ui.add_space(4.0);
                        for (label, ip) in &self.local_ips {
                            let full = format!("{ip}:{}", self.config.host_port);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{label}直连:"))
                                        .size(12.0)
                                        .color(egui::Color32::GRAY),
                                );
                                ui.label(
                                    egui::RichText::new(&full)
                                        .monospace()
                                        .size(12.0)
                                        .color(egui::Color32::from_rgb(96, 175, 255)),
                                );
                                if ui.small_button("复制").clicked() {
                                    ctx.copy_text(full.clone());
                                    self.copied_hint = Some(format!("已复制 {full}"));
                                }
                            });
                        }
                        if let Some(hint) = &self.copied_hint {
                            ui.label(
                                egui::RichText::new(hint)
                                    .size(11.0)
                                    .color(egui::Color32::from_rgb(72, 210, 120)),
                            );
                        }
                    });

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if host_status.running {
                            let stop_btn = egui::Button::new(
                                egui::RichText::new("停止被控")
                                    .size(15.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(egui::Color32::from_rgb(210, 62, 62))
                            .min_size(egui::vec2(130.0, 44.0));
                            if ui.add(stop_btn).clicked() {
                                self.host.stop();
                            }
                        } else {
                            let start_btn = egui::Button::new(
                                egui::RichText::new("开启被控")
                                    .size(15.0)
                                    .strong()
                                    .color(egui::Color32::WHITE),
                            )
                            .fill(egui::Color32::from_rgb(38, 165, 92))
                            .min_size(egui::vec2(130.0, 44.0));
                            if ui.add(start_btn).clicked() {
                                if let Ok(p) = self.host_port_text.trim().parse::<u16>() {
                                    self.config.host_port = p;
                                }
                                self.config.save();
                                self.start_host();
                            }
                        }
                    });
                });

                if let Some(err) = &host_status.last_error {
                    ui.add_space(8.0);
                    ui.label(
                        egui::RichText::new(format!("上次异常: {err}"))
                            .color(egui::Color32::from_rgb(255, 110, 110))
                            .size(12.0),
                    );
                }
            });

        ui.add_space(12.0);

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(28, 32, 40))
            .rounding(10.0)
            .inner_margin(16.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("被控与公网参数设置").strong().size(15.0));
                ui.add_space(8.0);

                let editable = !host_status.running;
                let mut changed = false;

                ui.add_enabled_ui(editable, |ui| {
                    egui::Grid::new("host_cfg_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("公网信令/中继服:");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.relay_addr)
                                        .desired_width(240.0)
                                        .hint_text("公网IP:29600（留空则仅局域网直连）"),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("本地 UDP 端口:");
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
                            ui.end_row();

                            ui.label("连接密码 (Token):");
                            if ui
                                .add(
                                    egui::TextEdit::singleline(&mut self.config.host_token)
                                        .desired_width(220.0),
                                )
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("目标帧率:");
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

                            ui.label("视频码率:");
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

                            ui.label("系统音频:");
                            if ui
                                .checkbox(&mut self.config.host_audio, "采集并传输 Windows 系统声音")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();

                            ui.label("启动行为:");
                            if ui
                                .checkbox(&mut self.config.auto_start_host, "打开软件时自动开启被控")
                                .changed()
                            {
                                changed = true;
                            }
                            ui.end_row();
                        });
                });

                if !editable {
                    ui.add_space(6.0);
                    ui.label(
                        egui::RichText::new("提示：修改参数前请先点击「停止被控」")
                            .size(11.0)
                            .color(egui::Color32::GRAY),
                    );
                }

                if changed {
                    self.config.save();
                }
            });

        ui.add_space(12.0);

        egui::Frame::none()
            .fill(egui::Color32::from_rgb(28, 32, 40))
            .rounding(10.0)
            .inner_margin(14.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(
                    egui::RichText::new(format!(
                        "当前已连入主控端 ({})",
                        host_status.connected_clients.len()
                    ))
                    .strong()
                    .size(14.0),
                );
                ui.add_space(6.0);
                if host_status.connected_clients.is_empty() {
                    ui.label(
                        egui::RichText::new(if host_status.running {
                            format!(
                                "等待连接中... (捕获分辨率: {})",
                                host_status.resolution
                            )
                        } else {
                            "被控服务未启动".into()
                        })
                        .size(12.0)
                        .color(egui::Color32::GRAY),
                    );
                } else {
                    for client in &host_status.connected_clients {
                        ui.label(
                            egui::RichText::new(format!("●  {client}"))
                                .color(egui::Color32::from_rgb(72, 210, 120)),
                        );
                    }
                }
            });
    }

    fn render_logs_tab(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("运行日志");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("清空日志").clicked() {
                    self.logs.clear();
                }
            });
        });
        ui.add_space(8.0);
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(18, 20, 26))
            .rounding(8.0)
            .inner_margin(10.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_height(ui.available_height());
                egui::ScrollArea::vertical()
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        for line in self.logs.snapshot() {
                            ui.label(egui::RichText::new(line).monospace().size(12.0));
                        }
                    });
            });
    }
}

impl eframe::App for RcsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint_after(Duration::from_millis(250));
        self.render_sidebar(ctx);

        egui::CentralPanel::default().show(ctx, |ui| {
            ui.add_space(6.0);
            match self.tab {
                ActiveTab::Remote => self.render_remote_tab(ui),
                ActiveTab::Host => self.render_host_tab(ui, ctx),
                ActiveTab::Logs => self.render_logs_tab(ui),
            }
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.host.stop();
        self.config.save();
    }
}

fn nav_button(ui: &mut egui::Ui, label: &str, selected: bool, on_click: impl FnOnce()) {
    let fill = if selected {
        egui::Color32::from_rgb(38, 122, 245)
    } else {
        egui::Color32::TRANSPARENT
    };
    let text_color = if selected {
        egui::Color32::WHITE
    } else {
        egui::Color32::from_rgb(210, 215, 224)
    };
    let btn = egui::Button::new(egui::RichText::new(label).size(14.0).color(text_color))
        .fill(fill)
        .rounding(8.0)
        .min_size(egui::vec2(ui.available_width(), 38.0));
    if ui.add(btn).clicked() {
        on_click();
    }
}

fn profile_label(p: SavedProfile) -> &'static str {
    match p {
        SavedProfile::Office => "办公清晰",
        SavedProfile::Balanced => "均衡",
        SavedProfile::Gaming => "游戏高刷",
    }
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

fn configure_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = egui::Color32::from_rgb(20, 23, 30);
    visuals.panel_fill = egui::Color32::from_rgb(20, 23, 30);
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
