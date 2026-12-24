#[cfg(windows)]
mod audio;
#[cfg(windows)]
mod capture;
#[cfg(windows)]
mod encoder;
#[cfg(windows)]
mod input;

#[cfg(not(windows))]
fn main() {
    eprintln!("rcs-win-host is only supported on Windows.");
}

#[cfg(windows)]
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    use anyhow::Context;
    use clap::Parser;
    use rcs_net::{now_micros, HostEvent, HostServer, HostServerConfig};
    use rcs_protocol::MediaCodec;
    use std::net::SocketAddr;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use tracing::{info, warn};

    #[derive(Parser, Debug)]
    #[command(name = "rcs-win-host", about = "RCS Windows Host (DXGI + Media Foundation H.264 + WASAPI)")]
    struct Args {
        #[arg(long, default_value = "0.0.0.0:29500")]
        bind: SocketAddr,
        #[arg(long, default_value = "dev-secret")]
        token: String,
        #[arg(long, default_value_t = 60)]
        fps: u32,
        #[arg(long, default_value_t = 12000)]
        bitrate_kbps: u32,
        #[arg(long, default_value_t = 0)]
        monitor: u32,
        #[arg(long)]
        no_audio: bool,
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let args = Args::parse();

    // Probe monitor resolution first via DXGI
    let capturer = capture::DxgiCapturer::new(args.monitor).context("initialize DXGI capture")?;
    let width = capturer.width & !1;
    let height = capturer.height & !1;
    info!("Captured monitor #{} at {}x{} @ {} fps", args.monitor, width, height, args.fps);

    let host_name = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-Host".into());
    let mut server = HostServer::bind(HostServerConfig {
        bind_addr: args.bind,
        token: args.token,
        host_name,
        width,
        height,
        fps: args.fps,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: if args.no_audio {
            None
        } else {
            Some(MediaCodec::PcmS16Le48kStereo)
        },
    })?;

    let running = Arc::new(AtomicBool::new(true));
    let keyframe_requested = Arc::new(AtomicBool::new(true));
    let media_tx = server.media_sender();
    let rt_handle = tokio::runtime::Handle::current();

    // Spawn WASAPI loopback thread
    if !args.no_audio {
        let _audio_thread =
            audio::spawn_wasapi_loopback(media_tx.clone(), rt_handle.clone(), running.clone());
    }

    // Spawn DXGI capture + Media Foundation H.264 encode thread
    let vid_running = running.clone();
    let vid_kf = keyframe_requested.clone();
    let vid_tx = media_tx.clone();
    let vid_rt = rt_handle.clone();
    let target_fps = args.fps.clamp(15, 240);
    let bitrate_kbps = args.bitrate_kbps;

    std::thread::spawn(move || {
        let mut capturer = capturer;
        let mut encoder = match encoder::MfH264Encoder::new(width, height, target_fps, bitrate_kbps) {
            Ok(e) => e,
            Err(err) => {
                warn!("Failed to initialize H.264 encoder: {err:#}");
                return;
            }
        };

        let frame_interval = Duration::from_secs_f64(1.0 / target_fps as f64);
        let mut last_send = Instant::now();
        let mut last_keyframe = Instant::now();

        while vid_running.load(Ordering::Relaxed) {
            let active_clients = vid_rt.block_on(vid_tx.client_count());
            if active_clients == 0 {
                std::thread::sleep(Duration::from_millis(50));
                continue;
            }

            let force_kf = vid_kf.swap(false, Ordering::AcqRel)
                || last_keyframe.elapsed() >= Duration::from_secs(3);

            let timeout_ms = (frame_interval.as_millis() as u32).clamp(4, 16);
            let frame_opt = match capturer.capture_frame(timeout_ms) {
                Ok(f) => f,
                Err(err) => {
                    warn!("DXGI capture error: {err:#}");
                    std::thread::sleep(Duration::from_millis(20));
                    continue;
                }
            };

            let (bgra_slice, cap_w, cap_h) = if let Some(fresh) = frame_opt {
                fresh
            } else if force_kf || last_send.elapsed() >= Duration::from_millis(250) {
                capturer.last_frame()
            } else {
                continue;
            };

            let ts = now_micros();
            match encoder.encode_bgra(bgra_slice, cap_w, cap_h, force_kf) {
                Ok(encoded_list) => {
                    for enc in encoded_list {
                        if enc.is_keyframe {
                            last_keyframe = Instant::now();
                        }
                        let tx = vid_tx.clone();
                        vid_rt.spawn(async move {
                            tx.send_video_frame(
                                MediaCodec::H264AnnexB,
                                enc.is_keyframe,
                                ts,
                                &enc.data,
                            )
                            .await;
                        });
                    }
                    last_send = Instant::now();
                }
                Err(err) => {
                    warn!("H.264 encode error: {err:#}");
                }
            }
        }
    });

    info!("Windows Host ready. Waiting for clients on {}...", args.bind);

    loop {
        tokio::select! {
            ev = server.next_event() => {
                match ev {
                    Some(HostEvent::ClientConnected { peer_addr, client_name, profile }) => {
                        info!("Connected: {client_name} ({peer_addr}), profile={profile:?}");
                        keyframe_requested.store(true, Ordering::Release);
                    }
                    Some(HostEvent::ClientDisconnected { peer_addr }) => {
                        info!("Disconnected: {peer_addr}");
                    }
                    Some(HostEvent::Input(ev)) => {
                        input::inject_input(&ev);
                    }
                    Some(HostEvent::RequestKeyFrame) => {
                        keyframe_requested.store(true, Ordering::Release);
                    }
                    Some(HostEvent::ClipboardText(text)) => {
                        info!("Received clipboard text ({} bytes)", text.len());
                    }
                    Some(HostEvent::UpdateConfig { fps, bitrate_kbps, profile }) => {
                        info!("Client requested config update: {fps}fps, {bitrate_kbps}kbps, {profile:?}");
                    }
                    None => break,
                }
            }
            _ = tokio::signal::ctrl_c() => {
                info!("Shutting down rcs-win-host...");
                break;
            }
        }
    }

    running.store(false, Ordering::Relaxed);
    server.close();
    Ok(())
}
