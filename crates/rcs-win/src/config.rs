use rcs_protocol::StreamProfile;
use serde::{Deserialize, Serialize};
use std::net::UdpSocket;
use std::path::PathBuf;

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
    pub token: String,
    pub profile: SavedProfile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppConfig {
    pub host_port: u16,
    pub host_token: String,
    pub host_fps: u32,
    pub host_bitrate_kbps: u32,
    pub host_monitor: u32,
    pub host_audio: bool,
    pub auto_start_host: bool,
    pub client_audio: bool,
    pub devices: Vec<SavedDevice>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            host_port: 29500,
            host_token: "dev-secret".into(),
            host_fps: 60,
            host_bitrate_kbps: 12_000,
            host_monitor: 0,
            host_audio: true,
            auto_start_host: false,
            client_audio: true,
            devices: vec![
                SavedDevice {
                    name: "macOS (huawei-matebook-air)".into(),
                    address: "100.99.47.98:29500".into(),
                    token: "dev-secret".into(),
                    profile: SavedProfile::Balanced,
                },
                SavedDevice {
                    name: "本机回环测试".into(),
                    address: "127.0.0.1:29500".into(),
                    token: "dev-secret".into(),
                    profile: SavedProfile::Gaming,
                },
            ],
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
            if let Ok(cfg) = serde_json::from_str::<Self>(&text) {
                return cfg;
            }
        }
        Self::default()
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

/// Best-effort local IP discovery (Tailscale CGNAT 100.64.0.0/10 + default LAN IP).
pub fn detect_local_ips() -> Vec<(String, String)> {
    let mut results = Vec::new();

    // Detect Tailscale IP by probing route toward Tailscale CGNAT/Quad100
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("100.100.100.100:53").is_ok() {
            if let Ok(local) = sock.local_addr() {
                let ip = local.ip().to_string();
                if ip.starts_with("100.") {
                    results.push(("Tailscale".to_string(), ip));
                }
            }
        }
    }

    // Detect primary LAN IP
    if let Ok(sock) = UdpSocket::bind("0.0.0.0:0") {
        if sock.connect("8.8.8.8:80").is_ok() {
            if let Ok(local) = sock.local_addr() {
                let ip = local.ip().to_string();
                if !results.iter().any(|(_, existing)| existing == &ip) {
                    results.push(("局域网".to_string(), ip));
                }
            }
        }
    }

    if results.is_empty() {
        results.push(("本机".to_string(), "127.0.0.1".to_string()));
    }
    results
}
