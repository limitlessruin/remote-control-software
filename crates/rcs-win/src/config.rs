use rcs_protocol::StreamProfile;
use serde::{Deserialize, Serialize};
use std::net::UdpSocket;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SavedProfile {
    Office,
    Balanced,
    Gaming,
}

impl From<SavedProfile> for StreamProfile {
    fn from(v: SavedProfile) -> Self {
        match v {
            SavedProfile::Office => Self::Office,
            SavedProfile::Balanced => Self::Balanced,
            SavedProfile::Gaming => Self::Gaming,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedDevice {
    pub name: String,
    pub address: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default = "default_platform")]
    pub platform: String,
    pub token: String,
    pub profile: SavedProfile,
}

fn default_platform() -> String {
    "windows".into()
}

fn default_device_id() -> String {
    let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "WIN".into());
    let mut h: u64 = 0xcbf29ce484222325;
    for b in host.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .subsec_nanos() as u64;
    let code = (h ^ nanos) % 900_000_000 + 100_000_000;
    format!(
        "{:03}-{:03}-{:03}",
        code / 1_000_000,
        (code / 1_000) % 1_000,
        code % 1_000
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub device_id: String,
    pub relay_addr: String,
    /// `None` in files from versions that used `host_token` for the relay too.
    pub relay_token: Option<String>,
    pub host_port: u16,
    pub host_token: String,
    pub host_fps: u32,
    pub host_bitrate_kbps: u32,
    pub host_monitor: u32,
    pub host_audio: bool,
    pub auto_start_host: bool,
    pub client_audio: bool,
    /// Files, terminal and port forwarding for clients that know the password.
    pub allow_tools: bool,
    pub devices: Vec<SavedDevice>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            device_id: default_device_id(),
            relay_addr: "1.13.141.84:29600".into(),
            relay_token: None,
            host_port: 29500,
            host_token: "dev-secret".into(),
            host_fps: 60,
            host_bitrate_kbps: 12_000,
            host_monitor: 0,
            host_audio: true,
            auto_start_host: false,
            client_audio: true,
            allow_tools: true,
            devices: vec![SavedDevice {
                name: "rui的MacBook Air".into(),
                address: "100.99.47.98:29500".into(),
                device_id: None,
                platform: "macos".into(),
                token: "dev-secret".into(),
                profile: SavedProfile::Balanced,
            }],
        }
    }
}

impl AppConfig {
    fn config_path() -> PathBuf {
        let base = std::env::var("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir());
        base.join("RCS").join("config.json")
    }

    pub fn load() -> Self {
        let path = Self::config_path();
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Ok(mut cfg) = serde_json::from_str::<Self>(&text) {
                let mut dirty = false;
                if cfg.relay_token.is_none() {
                    cfg.relay_token = Some(cfg.host_token.clone());
                    // Devices saved with the shared password follow it when it changes.
                    let shared = cfg.host_token.clone();
                    for device in cfg.devices.iter_mut().filter(|d| d.token == shared) {
                        device.token.clear();
                    }
                    dirty = true;
                }
                if cfg.device_id.trim().is_empty() {
                    cfg.device_id = default_device_id();
                    dirty = true;
                }
                if cfg.relay_addr.trim().is_empty() {
                    cfg.relay_addr = "1.13.141.84:29600".into();
                    dirty = true;
                }
                let before_len = cfg.devices.len();
                cfg.devices.retain(|sd| {
                    let lower = sd.address.trim().to_ascii_lowercase();
                    !(lower.starts_with("127.0.0.1:")
                        || lower.starts_with("localhost:")
                        || lower.starts_with("[::1]:"))
                });
                if cfg.devices.len() != before_len {
                    dirty = true;
                }
                if dirty {
                    cfg.save();
                }
                return cfg;
            }
        }
        let mut cfg = Self::default();
        cfg.relay_token = Some(cfg.host_token.clone());
        cfg.save();
        cfg
    }

    pub fn relay_token(&self) -> String {
        self.relay_token.clone().unwrap_or_else(|| self.host_token.clone())
    }

    pub fn save(&self) {
        let path = Self::config_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Ok(json) = serde_json::to_string_pretty(self) {
            let _ = std::fs::write(&path, json);
        }
    }
}

pub fn detect_local_ips() -> Vec<(String, String)> {
    let mut results = Vec::new();
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                results.push(("局域网".to_string(), local.ip().to_string()));
            }
        }
    }
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("100.100.100.100:53").is_ok() {
            if let Ok(local) = sock.local_addr() {
                let ip = local.ip().to_string();
                if ip.starts_with("100.") && !results.iter().any(|(_, e)| e == &ip) {
                    results.push(("Tailscale".to_string(), ip));
                }
            }
        }
    }
    if results.is_empty() {
        results.push(("本机".to_string(), "127.0.0.1".to_string()));
    }
    results
}
