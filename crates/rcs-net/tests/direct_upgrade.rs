//! Deterministic loopback tests for fast connect, background direct upgrade, fallback,
//! old-peer compatibility, probe security, and `force_relay`.

use rcs_net::relay_client::{read_relay_msg, write_relay_msg};
use rcs_net::{
    ClientEvent, ClientSession, ConnectStage, ConnectionRoute, HostEvent, HostServer,
    HostServerConfig,
};
use rcs_protocol::{
    decode_probe, decode_relay_data, decode_relay_reg, encode_probe_ack, InputEvent, MediaCodec,
    PeerInfo, RelayMessage, StreamProfile, RELAY_ROLE_CLIENT, RELAY_ROLE_HOST,
};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{mpsc, Mutex, RwLock};

const MAGIC_DIRECT_PROBE: [u8; 4] = [0x01, b'R', b'C', b'Q'];
const MAGIC_DIRECT_ACK: [u8; 4] = [0x01, b'R', b'C', b'K'];
const MAGIC_DIRECT_DATA: [u8; 4] = [0x01, b'R', b'C', b'U'];
const FLAG_PEER_PROVEN: u8 = 0x01;

fn encode_direct_ack(session_id: u64, role: u8, flags: u8, nonce: u64) -> [u8; 22] {
    let mut out = [0u8; 22];
    out[0..4].copy_from_slice(&MAGIC_DIRECT_ACK);
    out[4..12].copy_from_slice(&session_id.to_be_bytes());
    out[12] = role;
    out[13] = flags;
    out[14..22].copy_from_slice(&nonce.to_be_bytes());
    out
}

fn decode_direct_probe(buf: &[u8]) -> Option<(u64, u8, u8, u64)> {
    if buf.len() < 22 || buf[0..4] != MAGIC_DIRECT_PROBE {
        return None;
    }
    Some((
        u64::from_be_bytes(buf[4..12].try_into().ok()?),
        buf[12],
        buf[13],
        u64::from_be_bytes(buf[14..22].try_into().ok()?),
    ))
}

struct GateControls {
    open: AtomicBool,
    drop_new_probes: AtomicBool,
    delay_ms: AtomicU64,
    client_packets: AtomicU64,
    host_packets: AtomicU64,
    client_probes: AtomicU64,
    direct_data_packets: AtomicU64,
    client_udp: Mutex<Option<SocketAddr>>,
    captured_probes_tx: mpsc::UnboundedSender<(SocketAddr, Vec<u8>)>,
    client_side: Arc<UdpSocket>,
}

struct TestRig {
    relay_tcp: SocketAddr,
    relay_data_packets: Arc<AtomicU64>,
    gate: Arc<GateControls>,
    captured_probes_rx: mpsc::UnboundedReceiver<(SocketAddr, Vec<u8>)>,
    host: HostServer,
    tasks: Vec<tokio::task::JoinHandle<()>>,
}

impl Drop for TestRig {
    fn drop(&mut self) {
        self.host.close();
        for t in &self.tasks {
            t.abort();
        }
    }
}

/// Binds a TCP listener and UDP socket on `tcp_port + 1` (like `rcs-relay`), so STUN succeeds
/// immediately on the client's guessed UDP port.
async fn bind_relay_pair() -> (TcpListener, UdpSocket) {
    for _ in 0..32 {
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let udp_port = tcp.local_addr().unwrap().port().saturating_add(1);
        if let Ok(udp) = UdpSocket::bind(SocketAddr::from(([127, 0, 0, 1], udp_port))).await {
            return (tcp, udp);
        }
    }
    let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    (tcp, udp)
}

impl TestRig {
    async fn start(open_initially: bool) -> Self {
        Self::start_with_client_addr_override(open_initially, None).await
    }

    async fn start_with_client_addr_override(
        open_initially: bool,
        announced_client_addr: Option<SocketAddr>,
    ) -> Self {
        let (tcp_listener, relay_udp) = bind_relay_pair().await;
        let relay_tcp = tcp_listener.local_addr().unwrap();
        let relay_udp = Arc::new(relay_udp);
        let relay_udp_port = relay_udp.local_addr().unwrap().port();
        let relay_data_packets = Arc::new(AtomicU64::new(0));

        // Direct gate sits between client and host on loopback so tests can block, delay,
        // inspect, or filter direct traffic deterministically (and remap NAT ports).
        let gate_client_side = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let gate_host_side = Arc::new(UdpSocket::bind("127.0.0.1:0").await.unwrap());
        let gate_client_addr = gate_client_side.local_addr().unwrap();
        let gate_host_addr = gate_host_side.local_addr().unwrap();
        let (captured_probes_tx, captured_probes_rx) = mpsc::unbounded_channel();
        let gate = Arc::new(GateControls {
            open: AtomicBool::new(open_initially),
            drop_new_probes: AtomicBool::new(false),
            delay_ms: AtomicU64::new(0),
            client_packets: AtomicU64::new(0),
            host_packets: AtomicU64::new(0),
            client_probes: AtomicU64::new(0),
            direct_data_packets: AtomicU64::new(0),
            client_udp: Mutex::new(None),
            captured_probes_tx,
            client_side: gate_client_side.clone(),
        });

        let mut tasks = Vec::new();

        // Relay UDP server.
        let r_udp = relay_udp.clone();
        let r_data = relay_data_packets.clone();
        tasks.push(tokio::spawn(async move {
            let mut sessions: HashMap<u64, (Option<SocketAddr>, Option<SocketAddr>)> =
                HashMap::new();
            let mut buf = vec![0u8; 65535];
            while let Ok((n, src)) = r_udp.recv_from(&mut buf).await {
                let pkt = &buf[..n];
                if let Some(nonce) = decode_probe(pkt) {
                    let _ = r_udp.send_to(&encode_probe_ack(nonce, src), src).await;
                } else if let Some((sid, role)) = decode_relay_reg(pkt) {
                    let entry = sessions.entry(sid).or_insert((None, None));
                    if role == RELAY_ROLE_HOST {
                        entry.0 = Some(src);
                    } else {
                        entry.1 = Some(src);
                    }
                } else if let Some((sid, role, _)) = decode_relay_data(pkt) {
                    r_data.fetch_add(1, Ordering::Relaxed);
                    let entry = sessions.entry(sid).or_insert((None, None));
                    let dst = if role == RELAY_ROLE_HOST {
                        entry.0 = Some(src);
                        entry.1
                    } else {
                        entry.1 = Some(src);
                        entry.0
                    };
                    if let Some(target) = dst {
                        let _ = r_udp.send_to(pkt, target).await;
                    }
                }
            }
        }));

        // Relay TCP signaling server.
        let gate_sig = gate.clone();
        tasks.push(tokio::spawn(async move {
            let peers: Arc<RwLock<HashMap<String, (PeerInfo, mpsc::UnboundedSender<RelayMessage>)>>> =
                Arc::new(RwLock::new(HashMap::new()));
            let next_sid = Arc::new(AtomicU64::new(50_000));
            while let Ok((stream, _)) = tcp_listener.accept().await {
                let peers_ref = peers.clone();
                let next_sid = next_sid.clone();
                let gate_sig = gate_sig.clone();
                tokio::spawn(async move {
                    let (mut r, mut w) = stream.into_split();
                    let (tx, mut rx) = mpsc::unbounded_channel();
                    tokio::spawn(async move {
                        while let Some(m) = rx.recv().await {
                            if write_relay_msg(&mut w, &m).await.is_err() {
                                break;
                            }
                        }
                    });
                    while let Ok(msg) = read_relay_msg(&mut r).await {
                        match msg {
                            RelayMessage::RegisterHost { peer, .. } => {
                                peers_ref
                                    .write()
                                    .await
                                    .insert(peer.device_id.clone(), (peer, tx.clone()));
                                let _ = tx.send(RelayMessage::Registered {
                                    accepted: true,
                                    reason: None,
                                    relay_udp_port,
                                });
                            }
                            RelayMessage::ListPeers { .. } => {
                                let list = peers_ref
                                    .read()
                                    .await
                                    .values()
                                    .map(|(p, _)| p.clone())
                                    .collect();
                                let _ = tx.send(RelayMessage::PeerList { peers: list });
                            }
                            RelayMessage::RequestConnect {
                                target_device_id,
                                client_public_addr,
                                client_lan_addrs,
                                ..
                            } => {
                                if let Some((_info, host_tx)) =
                                    peers_ref.read().await.get(&target_device_id).cloned()
                                {
                                    let sid = next_sid.fetch_add(1, Ordering::Relaxed);
                                    // Preserve force_relay semantics: if client sent no direct addrs,
                                    // pass none to the host either.
                                    let host_gets_client = if client_public_addr.is_some()
                                        || !client_lan_addrs.is_empty()
                                    {
                                        if let Some(ref s) = client_public_addr {
                                            if let Ok(sa) = s.parse::<SocketAddr>() {
                                                *gate_sig.client_udp.lock().await = Some(sa);
                                            }
                                        }
                                        Some(
                                            announced_client_addr
                                                .unwrap_or(gate_host_addr)
                                                .to_string(),
                                        )
                                    } else {
                                        None
                                    };
                                    let _ = host_tx.send(RelayMessage::IncomingConnect {
                                        session_id: sid,
                                        client_public_addr: host_gets_client,
                                        client_lan_addrs: vec![],
                                        relay_udp_port,
                                    });
                                    let _ = tx.send(RelayMessage::ConnectOffer {
                                        accepted: true,
                                        reason: None,
                                        session_id: sid,
                                        host_public_addr: Some(gate_client_addr.to_string()),
                                        host_lan_addrs: vec![],
                                        relay_udp_port,
                                    });
                                }
                            }
                            _ => {}
                        }
                    }
                });
            }
        }));

        let host = HostServer::bind(HostServerConfig {
            bind_addr: "127.0.0.1:0".parse().unwrap(),
            token: "device-secret".into(),
            relay_token: "relay-secret".into(),
            host_name: "test-host".into(),
            width: 1280,
            height: 720,
            fps: 60,
            video_codec: MediaCodec::H264AnnexB,
            audio_codec: None,
            relay_addr: Some(relay_tcp.to_string()),
            device_id: Some("HOST-1".into()),
            platform: Some("test".into()),
        })
        .unwrap();
        let host_udp = host.local_addr().unwrap();

        // Direct gate forwarding tasks (client -> host and host -> client).
        let g_c2h = gate.clone();
        let s_c_in = gate_client_side.clone();
        let s_h_out = gate_host_side.clone();
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 65535];
            while let Ok((n, src)) = s_c_in.recv_from(&mut buf).await {
                *g_c2h.client_udp.lock().await = Some(src);
                g_c2h.client_packets.fetch_add(1, Ordering::Relaxed);
                let pkt = buf[..n].to_vec();
                if pkt.len() >= 4 && pkt[0..4] == MAGIC_DIRECT_PROBE {
                    g_c2h.client_probes.fetch_add(1, Ordering::Relaxed);
                    let _ = g_c2h.captured_probes_tx.send((src, pkt.clone()));
                    if g_c2h.drop_new_probes.load(Ordering::Relaxed) {
                        continue;
                    }
                }
                if pkt.len() >= 4 && pkt[0..4] == MAGIC_DIRECT_DATA {
                    g_c2h.direct_data_packets.fetch_add(1, Ordering::Relaxed);
                }
                if !g_c2h.open.load(Ordering::Relaxed) {
                    continue;
                }
                let delay = g_c2h.delay_ms.load(Ordering::Relaxed);
                if delay > 0 {
                    let out = s_h_out.clone();
                    let g = g_c2h.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        if g.open.load(Ordering::Relaxed) {
                            let _ = out.send_to(&pkt, host_udp).await;
                        }
                    });
                } else {
                    let _ = s_h_out.send_to(&pkt, host_udp).await;
                }
            }
        }));

        let g_h2c = gate.clone();
        let s_h_in = gate_host_side.clone();
        let s_c_out = gate_client_side.clone();
        tasks.push(tokio::spawn(async move {
            let mut buf = vec![0u8; 65535];
            while let Ok((n, _src)) = s_h_in.recv_from(&mut buf).await {
                g_h2c.host_packets.fetch_add(1, Ordering::Relaxed);
                let pkt = buf[..n].to_vec();
                if pkt.len() >= 4
                    && (pkt[0..4] == MAGIC_DIRECT_PROBE || pkt[0..4] == MAGIC_DIRECT_ACK)
                    && g_h2c.drop_new_probes.load(Ordering::Relaxed)
                {
                    continue;
                }
                if pkt.len() >= 4 && pkt[0..4] == MAGIC_DIRECT_DATA {
                    g_h2c.direct_data_packets.fetch_add(1, Ordering::Relaxed);
                }
                if !g_h2c.open.load(Ordering::Relaxed) {
                    continue;
                }
                let Some(client_dst) = *g_h2c.client_udp.lock().await else {
                    continue;
                };
                let delay = g_h2c.delay_ms.load(Ordering::Relaxed);
                if delay > 0 {
                    let out = s_c_out.clone();
                    let g = g_h2c.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(delay)).await;
                        if g.open.load(Ordering::Relaxed) {
                            let _ = out.send_to(&pkt, client_dst).await;
                        }
                    });
                } else {
                    let _ = s_c_out.send_to(&pkt, client_dst).await;
                }
            }
        }));

        // Wait until host appears online on the mock relay.
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                if let Ok(list) =
                    rcs_net::list_online_peers(&relay_tcp.to_string(), "relay-secret").await
                {
                    if list.iter().any(|p| p.device_id == "HOST-1") {
                        break;
                    }
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("host registered");

        Self {
            relay_tcp,
            relay_data_packets,
            gate,
            captured_probes_rx,
            host,
            tasks,
        }
    }

    async fn connect(&self, force_relay: bool) -> ClientSession {
        ClientSession::connect_via_relay(
            &self.relay_tcp.to_string(),
            "relay-secret".into(),
            "HOST-1".into(),
            "device-secret".into(),
            "test-client".into(),
            StreamProfile::Office,
            force_relay,
        )
        .await
        .expect("connect_via_relay")
    }
}

/// Verifies video (host->client), input (client->host), and clipboard (both directions)
/// all succeed without any disconnect event.
async fn verify_media_input_clipboard(
    host: &mut HostServer,
    client: &mut ClientSession,
    tag: u64,
) {
    let media = host.media_sender();
    let payload = vec![(tag as u8).wrapping_add(1); 3200];
    media
        .send_video_frame(MediaCodec::H264AnnexB, true, 10_000 + tag, &payload)
        .await;
    let host_clip = format!("host-clip-{tag}");
    media.broadcast_clipboard(host_clip.clone()).await;

    let mut got_video = false;
    let mut got_host_clip = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !(got_video && got_host_clip) {
            match client.next_event().await {
                Some(ClientEvent::VideoFrame(f)) if f.timestamp_us == 10_000 + tag => {
                    assert_eq!(f.data.len(), 3200);
                    got_video = true;
                }
                Some(ClientEvent::ClipboardText(text)) if text == host_clip => {
                    got_host_clip = true;
                }
                Some(ClientEvent::Disconnected(err)) => panic!("unexpected disconnect: {err}"),
                Some(_) => {}
                None => panic!("client event stream closed"),
            }
        }
    })
    .await
    .expect("client received video and clipboard");

    let expected_input = InputEvent::MouseMoveRelative { dx: (tag as i32) + 5, dy: -3 };
    let client_clip = format!("client-clip-{tag}");
    client.send_input(expected_input.clone()).await.unwrap();
    client.send_clipboard(client_clip.clone()).await.unwrap();

    let mut got_input = false;
    let mut got_client_clip = false;
    tokio::time::timeout(Duration::from_secs(3), async {
        while !(got_input && got_client_clip) {
            match host.next_event().await {
                Some(HostEvent::Input(ev)) if ev == expected_input => got_input = true,
                Some(HostEvent::ClipboardText(text)) if text == client_clip => {
                    got_client_clip = true;
                }
                Some(HostEvent::ClientDisconnected { .. }) => panic!("host saw disconnect"),
                Some(_) => {}
                None => panic!("host event stream closed"),
            }
        }
    })
    .await
    .expect("host received input and clipboard");
}

async fn wait_route(
    client: &ClientSession,
    timeout: Duration,
    pred: impl Fn(ConnectionRoute) -> bool,
) -> ConnectionRoute {
    tokio::time::timeout(timeout, async {
        loop {
            let route = client.stats().route;
            if pred(route) {
                return route;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("route did not transition in time")
}

#[tokio::test]
async fn direct_blocked_then_opened_upgrades_without_disconnect() {
    let mut rig = TestRig::start(false).await;
    let start = Instant::now();
    let mut client = rig.connect(false).await;
    assert!(
        start.elapsed() < Duration::from_millis(1200),
        "relay connect should start after short head start, took {:?}",
        start.elapsed()
    );
    assert_eq!(client.route, ConnectionRoute::PublicRelay);
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    verify_media_input_clipboard(&mut rig.host, &mut client, 1).await;
    assert!(rig.relay_data_packets.load(Ordering::Relaxed) > 0);

    // Open direct path while the session is live on relay.
    rig.gate.open.store(true, Ordering::Relaxed);
    let upgraded = wait_route(&client, Duration::from_secs(4), |r| {
        r != ConnectionRoute::PublicRelay
    })
    .await;
    assert_eq!(upgraded, ConnectionRoute::P2pHolePunched);

    // Give both sides a moment to settle on direct, then verify traffic uses direct, not relay.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let relay_before = rig.relay_data_packets.load(Ordering::Relaxed);
    let direct_before = rig.gate.direct_data_packets.load(Ordering::Relaxed);
    verify_media_input_clipboard(&mut rig.host, &mut client, 2).await;
    verify_media_input_clipboard(&mut rig.host, &mut client, 3).await;
    assert_eq!(
        rig.relay_data_packets.load(Ordering::Relaxed),
        relay_before,
        "media/control should no longer flow over relay"
    );
    assert!(
        rig.gate.direct_data_packets.load(Ordering::Relaxed) > direct_before,
        "media/control should flow over direct path"
    );

    client.close();
}

#[tokio::test]
async fn direct_path_dies_falls_back_to_relay_within_3s_and_avoids_flapping() {
    let mut rig = TestRig::start(false).await;
    let mut client = rig.connect(false).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    rig.gate.open.store(true, Ordering::Relaxed);
    wait_route(&client, Duration::from_secs(4), |r| {
        r != ConnectionRoute::PublicRelay
    })
    .await;
    verify_media_input_clipboard(&mut rig.host, &mut client, 10).await;

    // Kill the direct path abruptly.
    let died_at = Instant::now();
    rig.gate.open.store(false, Ordering::Relaxed);
    wait_route(&client, Duration::from_secs(3), |r| {
        r == ConnectionRoute::PublicRelay
    })
    .await;
    assert!(
        died_at.elapsed() < Duration::from_secs(3),
        "fallback took {:?}",
        died_at.elapsed()
    );

    // Wait briefly so host also finishes falling back (~2 s from death), then verify session works.
    verify_media_input_clipboard(&mut rig.host, &mut client, 11).await;

    // Flapping path (briefly up then down) must NOT switch back to direct.
    for _ in 0..2 {
        rig.gate.open.store(true, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);
        rig.gate.open.store(false, Ordering::Relaxed);
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);
    }

    // Once direct stays solid past the stability window, it re-upgrades cleanly.
    rig.gate.open.store(true, Ordering::Relaxed);
    wait_route(&client, Duration::from_secs(6), |r| {
        r != ConnectionRoute::PublicRelay
    })
    .await;
    verify_media_input_clipboard(&mut rig.host, &mut client, 12).await;

    client.close();
}

#[tokio::test]
async fn old_peer_ignoring_new_probes_stays_on_relay() {
    let mut rig = TestRig::start(false).await;
    let mut client = rig.connect(false).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    // Open direct path, but drop new probe/ack packets as an older peer does.
    rig.gate.drop_new_probes.store(true, Ordering::Relaxed);
    rig.gate.open.store(true, Ordering::Relaxed);

    tokio::time::timeout(Duration::from_secs(3), async {
        while rig.gate.client_probes.load(Ordering::Relaxed) < 3 {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("client should keep sending probes");

    tokio::time::sleep(Duration::from_millis(800)).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);
    assert_eq!(rig.gate.direct_data_packets.load(Ordering::Relaxed), 0);
    verify_media_input_clipboard(&mut rig.host, &mut client, 20).await;

    client.close();
}

#[tokio::test]
async fn forged_replayed_and_wrong_session_answers_never_move_route() {
    let mut rig = TestRig::start(false).await;
    let mut client = rig.connect(false).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    // Capture a genuine outgoing probe from the client.
    let (client_addr, pkt) = tokio::time::timeout(Duration::from_secs(3), rig.captured_probes_rx.recv())
        .await
        .expect("probe captured")
        .unwrap();
    let (sid, role, _flags, nonce) = decode_direct_probe(&pkt).unwrap();
    assert_eq!(role, RELAY_ROLE_CLIENT);

    let attacker = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    // 1. Forged answer (wrong nonce) from the expected peer address.
    let forged = encode_direct_ack(sid, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce ^ 0xFF);
    rig.gate.client_side.send_to(&forged, client_addr).await.unwrap();
    // 2. Wrong-session answer with the real nonce.
    let wrong_sid = encode_direct_ack(sid ^ 1, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce);
    rig.gate.client_side.send_to(&wrong_sid, client_addr).await.unwrap();
    // 3. Wrong-role (reflected) answer with the real session + nonce.
    let wrong_role = encode_direct_ack(sid, RELAY_ROLE_CLIENT, FLAG_PEER_PROVEN, nonce);
    rig.gate.client_side.send_to(&wrong_role, client_addr).await.unwrap();
    // 4. Right session + right nonce, but from a different (unprobed) source socket.
    let wrong_src = encode_direct_ack(sid, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce);
    attacker.send_to(&wrong_src, client_addr).await.unwrap();

    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    // 5. Consume the nonce with flags=0 (unidirectional only), then replay it with FLAG_PEER_PROVEN.
    let valid_uni = encode_direct_ack(sid, RELAY_ROLE_HOST, 0, nonce);
    rig.gate.client_side.send_to(&valid_uni, client_addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let replayed = encode_direct_ack(sid, RELAY_ROLE_HOST, FLAG_PEER_PROVEN, nonce);
    rig.gate.client_side.send_to(&replayed, client_addr).await.unwrap();
    tokio::time::sleep(Duration::from_millis(250)).await;

    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);
    assert_eq!(rig.gate.direct_data_packets.load(Ordering::Relaxed), 0);
    verify_media_input_clipboard(&mut rig.host, &mut client, 30).await;

    client.close();
}

#[tokio::test]
async fn force_relay_never_sends_direct_probe() {
    let mut rig = TestRig::start(true).await;
    let mut client = rig.connect(true).await;
    assert_eq!(client.route, ConnectionRoute::PublicRelay);
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    verify_media_input_clipboard(&mut rig.host, &mut client, 40).await;
    tokio::time::sleep(Duration::from_millis(900)).await;
    verify_media_input_clipboard(&mut rig.host, &mut client, 41).await;

    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);
    assert_eq!(
        rig.gate.client_packets.load(Ordering::Relaxed),
        0,
        "client must send zero direct packets when force_relay is set"
    );
    assert_eq!(
        rig.gate.host_packets.load(Ordering::Relaxed),
        0,
        "host must send zero direct packets when force_relay is set"
    );

    client.close();
}

#[tokio::test]
async fn fast_connect_direct_wins_head_start_and_tie_break() {
    // Case A: direct is immediately reachable -> wins during head start without touching relay.
    let rig = TestRig::start(true).await;
    let stages = std::sync::Mutex::new(Vec::new());
    let client = ClientSession::connect_via_relay_observed(
        &rig.relay_tcp.to_string(),
        "relay-secret".into(),
        "HOST-1".into(),
        "device-secret".into(),
        "fast-client".into(),
        StreamProfile::Office,
        false,
        &|s| stages.lock().unwrap().push(s),
    )
    .await
    .unwrap();
    assert_eq!(client.route, ConnectionRoute::P2pHolePunched);
    assert_eq!(client.stats().route, ConnectionRoute::P2pHolePunched);
    assert_eq!(
        stages.into_inner().unwrap(),
        [ConnectStage::FindingDevice, ConnectStage::Direct, ConnectStage::Handshake]
    );
    assert_eq!(rig.relay_data_packets.load(Ordering::Relaxed), 0);
    client.close();

    // Case B: direct finishes ~320 ms after start (right alongside relay, which starts at 300 ms)
    // -> direct wins the tie-break.
    rig.gate.delay_ms.store(160, Ordering::Relaxed); // 160 ms each way => ~320 ms QUIC 1-RTT
    let stages = std::sync::Mutex::new(Vec::new());
    let client = ClientSession::connect_via_relay_observed(
        &rig.relay_tcp.to_string(),
        "relay-secret".into(),
        "HOST-1".into(),
        "device-secret".into(),
        "tie-client".into(),
        StreamProfile::Office,
        false,
        &|s| stages.lock().unwrap().push(s),
    )
    .await
    .unwrap();
    assert_eq!(client.route, ConnectionRoute::P2pHolePunched);
    assert_eq!(client.stats().route, ConnectionRoute::P2pHolePunched);
    assert!(
        stages.into_inner().unwrap().contains(&ConnectStage::Relay),
        "relay should have started concurrently before direct won the tie-break"
    );
    client.close();
}

#[tokio::test]
async fn host_learns_nat_remapped_client_port_from_incoming_probe() {
    // Announce a dead port to the host (simulating symmetric NAT mapping a different port);
    // the host must learn the real source port from the client's valid direct probes.
    let dead_sock = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let wrong_client_port = dead_sock.local_addr().unwrap();
    drop(dead_sock);

    let mut rig = TestRig::start_with_client_addr_override(false, Some(wrong_client_port)).await;
    let mut client = rig.connect(false).await;
    assert_eq!(client.stats().route, ConnectionRoute::PublicRelay);

    rig.gate.open.store(true, Ordering::Relaxed);
    wait_route(&client, Duration::from_secs(4), |r| {
        r != ConnectionRoute::PublicRelay
    })
    .await;
    verify_media_input_clipboard(&mut rig.host, &mut client, 50).await;

    client.close();
}
