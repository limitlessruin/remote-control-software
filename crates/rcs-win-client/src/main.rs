#[cfg(windows)]
mod audio_out;
#[cfg(windows)]
mod decoder;
#[cfg(windows)]
mod window;

#[cfg(not(windows))]
fn main() {
    eprintln!("rcs-win-client is only supported on Windows.");
}

#[cfg(windows)]
fn main() -> anyhow::Result<()> {
    use clap::Parser;
    use rcs_net::{ClientEvent, ClientSession};
    use rcs_protocol::{MediaCodec, StreamProfile};
    use std::net::SocketAddr;
    use std::time::{Duration, Instant};
    use tracing::{info, warn};

    #[derive(Parser, Debug)]
    #[command(name = "rcs-win-client", about = "RCS Windows Client (QUIC + Media Foundation H.264)")]
    struct Args {
        #[arg(long, default_value = "127.0.0.1:29500")]
        connect: SocketAddr,
        #[arg(long, default_value = "dev-secret")]
        token: String,
        #[arg(long, default_value = "balanced")]
        profile: String,
        #[arg(long)]
        no_audio: bool,
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();
    let profile = match args.profile.to_lowercase().as_str() {
        "office" => StreamProfile::Office,
        "gaming" => StreamProfile::Gaming,
        _ => StreamProfile::Balanced,
    };

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let client_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Client".into());
    info!("Connecting to {} ...", args.connect);
    let mut session = rt.block_on(ClientSession::connect(
        args.connect,
        args.token,
        client_name,
        profile,
    ))?;

    let host_name = session.ack.host_name.clone();
    let width = session.ack.width;
    let height = session.ack.height;
    info!(
        "Connected to host '{}' ({}x{} @ {} fps, codec={:?})",
        host_name, width, height, session.ack.fps, session.ack.video_codec
    );

    let (input_tx, mut input_rx) = tokio::sync::mpsc::unbounded_channel();
    let no_audio = args.no_audio;

    let init_title = format!("RCS - {host_name} ({width}x{height}) [F9: 切换游戏鼠标锁定]");
    window::run_window_loop(&init_title, width, height, input_tx, move |win_handle| {
        std::thread::spawn(move || {
            let mut decoder = match decoder::MfH264Decoder::new(width, height) {
                Ok(d) => d,
                Err(err) => {
                    warn!("Failed to initialize H.264 decoder: {err:#}");
                    return;
                }
            };
            let audio_player = if no_audio {
                None
            } else {
                Some(audio_out::AudioPlayer::start())
            };

            rt.block_on(async move {
                let mut frames_in_sec = 0u32;
                let mut last_hud = Instant::now();

                loop {
                    tokio::select! {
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
                                    info!("Host clipboard update ({} bytes)", text.len());
                                }
                                Some(ClientEvent::Disconnected(reason)) => {
                                    warn!("Disconnected from host: {reason}");
                                    break;
                                }
                                None => break,
                            }
                        }
                    }

                    if last_hud.elapsed() >= Duration::from_secs(1) {
                        let s = session.stats();
                        let rtt_ms = s.rtt_us as f64 / 1000.0;
                        let title = format!(
                            "RCS - {host_name} | {frames_in_sec} FPS | RTT {rtt_ms:.1} ms | Drop {} | [F9: 游戏指针锁定]",
                            s.video_frames_dropped
                        );
                        win_handle.set_title(&title);
                        frames_in_sec = 0;
                        last_hud = Instant::now();
                    }
                }
                session.close();
            });
        });
    })
}
