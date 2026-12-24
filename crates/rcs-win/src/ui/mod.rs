use crate::client::{ClientConnectParams, ClientLauncher};
use crate::config::{detect_local_ips, AppConfig, SavedDevice, SavedProfile};
use crate::host::{HostController, HostStartParams};
use crate::log_store::LogStore;
use eframe::egui;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveTab {
    Remote,
    Host,
    Logs,
}

pub struct RcsApp {
    tab: ActiveTab,
    config: AppConfig,
    local_ips: Vec<(String, String)>,
    host: Arc<HostController>,
    client: Arc<ClientLauncher>,
    logs: LogStore,

    // Quick-connect inputs
    connect_name: String,
    connect_addr: String,
    connect_token: String,
    connect_profile: SavedProfile,
    host_port_text: String,
    copied_hint: Option<String>,
}

impl RcsApp {
    pub fn run(logs: LogStore) -> anyhow::Result<()> {
        let mut viewport = egui::ViewportBuilder::default()
            .with_inner_size([860.0, 560.0])
            .with_min_inner_size([720.0, 480.0])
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
            "RCS 启动完成，本机地址: {}",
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
            connect_name,
            connect_addr,
            connect_token,
            connect_profile,
            host_port_text,
            copied_hint: None,
        };

        if app.config.auto_start_host {
            app.start_host();
        }
        app
    }

    fn start_host(&self) {
        let bind_addr: SocketAddr = format!("0.0.0.0:{}", self.config.host_port)
            .parse()
            .unwrap_or_else(|_| "0.0.0.0:29500".parse().unwrap());
        let params = HostStartParams {
            bind_addr,
            token: self.config.host_token.clone(),
            fps: self.config.host_fps,
            bitrate_kbps: self.config.host_bitrate_kbps,
            monitor: self.config.host_monitor,
            audio_enabled: self.config.host_audio,
        };
        if let Err(err) = self.host.start(params, self.logs.clone()) {
            self.logs.error(format!("启动被控端失败: {err:#}"));
        }
    }

    fn connect_to(&self, addr: String, token: String, profile: SavedProfile) {
        self.client.launch(
            ClientConnectParams {
                target: addr,
                token,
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
            .exact_width(190.0)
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
                            egui::RichText::new("低延迟跨平台桌面与游戏串流")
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
                                    format!("被控运行中 :{}", self.config.host_port),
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
                            if host_status.running {
                                ui.label(
                                    egui::RichText::new(format!(
                                        "已连入: {} 台",
                                        host_status.connected_clients.len()
                                    ))
                                    .size(11.0)
                                    .color(egui::Color32::LIGHT_GRAY),
                                );
                            }
                        });
                    ui.add_space(6.0);
                });
            });
    }

    fn render_remote_tab(&mut self, ui: &mut egui::Ui) {
        let client_status = self.client.status();

        ui.heading("远程控制其他设备");
        ui.label(
            egui::RichText::new("连接 Windows / macOS 被控端（串流窗口内按 F9 一键切换办公绝对鼠标 / 游戏指针锁定）")
                .size(12.0)
                .color(egui::Color32::GRAY),
        );
        ui.add_space(12.0);

        // Quick connect card
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(28, 32, 40))
            .rounding(10.0)
            .inner_margin(16.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("快速连接").strong().size(15.0));
                ui.add_space(8.0);

                egui::Grid::new("connect_grid")
                    .num_columns(2)
                    .spacing([12.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("设备备注:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.connect_name)
                                .desired_width(260.0)
                                .hint_text("例如 macOS Air"),
                        );
                        ui.end_row();

                        ui.label("目标地址:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.connect_addr)
                                .desired_width(260.0)
                                .hint_text("IP:端口，例如 100.99.47.98:29500"),
                        );
                        ui.end_row();

                        ui.label("连接密码:");
                        ui.add(
                            egui::TextEdit::singleline(&mut self.connect_token)
                                .desired_width(260.0)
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
                            ui.add_space(12.0);
                            if ui
                                .checkbox(&mut self.config.client_audio, "接收远程声音")
                                .changed()
                            {
                                self.config.save();
                            }
                        });
                        ui.end_row();
                    });

                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    let btn_label = if client_status.connecting {
                        "正在连接..."
                    } else {
                        "立即连接"
                    };
                    let btn = egui::Button::new(
                        egui::RichText::new(btn_label)
                            .size(14.0)
                            .strong()
                            .color(egui::Color32::WHITE),
                    )
                    .fill(egui::Color32::from_rgb(38, 122, 245))
                    .min_size(egui::vec2(120.0, 34.0));

                    if ui
                        .add_enabled(!client_status.connecting, btn)
                        .clicked()
                    {
                        self.connect_to(
                            self.connect_addr.trim().to_string(),
                            self.connect_token.clone(),
                            self.connect_profile,
                        );
                    }

                    if ui
                        .add(egui::Button::new("保存到常用设备").min_size(egui::vec2(115.0, 34.0)))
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
                            "当前已打开串流会话: {}",
                            client_status.host_name
                        ))
                        .color(egui::Color32::from_rgb(72, 210, 120))
                        .size(12.0),
                    );
                }
            });

        ui.add_space(16.0);
        ui.label(egui::RichText::new("常用设备列表").strong().size(15.0));
        ui.add_space(6.0);

        let mut connect_req: Option<(String, String, SavedProfile)> = None;
        let mut fill_req: Option<SavedDevice> = None;
        let mut remove_idx: Option<usize> = None;

        egui::ScrollArea::vertical().show(ui, |ui| {
            for (idx, dev) in self.config.devices.iter().enumerate() {
                egui::Frame::none()
                    .fill(egui::Color32::from_rgb(28, 32, 40))
                    .rounding(8.0)
                    .inner_margin(12.0)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.label(egui::RichText::new(&dev.name).strong().size(14.0));
                                ui.label(
                                    egui::RichText::new(format!(
                                        "{}  ·  {}",
                                        dev.address,
                                        profile_label(dev.profile)
                                    ))
                                    .size(12.0)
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
                ui.add_space(6.0);
            }
        });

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
            self.connect_to(addr, token, profile);
        }
    }

    fn render_host_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let host_status = self.host.status();
        let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Host".into());

        ui.heading("允许其他设备远程控制本机");
        ui.label(
            egui::RichText::new("使用 DXGI Desktop Duplication + Media Foundation 硬件编码 + WASAPI 音频采集")
                .size(12.0)
                .color(egui::Color32::GRAY),
        );
        ui.add_space(12.0);

        // 本机连接信息卡片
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
                        for (label, ip) in &self.local_ips {
                            let full = format!("{ip}:{}", self.config.host_port);
                            ui.horizontal(|ui| {
                                ui.label(
                                    egui::RichText::new(format!("{label} 地址:"))
                                        .color(egui::Color32::GRAY),
                                );
                                ui.label(
                                    egui::RichText::new(&full)
                                        .monospace()
                                        .strong()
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

        // 参数设置卡片
        egui::Frame::none()
            .fill(egui::Color32::from_rgb(28, 32, 40))
            .rounding(10.0)
            .inner_margin(16.0)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.label(egui::RichText::new("被控参数设置").strong().size(15.0));
                ui.add_space(8.0);

                let editable = !host_status.running;
                let mut changed = false;

                ui.add_enabled_ui(editable, |ui| {
                    egui::Grid::new("host_cfg_grid")
                        .num_columns(2)
                        .spacing([12.0, 8.0])
                        .show(ui, |ui| {
                            ui.label("监听端口 (UDP):");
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
                        egui::RichText::new("提示：修改端口、帧率或码率前请先点击「停止被控」")
                            .size(11.0)
                            .color(egui::Color32::GRAY),
                    );
                }

                if changed {
                    self.config.save();
                }
            });

        ui.add_space(12.0);

        // 当前连入客户端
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
