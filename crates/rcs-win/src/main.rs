#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

#[cfg(windows)]
mod client;
#[cfg(windows)]
mod clipboard;
#[cfg(windows)]
mod config;
#[cfg(any(windows, test))]
mod downmix;
#[cfg(any(windows, test))]
mod held;
#[cfg(windows)]
mod host;
#[cfg(windows)]
mod log_store;
#[cfg(any(windows, test))]
mod resample;
#[cfg(any(windows, test))]
mod screen_shape;
#[cfg(windows)]
mod ui;
#[cfg(windows)]
mod wallpaper;

#[cfg(not(windows))]
fn main() {
    eprintln!("RCS Windows application is only supported on Windows.");
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use clap::Parser;
    use rcs_protocol::StreamProfile;
    use std::net::SocketAddr;
    use std::sync::{Arc, Mutex};

    #[derive(Parser, Debug)]
    #[command(
        name = "RCS",
        about = "RCS Unified Windows Remote Control App (GUI + optional headless CLI modes)"
    )]
    struct Args {
        /// Run directly in headless host mode without opening the GUI window
        #[arg(long)]
        headless_host: bool,
        /// Connect directly to a remote host IP:port without opening the launcher GUI
        #[arg(long)]
        connect: Option<String>,
        /// Connect to a device ID via public relay server
        #[arg(long)]
        connect_device: Option<String>,
        /// Public signaling/relay server address (e.g. 1.2.3.4:29600)
        #[arg(long)]
        relay: Option<String>,
        #[arg(long)]
        force_relay: bool,
        #[arg(long, default_value = "0.0.0.0:29500")]
        bind: SocketAddr,
        #[arg(long, default_value = "dev-secret")]
        token: String,
        /// Password of the relay server. Defaults to the one in the settings
        #[arg(long)]
        relay_token: Option<String>,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, default_value_t = 12000)]
        bitrate_kbps: u32,
        #[arg(long, default_value_t = 0)]
        monitor: u32,
        #[arg(long, default_value = "balanced")]
        profile: String,
        #[arg(long)]
        no_audio: bool,
        /// Start with only the tray icon, without opening the main window
        #[arg(long)]
        background: bool,
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let logs = log_store::LogStore::new();
    let saved = config::AppConfig::load();
    let relay_token = args.relay_token.unwrap_or_else(|| saved.relay_token());

    if args.headless_host {
        let controller = host::HostController::new();
        controller.start(
            host::HostStartParams {
                bind_addr: args.bind,
                token: args.token,
                fps: args.fps,
                bitrate_kbps: args.bitrate_kbps,
                monitor: args.monitor,
                audio_enabled: !args.no_audio,
                relay_addr: args.relay.or_else(|| {
                    let s = saved.relay_addr.trim();
                    if s.is_empty() {
                        None
                    } else {
                        Some(s.to_string())
                    }
                }),
                relay_token,
                device_id: saved.device_id,
            },
            logs,
        )?;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        rt.block_on(async {
            let _ = tokio::signal::ctrl_c().await;
        });
        controller.stop(false);
        return Ok(());
    }

    let profile = match args.profile.to_lowercase().as_str() {
        "office" => StreamProfile::Office,
        "gaming" => StreamProfile::Gaming,
        _ => StreamProfile::Balanced,
    };

    if let Some(device_id) = args.connect_device {
        let relay_addr = args
            .relay
            .unwrap_or_else(|| saved.relay_addr.clone());
        return client::run_blocking_session(
            client::ClientConnectParams {
                max_height: 0,
                wallpaper_key: None,
                target: client::ClientTarget::RelayDevice {
                    relay_addr,
                    relay_token,
                    device_id,
                    force_relay: args.force_relay,
                },
                token: args.token,
                profile,
                audio_enabled: !args.no_audio,
            },
            Arc::new(Mutex::new(client::ClientLiveStatus::default())),
            logs,
        );
    }

    if let Some(target) = args.connect {
        return client::run_blocking_session(
            client::ClientConnectParams {
                max_height: 0,
                wallpaper_key: None,
                target: client::ClientTarget::Direct(target),
                token: args.token,
                profile,
                audio_enabled: !args.no_audio,
            },
            Arc::new(Mutex::new(client::ClientLiveStatus::default())),
            logs,
        );
    }

    // A hidden window is easy to forget; starting RCS again shows it instead of a second copy.
    if ui::already_running(!args.background) {
        return Ok(());
    }
    ui::RcsApp::run(logs, args.background)
}
