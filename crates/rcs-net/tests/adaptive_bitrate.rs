//! A real host and client over QUIC, with a UDP proxy in between that acts as a slow link.

use rcs_net::{ClientEvent, ClientSession, HostEvent, HostServer, HostServerConfig};
use rcs_protocol::{MediaCodec, StreamProfile};
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;

const DELAY: Duration = Duration::from_millis(20);
const BUFFER: Duration = Duration::from_millis(300);

/// Forwards between one client and `host`. Traffic to the client passes a drop-tail bottleneck.
async fn slow_link(host: SocketAddr, bps: Arc<AtomicU64>) -> SocketAddr {
    let near = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let far = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
    let addr = near.local_addr().unwrap();
    let client = Arc::new(tokio::sync::OnceCell::new());

    let deliver = |socket: Arc<UdpSocket>, to: Arc<tokio::sync::OnceCell<SocketAddr>>| {
        let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Vec<u8>)>();
        tokio::spawn(async move {
            while let Some((at, data)) = rx.recv().await {
                tokio::time::sleep_until(at.into()).await;
                let _ = socket.send_to(&data, to.get().unwrap()).await;
            }
        });
        tx
    };
    let up = deliver(far.clone(), Arc::new(tokio::sync::OnceCell::from(host)));
    let down = deliver(near.clone(), client.clone());

    tokio::spawn(async move {
        let mut buf = vec![0; 2048];
        while let Ok((n, from)) = near.recv_from(&mut buf).await {
            let _ = client.set(from);
            let _ = up.send((Instant::now() + DELAY, buf[..n].to_vec()));
        }
    });
    tokio::spawn(async move {
        let mut buf = vec![0; 2048];
        let mut free = Instant::now();
        while let Ok((n, _)) = far.recv_from(&mut buf).await {
            let now = Instant::now();
            free = free.max(now);
            if free - now > BUFFER {
                continue;
            }
            free += Duration::from_secs_f64((n + 28) as f64 * 8.0 / bps.load(Ordering::Relaxed) as f64);
            let _ = down.send((free + DELAY, buf[..n].to_vec()));
        }
    });
    addr
}

fn host() -> HostServer {
    HostServer::bind(HostServerConfig {
        bind_addr: "127.0.0.1:0".parse().unwrap(),
        token: "t".into(),
        relay_token: String::new(),
        host_name: "h".into(),
        width: 1920,
        height: 1080,
        fps: 60,
        video_codec: MediaCodec::H264AnnexB,
        audio_codec: None,
        relay_addr: None,
        device_id: None,
        platform: None,
    })
    .unwrap()
}

#[derive(Default)]
struct Phase {
    frames: usize,
    sent: usize,
    mean_ms: f64,
    worst_ms: f64,
    kbps: f64,
    /// Seconds into the step until frames are never late again.
    late: f64,
}

/// Streams 60 fps for each `(seconds, link Mbps)` step and measures the second half of every step.
/// Without a maximum the host behaves as it did before adaptation existed.
async fn stream(steps: &[(u64, f64)], fixed_kbps: u32, adaptive: bool) -> Vec<Phase> {
    let mut server = host();
    let media = server.media_sender();
    if adaptive {
        media.set_max_video_bitrate(fixed_kbps);
    }
    let bps = Arc::new(AtomicU64::new((steps[0].1 * 1e6) as u64));
    let addr = slow_link(server.local_addr().unwrap(), bps.clone()).await;
    let mut client =
        ClientSession::connect(addr, "t".into(), "c".into(), StreamProfile::Balanced).await.unwrap();

    let keyframe = Arc::new(AtomicBool::new(true));
    let wanted = keyframe.clone();
    tokio::spawn(async move {
        while let Some(e) = server.next_event().await {
            if matches!(e, HostEvent::RequestKeyFrame) {
                wanted.store(true, Ordering::Relaxed);
            }
        }
    });

    let begin = Instant::now();
    let total: u64 = steps.iter().map(|s| s.0).sum();
    let sender = tokio::spawn(async move {
        let mut clock = tokio::time::interval(Duration::from_micros(16_667));
        let mut sent = Vec::new();
        while begin.elapsed() < Duration::from_secs(total) {
            clock.tick().await;
            let kbps = media.video_bitrate_kbps().await.unwrap_or(fixed_kbps);
            let n = sent.len();
            let key = keyframe.swap(false, Ordering::Relaxed) || n % 180 == 0;
            let size = kbps as usize * 1000 / 8 / 60 * if key { 4 } else { 1 };
            let at = begin.elapsed();
            media.send_video_frame(MediaCodec::H264AnnexB, key, at.as_micros() as u64, &vec![1; size]).await;
            sent.push((at.as_secs_f64(), kbps));
        }
        sent
    });

    let mut got = Vec::new();
    let mut ends = Vec::new();
    let mut end = 0;
    for (seconds, mbps) in steps {
        bps.store((mbps * 1e6) as u64, Ordering::Relaxed);
        end += seconds;
        ends.push((end as f64 - *seconds as f64 / 2.0, end as f64));
        while let Ok(Some(e)) =
            tokio::time::timeout_at((begin + Duration::from_secs(end)).into(), client.next_event()).await
        {
            if let ClientEvent::VideoFrame(f) = e {
                let now = begin.elapsed().as_secs_f64();
                got.push((now, now * 1000.0 - f.timestamp_us as f64 / 1000.0));
            }
        }
    }
    client.close();
    let sent = sender.await.unwrap();
    ends.iter()
        .map(|&(from, to)| {
            let late: Vec<f64> = got.iter().filter(|g| g.0 >= from && g.0 < to).map(|g| g.1).collect();
            let out: Vec<u32> = sent.iter().filter(|s| s.0 >= from && s.0 < to).map(|s| s.1).collect();
            Phase {
                frames: late.len(),
                sent: out.len(),
                mean_ms: late.iter().sum::<f64>() / late.len().max(1) as f64,
                worst_ms: late.iter().copied().fold(0.0, f64::max),
                late: got
                    .iter()
                    .rev()
                    .find(|g| g.0 < to && g.1 > 120.0)
                    .map_or(0.0, |g| (g.0 - 2.0 * from + to).max(0.0)),
                kbps: out.iter().map(|k| f64::from(*k)).sum::<f64>() / out.len().max(1) as f64,
            }
        })
        .collect()
}

fn show(name: &str, phases: &[Phase]) {
    for (i, p) in phases.iter().enumerate() {
        println!(
            "{name}, step {i}: encoder {:.0} kbps, frames {}/{}, latency mean {:.0} ms, worst {:.0} ms, late for {:.1} s",
            p.kbps, p.frames, p.sent, p.mean_ms, p.worst_ms, p.late
        );
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn latency_stays_low_when_the_link_shrinks() {
    let steps = [(8, 40.0), (16, 5.0)];
    let (adaptive, fixed) = tokio::join!(stream(&steps, 12_000, true), stream(&steps, 12_000, false));
    show("adaptive", &adaptive);
    show("fixed", &fixed);
    // Nothing is lost on a fast link: full quality.
    assert!(adaptive[0].kbps > 11_500.0 && adaptive[0].mean_ms < 60.0);
    let (a, f) = (&adaptive[1], &fixed[1]);
    assert!(a.kbps > 2_500.0 && a.kbps < 5_500.0);
    assert!(a.frames as f64 > 0.9 * a.sent as f64 && a.mean_ms < 120.0 && a.late < 3.5);
    assert!(a.mean_ms < f.mean_ms / 2.0);
}

/// Counts the audio frames that arrive at one client until it disconnects.
fn count_audio(mut client: ClientSession) -> (Arc<AtomicU64>, tokio::task::JoinHandle<()>) {
    let audio = Arc::new(AtomicU64::new(0));
    let count = audio.clone();
    let task = tokio::spawn(async move {
        while let Some(e) = client.next_event().await {
            if matches!(e, ClientEvent::AudioFrame(_)) {
                // Frames made up to cover a loss are not counted here.
                count.store(client.stats().audio_frames_received, Ordering::Relaxed);
            }
        }
    });
    (audio, task)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_slowest_client_decides_and_audio_gets_through() {
    let mut server = host();
    let media = server.media_sender();
    media.set_max_video_bitrate(12_000);
    let host_addr = server.local_addr().unwrap();
    let connect = |addr| ClientSession::connect(addr, "t".into(), "c".into(), StreamProfile::Balanced);
    let fast = slow_link(host_addr, Arc::new(AtomicU64::new(100_000_000))).await;
    let slow_bps = Arc::new(AtomicU64::new(6_000_000));
    let slow = slow_link(host_addr, slow_bps.clone()).await;
    let (fast_audio, _fast) = count_audio(connect(fast).await.unwrap());
    let (slow_audio, _slow) = count_audio(connect(slow).await.unwrap());
    let keyframe = Arc::new(AtomicBool::new(true));
    let wanted = keyframe.clone();
    tokio::spawn(async move {
        while let Some(e) = server.next_event().await {
            if matches!(e, HostEvent::RequestKeyFrame) {
                wanted.store(true, Ordering::Relaxed);
            }
        }
    });

    // Uncompressed 48 kHz stereo in 10 ms frames, as the Windows and macOS hosts send it.
    let sound = media.clone();
    let sent_audio = Arc::new(AtomicU64::new(0));
    let sent = sent_audio.clone();
    tokio::spawn(async move {
        let mut clock = tokio::time::interval(Duration::from_millis(10));
        loop {
            clock.tick().await;
            sound.send_audio_frame(MediaCodec::PcmS16Le48kStereo, 0, vec![2; 1920]);
            sent.fetch_add(1, Ordering::Relaxed);
        }
    });
    let video = media.clone();
    tokio::spawn(async move {
        let mut clock = tokio::time::interval(Duration::from_micros(16_667));
        for n in 0u64.. {
            clock.tick().await;
            let kbps = video.video_bitrate_kbps().await.unwrap() as usize;
            let key = keyframe.swap(false, Ordering::Relaxed) || n % 180 == 0;
            let size = kbps * 1000 / 8 / 60 * if key { 4 } else { 1 };
            video.send_video_frame(MediaCodec::H264AnnexB, key, 0, &vec![1; size]).await;
        }
    });

    let counts = || [&sent_audio, &fast_audio, &slow_audio].map(|c| c.load(Ordering::Relaxed) as f64);
    tokio::time::sleep(Duration::from_secs(8)).await;
    let before = counts();
    tokio::time::sleep(Duration::from_secs(6)).await;
    let after = counts();
    let shared = media.video_bitrate_kbps().await.unwrap();
    // The slow client loses its network without a goodbye. It must not hold back the other one.
    slow_bps.store(1_000, Ordering::Relaxed);
    tokio::time::sleep(Duration::from_secs(4)).await;
    let alone = media.video_bitrate_kbps().await.unwrap();
    assert_eq!(media.client_count().await, 2);
    let share = |i: usize| (after[i] - before[i]) / (after[0] - before[0]);
    println!(
        "slowest 6 Mbps: encoder {shared} kbps; audio received fast {:.3}, slow {:.3}; {alone} kbps after the slow client vanished",
        share(1), share(2)
    );
    assert!(shared > 3_000 && shared < 5_800);
    assert!(share(1) > 0.99 && share(2) > 0.98);
    assert!(alone > 11_500);
}
